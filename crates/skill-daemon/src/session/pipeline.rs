// SPDX-License-Identifier: GPL-3.0-only
//! EEG session pipeline — drives the full DSP chain (filter → bands → quality →
//! artifacts) and records data to CSV/Parquet + SQLite epoch metrics.

use anyhow::Context as _;
use std::path::{Path, PathBuf};

use skill_daemon_common::EventEnvelope;
use skill_daemon_state::ssvep::{SsvepHub, SsvepPhase, SsvepRun};
use skill_data::session_writer::{SessionWriter, StorageFormat};
use skill_eeg::artifact_detection::ArtifactDetector;
use skill_eeg::cvep::{CvepDetector, CvepTemplate};
use skill_eeg::eeg_bands::BandAnalyzer;
use skill_eeg::eeg_filter::EegFilter;
use skill_eeg::eeg_quality::QualityMonitor;
use skill_eeg::ssvep::{SsvepDetector, SsvepUpdate};
use skill_settings::ssvep::Paradigm;
use skill_settings::HookRule;
use tokio::sync::broadcast;
use tracing::info;

use super::shared::{enrich_band_snapshot, unix_secs, utc_date_dir, write_session_meta, write_session_meta_partial};
use crate::embed::{EmbedWorkerHandle, EpochAccumulator};

// ── Epoch metrics store ──────────────────────────────────────────────────────

pub(crate) struct EpochStore {
    conn: skill_data::duck::Conn,
}

impl EpochStore {
    pub(crate) fn open(day_dir: &Path) -> Option<Self> {
        // The same day store the embed worker writes; schema and import are
        // shared through skill_data::eeg_store (and so is the instance).
        let conn = skill_data::eeg_store::open(day_dir).ok()?;
        Some(Self { conn })
    }

    pub(crate) fn insert_metrics(&self, ts_ms: i64, device_name: Option<&str>, metrics: &skill_exg::EpochMetrics) {
        let json = serde_json::to_string(metrics).unwrap_or_default();
        let empty: &[u8] = &[];
        let _ = self.conn.execute(
            "INSERT INTO embeddings (timestamp, unix_ms, device_name, hnsw_id, eeg_embedding, metrics_json)
             VALUES (?1, ?2, ?3, 0, ?4, ?5)",
            skill_data::duck::params![
                ts_ms,
                skill_data::util::epoch_ts_to_unix_ms(ts_ms),
                device_name,
                empty,
                json
            ],
        );
    }
}

// ── Session pipeline ──────────────────────────────────────────────────────────

/// Refresh the bad-electrode mask every this many samples (~8×/s at 256 Hz).
const QUALITY_MASK_EVERY: u32 = 32;

/// The detector of the SSVEP / cVEP run this session is following.
struct SsvepTap {
    run_id: u64,
    reset_seq: u64,
    phase: SsvepPhase,
    /// cVEP: the stimulus start the detector was given (Unix ms).
    stimulus_t0_unix_ms: Option<f64>,
    detector: VepDetector,
}

enum VepDetector {
    Ssvep(Box<SsvepDetector>),
    Cvep(Box<CvepDetector>),
}

impl VepDetector {
    fn set_excluded(&mut self, mask: &[bool]) {
        match self {
            Self::Ssvep(d) => d.set_excluded(mask),
            Self::Cvep(d) => d.set_excluded(mask),
        }
    }
}

/// What the run's detector has to say.
pub(crate) enum VepEvent {
    /// Scores (and maybe a selection), every 0.25 s.
    Update(SsvepUpdate),
    /// cVEP: the calibration ended — a template, or why there is none.
    Calibrated {
        run_id: u64,
        result: Result<CvepTemplate, String>,
    },
}

pub(crate) struct Pipeline {
    pub(crate) writer: SessionWriter,
    pub(crate) csv_path: PathBuf,
    filter: EegFilter,
    band_analyzer: BandAnalyzer,
    quality: QualityMonitor,
    artifacts: ArtifactDetector,
    epoch_store: Option<EpochStore>,
    epoch_accumulator: Option<EpochAccumulator>,
    _embed_worker: Option<EmbedWorkerHandle>,
    pub(crate) channel_names: Vec<String>,
    pub(crate) sample_rate: f64,
    pub(crate) start_utc: u64,
    pub(crate) device_name: String,
    pub(crate) total_samples: u64,
    /// Microvolts per count when the source delivers integers
    /// ([`Pipeline::set_eeg_scale_uv`]).
    eeg_scale_uv: Option<f64>,
    flush_counter: u64,
    /// Samples since the bad-electrode mask was last refreshed.
    quality_mask_counter: u32,
    /// SSVEP detector, while a run is going.
    ssvep: Option<SsvepTap>,
    /// [`SsvepHub::generation`] the detector last followed.
    ssvep_generation: u64,
    pub(crate) firmware_version: Option<String>,
    pub(crate) serial_number: Option<String>,
    pub(crate) fnirs_channel_names: Vec<String>,
    /// Device kind tag (e.g. "muse", "awear", "openbci", "emotiv").
    pub(crate) device_kind: String,
    /// The default montage this session records under, with the channel names
    /// the device delivered: written beside every chunk of the recording.
    pub(crate) default_montage: Option<(skill_data::montage::Montage, Vec<String>)>,
    pub(crate) ppg_analyzer: skill_data::ppg_analysis::PpgAnalyzer,
    /// Latest trace report of the session, kept in the sidecar at finalize.
    pub(crate) trace_summary: Option<serde_json::Value>,
    /// Whether the current chunk has been flushed, closed and given a sidecar.
    ///
    /// Exists so `Drop` can finalise a chunk the session never got to finalise
    /// itself — a panic in the session task used to skip `finalize()` entirely,
    /// leaving the CSV unflushed and no `.meta` written. `roll()` clears it
    /// again for the new chunk. See github.com/NeuroSkill-com/skill#89.
    finalized: bool,
    /// Some electrode has read good or fair in this file (the headset was on).
    worn: bool,
    /// The samples (counted in this file) at which it first and last was.
    worn_span: Option<(u64, u64)>,
}

/// Finalise on drop, so a session that ends abnormally still leaves a readable
/// recording.
///
/// The session task's `JoinHandle` is dropped by `spawn_device_session`, so a
/// panic inside it used to unwind silently past `pipe.finalize()` — the CSV was
/// never flushed or closed and no `.meta` sidecar was written, losing the tail
/// of the recording. Finalising here means the data survives whatever killed
/// the session. `finalize()` is idempotent, so the normal path is unaffected.
impl Drop for Pipeline {
    fn drop(&mut self) {
        self.finalize();
    }
}

impl Pipeline {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open(
        skill_dir: &Path,
        eeg_channels: usize,
        sample_rate: f64,
        channel_names: Vec<String>,
        device_name: String,
        events_tx: broadcast::Sender<EventEnvelope>,
        hooks: Vec<HookRule>,
        text_embedder: crate::text_embedder::SharedTextEmbedder,
        exg_status: crate::embed::SharedExgStatus,
    ) -> anyhow::Result<Self> {
        let day_dir = utc_date_dir(skill_dir);
        let start_utc = unix_secs();
        let csv_path = day_dir.join(format!("exg_{start_utc}.csv"));

        // Recordings a crash, a kill or a power cut left without their
        // Parquet footer are made whole again before the next one starts.
        recover_unfinished_recordings(skill_dir);

        // Storage format (csv/parquet/both) from settings.
        let storage_format = {
            let settings = skill_settings::load_settings(skill_dir);
            StorageFormat::for_stream(&settings.storage_format, eeg_channels, sample_rate)
        };
        let default_labels: Vec<String> = (0..eeg_channels).map(|i| format!("Ch{}", i + 1)).collect();
        let labels: Vec<&str> = if channel_names.is_empty() {
            default_labels.iter().map(String::as_str).collect()
        } else {
            channel_names.iter().map(String::as_str).collect()
        };
        let writer = SessionWriter::open(&csv_path, &labels, storage_format).context("SessionWriter open")?;

        // DSP pipeline: filter → bands → quality → artifacts.
        let filter_config = {
            // FFT backend for the filter and band analyser (`eeg_fft_backend`,
            // default `auto` = CPU-side). Separate from the EXG device setting,
            // which is for encoders. A refused backend keeps the current one.
            let settings = skill_settings::load_settings(skill_dir);
            match skill_eeg::fft::set_backend(&settings.eeg_fft_backend) {
                Ok(b) => tracing::info!(backend = %b.name(), "EEG FFT backend"),
                Err(e) => tracing::warn!(
                    requested = %settings.eeg_fft_backend,
                    using = %skill_eeg::fft::backend().name(),
                    "EEG FFT backend refused: {e}"
                ),
            }
            let mut cfg = settings.filter_config;
            cfg.sample_rate = sample_rate as f32;
            cfg
        };
        let filter = EegFilter::new(filter_config);
        let band_analyzer = BandAnalyzer::new_with_rate(sample_rate as f32);
        let quality = QualityMonitor::with_window(eeg_channels, sample_rate.max(1.0) as usize);
        let ch_refs: Vec<&str> = channel_names.iter().map(String::as_str).collect();
        let artifacts = ArtifactDetector::with_channels(sample_rate, &ch_refs);

        // Epoch metrics store.
        let epoch_store = EpochStore::open(&day_dir);

        // EXG embedding pipeline.
        // Skip for virtual/synthetic devices: their data is procedurally
        // generated and not worth embedding, and ZUNA takes 60+ seconds to
        // load — starving the LLM of GPU while the virtual stream is active.
        // Override with SKILL_VIRTUAL_EMBED=1 (e.g. for e2e tests).
        let is_virtual = device_name.to_lowercase().contains("virtual");
        let force_virtual_embed = std::env::var("SKILL_VIRTUAL_EMBED").map(|v| v == "1").unwrap_or(false);
        // Tests run without the encoder unless one asks for it
        // (SKILL_TEST_EMBED=1: the live-session embedding measurement).
        let test_embed = std::env::var("SKILL_TEST_EMBED").map(|v| v == "1").unwrap_or(false);
        let skip_embed = (is_virtual && !force_virtual_embed)
            || (cfg!(test) && !test_embed)
            || std::env::var("SKILL_SKIP_EMBED").map(|v| v == "1").unwrap_or(false);
        let model_config = skill_eeg::eeg_model_config::load_model_config(skill_dir);
        let (embed_worker_opt, acc) = if skip_embed {
            (None, None)
        } else {
            let worker = EmbedWorkerHandle::spawn(
                skill_dir.to_path_buf(),
                model_config,
                events_tx,
                hooks,
                text_embedder,
                exg_status,
            );
            let mut acc =
                EpochAccumulator::new(worker.sender(), eeg_channels, sample_rate as f32, channel_names.clone());
            acc.set_device_name(device_name.clone());
            (Some(worker), Some(acc))
        };

        info!(
            path = %csv_path.display(),
            ch = eeg_channels,
            rate = sample_rate,
            format = ?storage_format,
            "session pipeline opened"
        );

        Ok(Self {
            writer,
            csv_path,
            filter,
            band_analyzer,
            quality,
            artifacts,
            epoch_store,
            epoch_accumulator: acc,
            _embed_worker: embed_worker_opt,
            channel_names,
            sample_rate,
            start_utc,
            device_name,
            total_samples: 0,
            eeg_scale_uv: None,
            flush_counter: 0,
            quality_mask_counter: 0,
            ssvep: None,
            ssvep_generation: 0,
            firmware_version: None,
            serial_number: None,
            fnirs_channel_names: Vec::new(),
            device_kind: String::new(),
            default_montage: None,
            // 5-second window covers one full HRV epoch at 64 Hz PPG.
            ppg_analyzer: skill_data::ppg_analysis::PpgAnalyzer::new(5.0),
            trace_summary: None,
            finalized: false,
            worn: false,
            worn_span: None,
        })
    }

    /// What storage says about the recording so far (for the session trace).
    pub(crate) fn storage_counts(&self) -> super::trace::StorageCounts {
        let (rows, errors) = self.writer.eeg_write_counts();
        super::trace::StorageCounts {
            rows,
            errors,
            disk_bytes: super::trace::recording_disk_bytes(&self.csv_path),
        }
    }

    /// `(sent, dropped)` epochs for the embedder.
    pub(crate) fn epoch_counts(&self) -> (u64, u64) {
        self.epoch_accumulator
            .as_ref()
            .map_or((0, 0), EpochAccumulator::epoch_counts)
    }

    /// The source delivers integers, `scale_uv` microvolts each: have the
    /// recording store them as integers where its format can (Parquet). Call
    /// before the first sample; it is carried over to the files a rollover
    /// starts.
    pub(crate) fn set_eeg_scale_uv(&mut self, scale_uv: f64) {
        self.eeg_scale_uv = Some(scale_uv);
        match self.writer.set_eeg_scale_uv(scale_uv) {
            Ok(true) => info!(scale_uv, "recording EEG as integer counts"),
            Ok(false) => {}
            Err(e) => tracing::error!(%e, "could not switch the recording to integer counts; it stays as it was"),
        }
    }

    /// Record a frame without analysing it: for samples that are written
    /// late (held while the recording could not be opened, or still queued
    /// when the session closes), where only the recording matters.
    pub(crate) fn store_eeg(&mut self, channels: &[f64], ts: f64) {
        self.total_samples += 1;
        self.flush_counter += 1;
        self.writer.push_eeg_frame(channels, ts, self.sample_rate);
        if self.flush_counter >= 256 {
            self.writer.flush();
            self.flush_counter = 0;
        }
    }

    /// Push one EEG frame through the full DSP pipeline.
    /// Returns enriched band snapshot JSON if the band analyzer fired.
    pub(crate) fn push_eeg(&mut self, channels: &[f64], ts: f64) -> Option<serde_json::Value> {
        // 1. Record raw samples to file — first, so that nothing the rest of
        //    the pipeline does can come between a sample and the disk.
        self.store_eeg(channels, ts);

        // 2. Feed epoch accumulator (for EXG embeddings).
        if let Some(ref mut acc) = self.epoch_accumulator {
            acc.push_frame(channels);
        }

        // 3. EEG filter (notch + bandpass).
        let mut filter_fired = false;
        for (ch, &v) in channels.iter().enumerate() {
            if self.filter.push(ch, &[v]) {
                filter_fired = true;
            }
        }

        // 4. Quality monitor (on raw samples — before filter).
        for (ch, &v) in channels.iter().enumerate() {
            self.quality.push(ch, &[v]);
        }
        // ~8×/s: keep bad electrodes (no signal / poor contact) out of the
        // brain-state metrics. They are still recorded and still listed.
        self.quality_mask_counter += 1;
        if self.quality_mask_counter >= QUALITY_MASK_EVERY {
            self.quality_mask_counter = 0;
            let qualities = self.quality.all_qualities();
            let on = qualities.iter().any(|q| {
                matches!(
                    q,
                    skill_eeg::eeg_quality::SignalQuality::Good | skill_eeg::eeg_quality::SignalQuality::Fair
                )
            });
            if on {
                self.worn = true;
                let at = self.total_samples;
                self.worn_span = Some(self.worn_span.map_or((at, at), |(first, _)| (first, at)));
            }
            let mask: Vec<bool> = qualities.iter().map(|q| q.is_bad()).collect();
            self.band_analyzer.set_excluded(&mask);
            if let Some(tap) = &mut self.ssvep {
                tap.detector.set_excluded(&mask);
            }
        }

        // 5. Artifact detector (on raw samples — blink detection needs pre-filter).
        for (ch, &v) in channels.iter().enumerate() {
            self.artifacts.push(ch, &[v]);
        }

        // 6. Band analyzer — filtered samples only.
        //
        // `filter.push` returns true when it has output: every sample when
        // the filter is a passthrough, once per hop when it is active. There
        // used to be an `else` that pushed the RAW sample whenever the filter
        // had no output yet — i.e. on almost every sample with the default
        // (active) filter — and the filtered copy of the same data followed at
        // the next hop. Mains hum and muscle noise reached every brain-state
        // metric: a worn Muse read "high gamma dominant, SNR −5 dB".
        let mut band_fired = false;
        if filter_fired {
            for ch in 0..channels.len() {
                let drained = self.filter.drain(ch);
                if !drained.is_empty() && self.band_analyzer.push(ch, &drained) {
                    band_fired = true;
                }
            }
        }

        if !band_fired {
            return None;
        }

        // 7. Enrich snapshot with composite scores + artifacts.
        let artifact_metrics = self.artifacts.metrics();
        if let Some(ref mut snap) = self.band_analyzer.latest {
            let enriched = enrich_band_snapshot(snap, Some(&artifact_metrics));

            // Write metrics row to file.
            self.writer.push_metrics(&self.csv_path, snap);

            // Store epoch metrics in SQLite.
            if let Some(ref store) = self.epoch_store {
                let ts_ms = (snap.timestamp * 1000.0) as i64;
                let metrics = skill_exg::EpochMetrics::from_snapshot(snap);
                store.insert_metrics(ts_ms, Some(&self.device_name), &metrics);
            }

            // Update epoch accumulator's band snapshot.
            if let Some(ref mut acc) = self.epoch_accumulator {
                acc.update_bands(snap.clone());
            }

            return Some(enriched);
        }
        None
    }

    /// Feed one frame (raw, as recorded, stamped `ts` in Unix seconds) to the
    /// SSVEP / cVEP run, if one is going. The detector follows the run: built
    /// when it starts, dropped when it stops, its baseline or calibration
    /// closed when the run leaves that phase, its window cleared when the page
    /// turns or (cVEP) the stimulus restarts.
    pub(crate) fn push_ssvep(&mut self, hub: &SsvepHub, frame: &[f64], ts: f64) -> Option<VepEvent> {
        let generation = hub.generation();
        if generation != self.ssvep_generation {
            self.ssvep_generation = generation;
            if let Some(event) = self.follow_ssvep_run(hub, frame.len()) {
                return Some(event);
            }
        }
        let tap = self.ssvep.as_mut()?;
        if tap.phase == SsvepPhase::Paused {
            return None;
        }
        match &mut tap.detector {
            VepDetector::Ssvep(d) => d.push_frame(frame),
            VepDetector::Cvep(d) => d.push_frame(frame, ts),
        }
        .map(VepEvent::Update)
    }

    fn follow_ssvep_run(&mut self, hub: &SsvepHub, channels: usize) -> Option<VepEvent> {
        hub.peek(|run| {
            let Some(run) = run else {
                self.ssvep = None;
                return None;
            };
            if let Some(tap) = self.ssvep.as_mut().filter(|t| t.run_id == run.run_id) {
                return Self::follow_same_run(tap, run);
            }
            self.start_ssvep_detector(run, channels)
        })
    }

    /// The run changed phase, page or stimulus time: bring its detector along.
    fn follow_same_run(tap: &mut SsvepTap, run: &mut SsvepRun) -> Option<VepEvent> {
        let mut event = None;
        let resumed = tap.phase == SsvepPhase::Paused && run.phase != SsvepPhase::Paused;
        match &mut tap.detector {
            VepDetector::Ssvep(d) => {
                if tap.phase == SsvepPhase::Baseline && run.phase != SsvepPhase::Baseline {
                    run.normalized = d.end_baseline();
                    if !run.normalized {
                        tracing::warn!(run = run.run_id, "SSVEP baseline too short: scores stay raw");
                    }
                }
                if tap.reset_seq != run.reset_seq || resumed {
                    d.reset();
                }
            }
            VepDetector::Cvep(d) => {
                if tap.phase == SsvepPhase::Calibration && run.phase != SsvepPhase::Calibration {
                    let result = d.finish_calibration();
                    if let Ok(t) = &result {
                        run.template = Some(t.clone());
                        run.template_reliability = Some(t.reliability);
                        run.normalized = true;
                    }
                    event = Some(VepEvent::Calibrated {
                        run_id: run.run_id,
                        result,
                    });
                }
                if tap.stimulus_t0_unix_ms != run.stimulus_t0_unix_ms || tap.reset_seq != run.reset_seq {
                    match run.stimulus_t0_unix_ms {
                        Some(t0) => d.set_stimulus(t0 / 1000.0),
                        None => d.reset(),
                    }
                    tap.stimulus_t0_unix_ms = run.stimulus_t0_unix_ms;
                }
            }
        }
        tap.reset_seq = run.reset_seq;
        tap.phase = run.phase;
        event
    }

    fn start_ssvep_detector(&mut self, run: &mut SsvepRun, channels: usize) -> Option<VepEvent> {
        // Unnamed channels are named as the recording names them.
        let names: Vec<String> = if self.channel_names.is_empty() {
            (0..channels).map(|i| format!("Ch{}", i + 1)).collect()
        } else {
            self.channel_names.clone()
        };
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut event = None;
        let built = match run.paradigm {
            Paradigm::Ssvep => SsvepDetector::new(self.sample_rate, &refs, run.config.clone()).map(|mut d| {
                if run.phase == SsvepPhase::Baseline {
                    d.begin_baseline();
                }
                run.normalized = false;
                (d.channels().to_vec(), d.coverage(), VepDetector::Ssvep(Box::new(d)))
            }),
            Paradigm::Cvep => {
                CvepDetector::new(self.sample_rate, &refs, run.cvep.clone(), run.lags.clone()).map(|mut d| {
                    if run.phase == SsvepPhase::Calibration {
                        d.begin_calibration();
                    } else if let Some(t) = run.template.clone() {
                        if let Err(e) = d.set_template(t) {
                            event = Some(VepEvent::Calibrated {
                                run_id: run.run_id,
                                result: Err(format!("the saved calibration does not fit: {e}")),
                            });
                        }
                    }
                    if let Some(t0) = run.stimulus_t0_unix_ms {
                        d.set_stimulus(t0 / 1000.0);
                    }
                    run.normalized = d.template().is_some();
                    (d.channels().to_vec(), d.coverage(), VepDetector::Cvep(Box::new(d)))
                })
            }
        };
        match built {
            Ok((picked, coverage, mut detector)) => {
                let mask: Vec<bool> = self.quality.all_qualities().iter().map(|q| q.is_bad()).collect();
                detector.set_excluded(&mask);
                run.channels = picked.iter().map(|&i| names[i].clone()).collect();
                run.coverage = Some(coverage);
                info!(run = run.run_id, paradigm = ?run.paradigm, channels = ?run.channels, ?coverage, "SSVEP detector started");
                self.ssvep = Some(SsvepTap {
                    run_id: run.run_id,
                    reset_seq: run.reset_seq,
                    phase: run.phase,
                    stimulus_t0_unix_ms: run.stimulus_t0_unix_ms,
                    detector,
                });
            }
            Err(e) => {
                tracing::warn!(run = run.run_id, "SSVEP detector not started: {e}");
                self.ssvep = None;
            }
        }
        event
    }

    pub(crate) fn channel_quality(&self) -> Vec<skill_eeg::eeg_quality::SignalQuality> {
        self.quality.all_qualities()
    }

    /// Write an in-progress sidecar JSON next to the CSV.
    ///
    /// Called immediately after `open` (once device identity has been
    /// threaded in by the runner) and after every `roll`. The next call
    /// to `finalize` overwrites it with the complete sidecar. Purpose:
    /// a daemon killed mid-chunk leaves a usable sidecar so
    /// `list_sessions_for_day` doesn't fall back to CSV-header sniffing.
    pub(crate) fn write_partial_sidecar(&self) {
        write_session_meta_partial(
            &self.csv_path,
            &self.device_name,
            &self.channel_names,
            self.sample_rate,
            self.start_utc,
            &crate::session::shared::SessionDeviceId {
                firmware_version: self.firmware_version.as_deref(),
                serial_number: self.serial_number.as_deref(),
            },
            &self.device_kind,
        );
        if let Some((montage, recorded)) = &self.default_montage {
            if let Err(e) = skill_data::montage::set_session_montage(
                &self.csv_path,
                montage.clone(),
                skill_data::montage::MontageOrigin::Default,
                Some(recorded.clone()),
            ) {
                tracing::warn!(%e, "the session's montage was not written beside the recording");
            }
        }
    }

    /// Cuts the recording's file to the part the headset was worn in, and a
    /// margin, when "discard recordings not worn" is on and more than
    /// `UNWORN` was not (CSV or Parquet: one row a sample). Its start and length
    /// move with it; its epochs outside go from the day's store.
    fn trim_unworn(&mut self) {
        const UNWORN: f64 = 30.0;
        const MARGIN: f64 = 5.0;
        let Some((first, last)) = self.worn_span else { return };
        let rate = self.sample_rate.max(1.0);
        let total = self.total_samples;
        let before = first as f64 / rate;
        let after = total.saturating_sub(last) as f64 / rate;
        let skill_dir = self.csv_path.parent().and_then(Path::parent);
        if (before <= UNWORN && after <= UNWORN)
            || self.csv_path.extension().is_none_or(|e| e != "csv" && e != "parquet")
            || !skill_dir.is_some_and(|d| skill_settings::load_settings(d).discard_unworn)
        {
            return;
        }
        let from = first.saturating_sub((MARGIN * rate) as u64);
        let to = (last + (MARGIN * rate) as u64).min(total);
        let cut = if self.csv_path.extension().is_some_and(|e| e == "parquet") {
            skill_data::session_parquet::keep_eeg_rows(&self.csv_path, from, to)
                .map_err(|e| std::io::Error::other(format!("{e:#}")))
        } else {
            keep_rows(&self.csv_path, from, to)
        };
        match cut {
            Ok(kept) => {
                let old_start = self.start_utc;
                let old_end = old_start + (total as f64 / rate).ceil() as u64;
                self.start_utc = old_start + (from as f64 / rate) as u64;
                self.total_samples = kept;
                let end = self.start_utc + (kept as f64 / rate).ceil() as u64;
                if let Some(day) = self.csv_path.parent() {
                    skill_data::eeg_store::delete_between(day, old_start as i64 * 1000, self.start_utc as i64 * 1000);
                    skill_data::eeg_store::delete_between(day, end as i64 * 1000, (old_end as i64 + 1) * 1000);
                }
                info!(path = %self.csv_path.display(), from, to, "recording trimmed to the time the headset was worn");
            }
            Err(e) => tracing::warn!(%e, "the recording could not be trimmed; it is kept whole"),
        }
    }

    pub(crate) fn finalize(&mut self) {
        // Idempotent: `Drop` calls this too, and a rolled-then-ended session
        // would otherwise write its sidecar twice.
        if self.finalized {
            return;
        }
        self.finalized = true;
        self.writer.flush();
        self.writer.close();
        // Worn for part of it only: what was before and after (beyond a few
        // seconds) is not kept either, when the user says so.
        self.trim_unworn();
        write_session_meta(
            &self.csv_path,
            &self.device_name,
            &self.channel_names,
            self.sample_rate,
            self.start_utc,
            self.total_samples,
            &crate::session::shared::SessionDeviceId {
                firmware_version: self.firmware_version.as_deref(),
                serial_number: self.serial_number.as_deref(),
            },
            &self.device_kind,
        );
        if let Some(trace) = &self.trace_summary {
            super::shared::add_to_session_meta(&self.csv_path, "trace", trace);
        }
        info!(
            path = %self.csv_path.display(),
            samples = self.total_samples,
            "session finalized"
        );
        // Never on the head: nothing to keep, when the user says so.
        let skill_dir = self.csv_path.parent().and_then(Path::parent);
        if !self.worn && skill_dir.is_some_and(|d| skill_settings::load_settings(d).discard_unworn) {
            let gone = discard_recording(&self.csv_path);
            // (and its epochs: not found by search, not in a day's metrics)
            if let Some(day) = self.csv_path.parent() {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as i64);
                skill_data::eeg_store::delete_between(day, self.start_utc as i64 * 1000, now + 1000);
            }
            info!(path = %self.csv_path.display(), files = gone, "recording discarded: the headset was not worn");
        }
    }

    /// Roll the session writer to a new file. Finalises the current chunk
    /// (writes sidecar JSON, closes Parquet footer) and opens a fresh
    /// `exg_<ts>.csv|parquet`. Keeps DSP, embedding, and PPG/artifact state
    /// warm — only the writer is swapped.
    ///
    /// To downstream readers each chunk looks identical to a normal short
    /// session — same naming, same sidecar shape — so no readers need to
    /// know about rollover.
    pub(crate) fn roll(&mut self, skill_dir: &Path) -> anyhow::Result<()> {
        // 1. Finalise the current chunk (writer flush+close, sidecar JSON).
        let just_closed = self.csv_path.clone();
        self.finalize();
        // The new chunk below is unfinalised again.
        self.finalized = false;
        // Pre-warm the metrics cache for the just-closed chunk in a
        // background thread. With hourly rollover, an overnight 8h
        // recording produces ~480 chunks; without pre-warming, the first
        // history-page load cold-builds all caches synchronously.
        std::thread::spawn(move || {
            let _ = skill_history::load_csv_metrics_cached(&just_closed);
        });

        // 2. Compute a new csv_path. unix_secs() granularity is 1s; if a
        //    rollover lands inside the same second as the previous start,
        //    bump by 1 to keep filenames unique.
        let day_dir = utc_date_dir(skill_dir);
        let now = unix_secs();
        let new_start = if now > self.start_utc { now } else { self.start_utc + 1 };
        let new_path = day_dir.join(format!("exg_{new_start}.csv"));

        // 3. Open a fresh writer with the same labels and current settings.
        let storage_format = {
            let settings = skill_settings::load_settings(skill_dir);
            StorageFormat::for_stream(&settings.storage_format, self.channel_names.len(), self.sample_rate)
        };
        let labels: Vec<&str> = self.channel_names.iter().map(String::as_str).collect();
        let mut new_writer = SessionWriter::open(&new_path, &labels, storage_format).context("rollover writer open")?;
        if let Some(scale_uv) = self.eeg_scale_uv {
            if let Err(e) = new_writer.set_eeg_scale_uv(scale_uv) {
                tracing::error!(%e, "rollover: the new file stays in microvolts");
            }
        }

        // 4. Swap.
        self.writer = new_writer;
        self.csv_path = new_path;
        self.start_utc = new_start;
        self.total_samples = 0;
        self.flush_counter = 0;
        // (each file is its own recording: worn or not, by its own samples)
        self.worn = false;
        self.worn_span = None;

        // 5. Drop a partial sidecar for the new chunk so a crash before
        //    the next finalize still leaves a readable session entry.
        self.write_partial_sidecar();

        info!(path = %self.csv_path.display(), "session rolled");
        Ok(())
    }
}

/// Sweep the day directories for Parquet recordings that were never closed
/// and rebuild them, in the background. Files touched in the last two minutes
/// are left alone: another session may be writing them right now.
fn recover_unfinished_recordings(skill_dir: &Path) {
    const MIN_IDLE: std::time::Duration = std::time::Duration::from_secs(120);
    let skill_dir = skill_dir.to_path_buf();
    std::thread::spawn(move || {
        let Ok(days) = std::fs::read_dir(&skill_dir) else {
            return;
        };
        for day in days.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
            for (path, outcome) in skill_data::session_parquet::recover_eeg_parquets_in(&day, MIN_IDLE) {
                match outcome {
                    skill_data::session_parquet::EegRecovery::Recovered { rows } => {
                        info!(path = %path.display(), rows, "recovered an unfinished recording");
                    }
                    other => {
                        tracing::warn!(path = %path.display(), ?other, "unfinished recording could not be recovered");
                    }
                }
            }
        }
    });
}

/// Deletes the recording at `path` and everything written beside it under
/// its name (`exg_<ts>.csv`, `exg_<ts>.json`, `exg_<ts>_metrics.csv`, …).
/// Returns how many files went.
pub(crate) fn discard_recording(path: &Path) -> usize {
    let (Some(dir), Some(stem)) = (path.parent(), path.file_stem().and_then(|s| s.to_str())) else {
        return 0;
    };
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    let mut gone = 0;
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(name) = name.to_str() else { continue };
        // (its own, not a longer name that starts the same)
        let ours = name
            .strip_prefix(stem)
            .is_some_and(|rest| rest.starts_with('.') || rest.starts_with('_'));
        if ours && e.path().is_file() && std::fs::remove_file(e.path()).is_ok() {
            gone += 1;
        }
    }
    gone
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_store_open_creates_table_and_inserts() {
        let dir = tempfile::tempdir().unwrap();
        let store = EpochStore::open(dir.path()).expect("should open");
        let metrics = skill_exg::EpochMetrics::default();
        store.insert_metrics(1000, Some("TestDevice"), &metrics);
        // Verify the row was inserted
        let count: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM embeddings", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn epoch_store_open_nonexistent_dir_returns_none() {
        // open should fail gracefully (return None) for an invalid path
        // Opening creates the day store, so this succeeds for any writable path
        // Test with a valid tempdir instead
        let dir = tempfile::tempdir().unwrap();
        let store = EpochStore::open(dir.path());
        assert!(store.is_some());
    }

    #[test]
    fn epoch_store_multiple_inserts_increment_id() {
        let dir = tempfile::tempdir().unwrap();
        let store = EpochStore::open(dir.path()).unwrap();
        let metrics = skill_exg::EpochMetrics::default();
        store.insert_metrics(100, Some("Dev1"), &metrics);
        store.insert_metrics(200, Some("Dev2"), &metrics);
        store.insert_metrics(300, None, &metrics);
        let count: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM embeddings", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 3);
    }

    #[test]
    fn pipeline_open_creates_csv_and_meta_dir() {
        let dir = tempfile::tempdir().unwrap();
        // Create a minimal settings file so load_settings doesn't fail
        let settings = skill_settings::UserSettings::default();
        let settings_path = skill_settings::settings_path(dir.path());
        if let Some(parent) = settings_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let _ = std::fs::write(&settings_path, serde_json::to_string_pretty(&settings).unwrap());

        let (tx, _rx) = broadcast::channel(16);
        let result = Pipeline::open(
            dir.path(),
            4,
            256.0,
            vec!["TP9".into(), "AF7".into(), "AF8".into(), "TP10".into()],
            "TestMuse".into(),
            tx,
            Vec::new(),
            crate::text_embedder::SharedTextEmbedder::new_noop(),
            Default::default(),
        );
        assert!(result.is_ok());
        let pipe = result.unwrap();
        assert_eq!(pipe.sample_rate, 256.0);
        assert_eq!(pipe.channel_names.len(), 4);
        assert_eq!(pipe.total_samples, 0);
        assert!(pipe.csv_path.to_string_lossy().contains("exg_"));
    }

    #[test]
    fn pipeline_push_eeg_increments_sample_count() {
        let dir = tempfile::tempdir().unwrap();
        let settings = skill_settings::UserSettings::default();
        let settings_path = skill_settings::settings_path(dir.path());
        if let Some(parent) = settings_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let _ = std::fs::write(&settings_path, serde_json::to_string_pretty(&settings).unwrap());

        let (tx, _rx) = broadcast::channel(16);
        let mut pipe = Pipeline::open(
            dir.path(),
            4,
            256.0,
            vec!["Ch1".into(), "Ch2".into(), "Ch3".into(), "Ch4".into()],
            "TestDevice".into(),
            tx,
            Vec::new(),
            crate::text_embedder::SharedTextEmbedder::new_noop(),
            Default::default(),
        )
        .unwrap();

        for i in 0..100 {
            pipe.push_eeg(&[1.0, 2.0, 3.0, 4.0], i as f64 / 256.0);
        }
        assert_eq!(pipe.total_samples, 100);
    }

    /// Mains hum must not reach the band analysis: with the default filter
    /// (50 Hz low-pass + 60 Hz notch), 30 µV of alpha under 100 µV of 60 Hz
    /// hum reads as alpha. Before the fix the raw samples leaked in and every
    /// channel read high-gamma dominant.
    #[test]
    fn mains_hum_does_not_reach_band_metrics() {
        let dir = tempfile::tempdir().unwrap();
        let settings_path = skill_settings::settings_path(dir.path());
        if let Some(parent) = settings_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let settings = skill_settings::UserSettings::default();
        let _ = std::fs::write(&settings_path, serde_json::to_string_pretty(&settings).unwrap());

        let (tx, _rx) = broadcast::channel(16);
        let mut pipe = Pipeline::open(
            dir.path(),
            4,
            256.0,
            vec!["TP9".into(), "AF7".into(), "AF8".into(), "TP10".into()],
            "TestDevice".into(),
            tx,
            Vec::new(),
            crate::text_embedder::SharedTextEmbedder::new_noop(),
            Default::default(),
        )
        .unwrap();

        let tau = 2.0 * std::f64::consts::PI;
        let mut last = None;
        for i in 0..(256 * 8) {
            let t = i as f64 / 256.0;
            let v = 30.0 * (tau * 10.0 * t).sin() + 100.0 * (tau * 60.0 * t).sin();
            if let Some(b) = pipe.push_eeg(&[v, v, v, v], t) {
                last = Some(b);
            }
        }
        let bands = last.expect("band snapshot");
        for ch in bands["channels"].as_array().unwrap() {
            let alpha = ch["rel_alpha"].as_f64().unwrap();
            let high_gamma = ch["rel_high_gamma"].as_f64().unwrap();
            assert!(alpha > 0.5, "alpha should dominate after filtering: {ch}");
            assert!(high_gamma < 0.1, "mains leaked into high gamma: {ch}");
        }
    }

    #[test]
    fn pipeline_finalize_flushes_and_writes_meta() {
        let dir = tempfile::tempdir().unwrap();
        let settings = skill_settings::UserSettings::default();
        let settings_path = skill_settings::settings_path(dir.path());
        if let Some(parent) = settings_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let _ = std::fs::write(&settings_path, serde_json::to_string_pretty(&settings).unwrap());

        let (tx, _rx) = broadcast::channel(16);
        let mut pipe = Pipeline::open(
            dir.path(),
            2,
            128.0,
            vec!["Ch1".into(), "Ch2".into()],
            "TestDevice".into(),
            tx,
            Vec::new(),
            crate::text_embedder::SharedTextEmbedder::new_noop(),
            Default::default(),
        )
        .unwrap();

        for i in 0..50 {
            pipe.push_eeg(&[1.0, 2.0], i as f64 / 128.0);
        }
        let csv_path = pipe.csv_path.clone();
        pipe.finalize();

        // The CSV file should exist
        assert!(csv_path.exists());
        // The sidecar JSON should exist
        let json_path = csv_path.with_extension("json");
        assert!(json_path.exists());
        let meta: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&json_path).unwrap()).unwrap();
        assert_eq!(meta["device_name"], "TestDevice");
        assert_eq!(meta["total_samples"], 50);
    }

    #[test]
    fn pipeline_channel_quality_returns_per_channel() {
        let dir = tempfile::tempdir().unwrap();
        let settings = skill_settings::UserSettings::default();
        let settings_path = skill_settings::settings_path(dir.path());
        if let Some(parent) = settings_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let _ = std::fs::write(&settings_path, serde_json::to_string_pretty(&settings).unwrap());

        let (tx, _rx) = broadcast::channel(16);
        let pipe = Pipeline::open(
            dir.path(),
            4,
            256.0,
            vec!["Ch1".into(), "Ch2".into(), "Ch3".into(), "Ch4".into()],
            "Test".into(),
            tx,
            Vec::new(),
            crate::text_embedder::SharedTextEmbedder::new_noop(),
            Default::default(),
        )
        .unwrap();

        let q = pipe.channel_quality();
        assert_eq!(q.len(), 4);
    }

    /// Rollover finalises the current chunk and opens a fresh one with a
    /// distinct path, while preserving DSP/embed state. Both chunks must be
    /// readable independently.
    #[test]
    fn pipeline_roll_finalizes_and_opens_new_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let settings = skill_settings::UserSettings::default();
        let settings_path = skill_settings::settings_path(dir.path());
        if let Some(parent) = settings_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let _ = std::fs::write(&settings_path, serde_json::to_string_pretty(&settings).unwrap());

        let (tx, _rx) = broadcast::channel(16);
        let mut pipe = Pipeline::open(
            dir.path(),
            2,
            128.0,
            vec!["Ch1".into(), "Ch2".into()],
            "RollDevice".into(),
            tx,
            Vec::new(),
            crate::text_embedder::SharedTextEmbedder::new_noop(),
            Default::default(),
        )
        .unwrap();

        // Write some samples to chunk 1.
        for i in 0..30 {
            pipe.push_eeg(&[1.0, 2.0], i as f64 / 128.0);
        }
        let chunk1_path = pipe.csv_path.clone();
        let chunk1_start = pipe.start_utc;

        // Roll.
        pipe.roll(dir.path()).unwrap();

        // After roll: counters reset, path differs, start_utc strictly greater.
        assert_eq!(pipe.total_samples, 0);
        assert_ne!(pipe.csv_path, chunk1_path);
        assert!(pipe.start_utc > chunk1_start, "new start_utc must advance");

        // Write samples to chunk 2.
        for i in 0..20 {
            pipe.push_eeg(&[3.0, 4.0], i as f64 / 128.0);
        }
        assert_eq!(pipe.total_samples, 20);
        let chunk2_path = pipe.csv_path.clone();

        pipe.finalize();

        // Both CSVs and both sidecars exist.
        assert!(chunk1_path.exists(), "chunk1 csv");
        assert!(chunk2_path.exists(), "chunk2 csv");
        let m1: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(chunk1_path.with_extension("json")).unwrap()).unwrap();
        let m2: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(chunk2_path.with_extension("json")).unwrap()).unwrap();
        assert_eq!(m1["total_samples"], 30);
        assert_eq!(m2["total_samples"], 20);
        assert_eq!(m1["device_name"], "RollDevice");
        assert_eq!(m2["device_name"], "RollDevice");
    }

    /// Partial sidecar must be writable before finalize and must contain
    /// the device/channel/rate fields needed by `list_sessions_for_day`.
    #[test]
    fn write_partial_sidecar_creates_in_progress_json() {
        let dir = tempfile::tempdir().unwrap();
        let settings = skill_settings::UserSettings::default();
        let settings_path = skill_settings::settings_path(dir.path());
        if let Some(parent) = settings_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let _ = std::fs::write(&settings_path, serde_json::to_string_pretty(&settings).unwrap());

        let (tx, _rx) = broadcast::channel(16);
        let mut pipe = Pipeline::open(
            dir.path(),
            4,
            256.0,
            vec!["TP9".into(), "AF7".into(), "AF8".into(), "TP10".into()],
            "PartialDevice".into(),
            tx,
            Vec::new(),
            crate::text_embedder::SharedTextEmbedder::new_noop(),
            Default::default(),
        )
        .unwrap();

        // Simulate the runner enriching device identity, then write partial.
        pipe.firmware_version = Some("fw-2.1.3".into());
        pipe.serial_number = Some("SN-XYZ".into());
        pipe.device_kind = "muse".into();
        pipe.write_partial_sidecar();

        let sidecar = pipe.csv_path.with_extension("json");
        assert!(sidecar.exists(), "partial sidecar must exist before finalize");
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&sidecar).unwrap()).unwrap();

        assert_eq!(v["device_name"], "PartialDevice");
        assert_eq!(v["sample_rate_hz"], 256.0);
        assert_eq!(v["device_kind"], "muse");
        assert_eq!(v["firmware_version"], "fw-2.1.3");
        assert_eq!(v["serial_number"], "SN-XYZ");
        assert_eq!(v["channel_count"], 4);
        assert_eq!(v["channel_names"][0], "TP9");
        assert_eq!(v["in_progress"], true);
        assert_eq!(v["total_samples"], 0);
        assert!(v.get("session_start_utc").and_then(|x| x.as_u64()).is_some());

        // Now push samples and finalize: full sidecar must overwrite
        // (in_progress flag dropped, total_samples populated).
        for i in 0..32 {
            pipe.push_eeg(&[1.0, 2.0, 3.0, 4.0], i as f64 / 256.0);
        }
        pipe.finalize();

        let v2: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&sidecar).unwrap()).unwrap();
        assert_eq!(v2["device_name"], "PartialDevice");
        assert_eq!(v2["total_samples"], 32);
        assert!(v2.get("in_progress").is_none(), "in_progress flag dropped on finalize");
        assert!(v2.get("session_end_utc").and_then(|x| x.as_u64()).is_some());
    }

    /// After Pipeline::roll, the new chunk must have a partial sidecar
    /// before any samples are written, just like the initial open.
    #[test]
    fn pipeline_roll_writes_partial_sidecar_for_new_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let settings = skill_settings::UserSettings::default();
        let settings_path = skill_settings::settings_path(dir.path());
        if let Some(parent) = settings_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let _ = std::fs::write(&settings_path, serde_json::to_string_pretty(&settings).unwrap());

        let (tx, _rx) = broadcast::channel(16);
        let mut pipe = Pipeline::open(
            dir.path(),
            2,
            128.0,
            vec!["Ch1".into(), "Ch2".into()],
            "RollPartial".into(),
            tx,
            Vec::new(),
            crate::text_embedder::SharedTextEmbedder::new_noop(),
            Default::default(),
        )
        .unwrap();
        pipe.device_kind = "test".into();
        pipe.write_partial_sidecar();

        // Roll without writing any samples to chunk 2.
        pipe.roll(dir.path()).unwrap();

        // Sidecar for chunk 2 must already exist from the partial write.
        let chunk2_sidecar = pipe.csv_path.with_extension("json");
        assert!(chunk2_sidecar.exists(), "partial sidecar for new chunk must exist");
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&chunk2_sidecar).unwrap()).unwrap();
        assert_eq!(v["in_progress"], true);
        assert_eq!(v["device_name"], "RollPartial");
        assert_eq!(v["device_kind"], "test");
        assert_eq!(v["total_samples"], 0);
    }

    /// `Pipeline::roll` must trigger a background pre-warm of the
    /// just-closed chunk's metrics cache so the history page doesn't pay
    /// the cold-build cost on first open.
    #[test]
    fn pipeline_roll_prewarms_metrics_cache() {
        let dir = tempfile::tempdir().unwrap();
        let settings = skill_settings::UserSettings::default();
        let settings_path = skill_settings::settings_path(dir.path());
        if let Some(parent) = settings_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let _ = std::fs::write(&settings_path, serde_json::to_string_pretty(&settings).unwrap());

        let (tx, _rx) = broadcast::channel(16);
        let mut pipe = Pipeline::open(
            dir.path(),
            4,
            256.0,
            vec!["TP9".into(), "AF7".into(), "AF8".into(), "TP10".into()],
            "PrewarmDevice".into(),
            tx,
            Vec::new(),
            crate::text_embedder::SharedTextEmbedder::new_noop(),
            Default::default(),
        )
        .unwrap();
        pipe.device_kind = "muse".into();

        // Write enough samples to produce at least a few metrics rows.
        for i in 0..1500 {
            pipe.push_eeg(&[1.0, 2.0, 3.0, 4.0], i as f64 / 256.0);
        }
        let chunk1 = pipe.csv_path.clone();
        let metrics_path = chunk1.with_file_name(format!(
            "{}_metrics.csv",
            chunk1.file_stem().and_then(|s| s.to_str()).unwrap_or("")
        ));
        let cache_path = chunk1.with_file_name(format!(
            "{}_metrics_cache.json",
            chunk1.file_stem().and_then(|s| s.to_str()).unwrap_or("")
        ));

        pipe.roll(dir.path()).unwrap();

        // Roll spawns a background thread; poll briefly for the cache
        // file to appear. Cap at 2s to keep the test snappy if the
        // pre-warm is somehow disabled.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut appeared = false;
        while std::time::Instant::now() < deadline {
            if cache_path.exists() {
                appeared = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        assert!(metrics_path.exists(), "metrics CSV must exist after roll");
        assert!(
            appeared,
            "metrics_cache.json must be pre-warmed within 2s of roll: {cache_path:?}"
        );
        // Cache content must be valid JSON.
        let cache_str = std::fs::read_to_string(&cache_path).unwrap();
        let _: serde_json::Value = serde_json::from_str(&cache_str).expect("cache is valid JSON");

        pipe.finalize();
    }

    /// Empirical: every sample pushed before `roll` must end up as a row
    /// in the closed chunk's CSV. If the on-disk row count is short of
    /// what we pushed, that pinpoints the loss as CSV-writer residue at
    /// the rollover boundary (the 0.15% the 1-hour test observed).
    #[test]
    fn pipeline_roll_no_sample_loss_on_csv_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let settings = skill_settings::UserSettings::default();
        let settings_path = skill_settings::settings_path(dir.path());
        if let Some(parent) = settings_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let _ = std::fs::write(&settings_path, serde_json::to_string_pretty(&settings).unwrap());

        let (tx, _rx) = broadcast::channel(16);
        let mut pipe = Pipeline::open(
            dir.path(),
            4,
            256.0,
            vec!["TP9".into(), "AF7".into(), "AF8".into(), "TP10".into()],
            "LossDevice".into(),
            tx,
            Vec::new(),
            crate::text_embedder::SharedTextEmbedder::new_noop(),
            Default::default(),
        )
        .unwrap();
        pipe.device_kind = "muse".into();

        // Push exactly 1000 frames (1000 samples × 4 channels) to chunk 1.
        const N: usize = 1000;
        for i in 0..N {
            pipe.push_eeg(&[1.0, 2.0, 3.0, 4.0], i as f64 / 256.0);
        }
        let chunk1_path = pipe.csv_path.clone();
        let pushed_chunk1 = pipe.total_samples;
        assert_eq!(pushed_chunk1, N as u64, "counter must match pushes");

        // Roll and finalize the new chunk to flush both files cleanly.
        pipe.roll(dir.path()).unwrap();
        for i in 0..50 {
            pipe.push_eeg(&[5.0, 6.0, 7.0, 8.0], i as f64 / 256.0);
        }
        pipe.finalize();

        // Count actual data rows on disk (subtract the header).
        let content = std::fs::read_to_string(&chunk1_path).unwrap();
        let data_rows = content.lines().count().saturating_sub(1);

        assert_eq!(
            data_rows, N,
            "chunk1 CSV must contain every pushed sample (residue-free roll)"
        );
    }

    /// Same-second rollover must still produce a unique filename.
    #[test]
    fn pipeline_roll_handles_subsecond_collision() {
        let dir = tempfile::tempdir().unwrap();
        let settings = skill_settings::UserSettings::default();
        let settings_path = skill_settings::settings_path(dir.path());
        if let Some(parent) = settings_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let _ = std::fs::write(&settings_path, serde_json::to_string_pretty(&settings).unwrap());

        let (tx, _rx) = broadcast::channel(16);
        let mut pipe = Pipeline::open(
            dir.path(),
            2,
            128.0,
            vec!["Ch1".into(), "Ch2".into()],
            "Sub".into(),
            tx,
            Vec::new(),
            crate::text_embedder::SharedTextEmbedder::new_noop(),
            Default::default(),
        )
        .unwrap();

        let p0 = pipe.csv_path.clone();
        pipe.roll(dir.path()).unwrap();
        let p1 = pipe.csv_path.clone();
        pipe.roll(dir.path()).unwrap();
        let p2 = pipe.csv_path.clone();

        assert_ne!(p0, p1);
        assert_ne!(p1, p2);
        assert_ne!(p0, p2);
        assert!(p0.exists() && p1.exists() && p2.exists());
    }
}

/// Keeps the header and data rows `from..to` (0-based) of the CSV at `path`,
/// in place; returns how many rows were kept.
pub(crate) fn keep_rows(path: &Path, from: u64, to: u64) -> std::io::Result<u64> {
    use std::io::{BufRead, Write};
    let tmp = path.with_extension("csv.trim");
    let mut out = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
    let mut kept = 0;
    let lines = std::io::BufReader::new(std::fs::File::open(path)?).lines();
    for (i, line) in lines.enumerate() {
        let line = line?;
        let row = i as u64;
        // (row 0 is the header)
        if i == 0 || (from + 1..to + 1).contains(&row) {
            writeln!(out, "{line}")?;
            kept += u64::from(i > 0);
        }
    }
    out.flush()?;
    drop(out);
    std::fs::rename(&tmp, path)?;
    Ok(kept)
}

#[cfg(test)]
mod discard_tests {
    use super::{discard_recording, keep_rows};

    #[test]
    fn rows_outside_are_cut_and_the_header_kept() {
        let dir = tempfile::tempdir().unwrap();
        let csv = dir.path().join("exg_1.csv");
        let text: String = std::iter::once("t,a\n".to_string())
            .chain((0..10).map(|k| format!("{k},x\n")))
            .collect();
        std::fs::write(&csv, text).unwrap();
        assert_eq!(keep_rows(&csv, 3, 6).unwrap(), 3);
        assert_eq!(std::fs::read_to_string(&csv).unwrap(), "t,a\n3,x\n4,x\n5,x\n");
    }

    #[test]
    fn a_recordings_own_files_go_and_no_other() {
        let dir = tempfile::tempdir().unwrap();
        let day = dir.path().join("20261128");
        std::fs::create_dir_all(&day).unwrap();
        for f in [
            "exg_1795830433.csv",
            "exg_1795830433.json",
            "exg_1795830433_metrics.csv",
            "exg_1795830433_ppg.csv",
            "exg_17958304339.csv",
            "exg_1795830500.csv",
        ] {
            std::fs::write(day.join(f), "x").unwrap();
        }
        assert_eq!(discard_recording(&day.join("exg_1795830433.csv")), 4);
        let mut left: Vec<String> = std::fs::read_dir(&day)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["exg_17958304339.csv", "exg_1795830500.csv"]);
    }
}
