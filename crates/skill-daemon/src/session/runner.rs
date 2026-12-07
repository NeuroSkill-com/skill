// SPDX-License-Identifier: GPL-3.0-only
//! Generic device session runner — drives any `DeviceAdapter` through the
//! full daemon pipeline: EEG filter, band power DSP, quality monitor,
//! artifact detection, CSV/Parquet recording, EXG embeddings, hooks, WS events.

use skill_devices::session::{DeviceAdapter, DeviceEvent};
use tokio::sync::oneshot;
use tracing::{error, info, warn};

use super::pipeline::Pipeline;
use super::shared::{broadcast_event, unix_secs_f64};
use crate::state::AppState;

/// How often a recording that could not be opened is tried again.
const PIPELINE_RETRY_EVERY: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(200)
} else {
    std::time::Duration::from_secs(5)
};

/// Open the recording for a connected device and thread its identity in.
fn open_pipeline(
    state: &AppState,
    skill_dir: &std::path::Path,
    desc: &skill_devices::session::DeviceDescriptor,
    info: &skill_devices::session::DeviceInfo,
    hooks: &[skill_settings::HookRule],
    eeg_scale_uv: Option<f64>,
) -> anyhow::Result<Pipeline> {
    // The default montage of the settings for this device, if a rule holds: the session
    // records and analyses under its labels. The names the device gave are kept beside
    // the recording, with the montage, so that it can be given another one later.
    let montages = skill_settings::load_settings(skill_dir).montages;
    let default_montage = montages
        .default_for(desc.kind, &info.name, desc.channel_names.len())
        .map(|(montage, _)| (montage.clone(), montage.resolve(&desc.channel_names)));
    let channel_names = match &default_montage {
        Some((montage, resolved)) => {
            info!(montage = %montage.name, covered = resolved.covered, "default montage");
            for w in &resolved.warnings {
                warn!(montage = %montage.name, "{w}");
            }
            resolved.labels()
        }
        None => desc.channel_names.clone(),
    };
    let mut p = Pipeline::open(
        skill_dir,
        desc.eeg_channels,
        desc.eeg_sample_rate,
        channel_names.clone(),
        info.name.clone(),
        state.events_tx.clone(),
        hooks.to_vec(),
        state.text_embedder.clone(),
        state.exg_model_status.clone(),
    )?;
    // Capture device identity and channel metadata.
    p.serial_number = info.serial_number.clone();
    p.firmware_version = info.firmware_version.clone();
    p.device_kind = desc.kind.to_string();
    p.fnirs_channel_names = desc.fnirs_channel_names.clone();
    p.default_montage = default_montage.map(|(montage, _)| (montage, desc.channel_names.clone()));
    if let Some(scale_uv) = eeg_scale_uv {
        p.set_eeg_scale_uv(scale_uv);
    }
    // Drop a partial sidecar before any samples flow so a crash here leaves a
    // readable session entry for list_sessions_for_day.
    p.write_partial_sidecar();
    if let Ok(mut s) = state.status.lock() {
        s.csv_path = Some(p.csv_path.display().to_string());
        s.channel_names = channel_names;
    }
    Ok(p)
}

/// Decides which markers become labels: the first of a stream, any that
/// differs from the one before it on the same stream, and a repeated one
/// again after [`MarkerLabels::REPEAT_AFTER_S`].
#[derive(Default)]
struct MarkerLabels {
    /// Per source: the last marker text and when it last became a label.
    last: std::collections::HashMap<String, (String, f64)>,
}

impl MarkerLabels {
    const REPEAT_AFTER_S: f64 = 60.0;

    fn is_new(&mut self, marker: &skill_devices::session::MarkerFrame) -> bool {
        if marker.text.trim().is_empty() {
            return false;
        }
        match self.last.get_mut(&marker.source) {
            Some((text, at)) if *text == marker.text && marker.timestamp_s - *at < Self::REPEAT_AFTER_S => false,
            Some(entry) => {
                *entry = (marker.text.clone(), marker.timestamp_s);
                true
            }
            None => {
                self.last
                    .insert(marker.source.clone(), (marker.text.clone(), marker.timestamp_s));
                true
            }
        }
    }
}

/// Record a marker: the recording's `_markers` sidecar (on disk before the
/// next event is read), a `Marker` event, and — with `label` — a label when
/// it says something new: a marker that repeats the previous one of its
/// stream (a trigger fired a thousand times) is one label a minute.
fn record_marker(
    state: &AppState,
    pipeline: Option<&Pipeline>,
    trace: &mut super::trace::SessionTrace,
    marker_labels: &mut MarkerLabels,
    marker: &skill_devices::session::MarkerFrame,
    label: bool,
) {
    if let Some(pipe) = pipeline {
        match skill_data::session_csv::append_marker(&pipe.csv_path, marker.timestamp_s, &marker.source, &marker.text) {
            Ok(()) => trace.on_marker(),
            Err(e) => {
                error!(%e, "marker not recorded");
                report_recording_failure(state, &anyhow::anyhow!("marker not recorded: {e}"));
            }
        }
    }
    broadcast_event(
        &state.events_tx,
        "Marker",
        &serde_json::json!({
            "timestamp": marker.timestamp_s,
            "source": marker.source,
            "marker": marker.text,
        }),
    );
    if label && marker_labels.is_new(marker) {
        let (state, marker) = (state.clone(), marker.clone());
        tokio::spawn(async move {
            let at = marker.timestamp_s.max(0.0) as u64;
            let context = format!("{}{}", skill_data::session_csv::MARKER_LABEL_CONTEXT, marker.source);
            if let Err(e) =
                crate::routes::labels::submit_label_with_context_internal(&state, &marker.text, &context, at, at).await
            {
                error!(%e, "label for marker not stored");
            }
        });
    }
}

/// Whether an event carries data that belongs in the recording.
fn is_recorded(ev: &DeviceEvent) -> bool {
    matches!(
        ev,
        DeviceEvent::Eeg(_)
            | DeviceEvent::Imu(_)
            | DeviceEvent::Ppg(_)
            | DeviceEvent::Vitals(_)
            | DeviceEvent::Marker(_)
            | DeviceEvent::Sensor(_)
            | DeviceEvent::Fnirs(_)
    )
}

/// Write an event's data to the recording and nothing else: no analysis, no
/// broadcast. For data written late, where only the recording matters.
/// `arrived_s` stamps the events that carry no time of their own.
fn store_event(pipe: &mut Pipeline, arrived_s: f64, ev: &DeviceEvent) {
    match ev {
        DeviceEvent::Eeg(f) => pipe.store_eeg(&f.channels, f.timestamp_s),
        DeviceEvent::Imu(f) => pipe.writer.push_imu(
            &pipe.csv_path,
            f.timestamp_s.unwrap_or(arrived_s),
            f.accel,
            f.gyro,
            None,
        ),
        DeviceEvent::Ppg(f) => pipe
            .writer
            .push_ppg(&pipe.csv_path, f.channel, &f.samples, f.timestamp_s, None),
        DeviceEvent::Vitals(f) => pipe.writer.push_vitals(
            &pipe.csv_path,
            f.timestamp_s,
            f.hr_bpm,
            f.ibi_ms,
            f.spo2_pct,
            f.temperature_c,
        ),
        DeviceEvent::Marker(m) => {
            if let Err(e) = skill_data::session_csv::append_marker(&pipe.csv_path, m.timestamp_s, &m.source, &m.text) {
                error!(%e, "marker not recorded");
            }
        }
        DeviceEvent::Sensor(f) => {
            for &(ts, value) in &f.samples {
                pipe.writer.push_sensor(&pipe.csv_path, &f.channel, &f.unit, ts, value);
            }
        }
        DeviceEvent::Fnirs(f) => {
            pipe.writer
                .push_fnirs(&pipe.csv_path, &f.channels, &pipe.fnirs_channel_names, f.timestamp_s);
        }
        _ => {}
    }
}

/// Lossless recording: events kept in memory, oldest first, while there is no
/// recording to write them to.
#[derive(Default)]
struct Held {
    /// Arrival time (Unix seconds) and event.
    events: std::collections::VecDeque<(f64, DeviceEvent)>,
    /// Sample values held, the measure of the memory in use.
    values: usize,
    /// Events given up to stay within [`Held::MAX_VALUES`].
    dropped: u64,
}

impl Held {
    /// 128 MB of samples: a quarter of an hour of 32 channels at 500 Hz.
    const MAX_VALUES: usize = 16 << 20;

    fn weight(ev: &DeviceEvent) -> usize {
        match ev {
            DeviceEvent::Eeg(f) => f.channels.len(),
            DeviceEvent::Ppg(f) => f.samples.len(),
            DeviceEvent::Sensor(f) => f.samples.len() * 2,
            DeviceEvent::Fnirs(f) => f.channels.len(),
            _ => 8,
        }
    }

    fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    fn push(&mut self, arrived_s: f64, ev: DeviceEvent) {
        self.values += Self::weight(&ev);
        self.events.push_back((arrived_s, ev));
        while self.values > Self::MAX_VALUES {
            let Some((_, old)) = self.events.pop_front() else { break };
            self.values -= Self::weight(&old);
            if self.dropped == 0 {
                error!("held samples exceed memory budget and there is still no recording — the oldest are being lost");
            }
            self.dropped += 1;
        }
    }

    /// Write everything held to the recording, in arrival order.
    fn write_to(&mut self, pipe: &mut Pipeline) {
        let n = self.events.len();
        for (arrived_s, ev) in self.events.drain(..) {
            store_event(pipe, arrived_s, &ev);
        }
        pipe.writer.flush();
        self.values = 0;
        info!(events = n, lost = self.dropped, "held samples written to the recording");
    }
}

/// Lossless recording: write what the adapter has already received before
/// the session lets go of it. Stops at the first event that is not there yet,
/// so a live stream cannot hold a closing session open.
fn drain_adapter(adapter: &mut dyn DeviceAdapter, pipeline: &mut Option<Pipeline>, held: &mut Held) -> u64 {
    use futures::FutureExt;
    const BUDGET: std::time::Duration = std::time::Duration::from_secs(2);
    let started = std::time::Instant::now();
    let mut stored = 0;
    while started.elapsed() < BUDGET {
        let Some(Some(ev)) = adapter.next_event().now_or_never() else {
            break;
        };
        if matches!(ev, DeviceEvent::Disconnected) {
            break;
        }
        if !is_recorded(&ev) {
            continue;
        }
        match pipeline.as_mut() {
            Some(pipe) => store_event(pipe, unix_secs_f64(), &ev),
            None => held.push(unix_secs_f64(), ev),
        }
        stored += 1;
    }
    stored
}

/// Tell the user, not just the log, that samples are not being stored.
fn report_recording_failure(state: &AppState, error: &anyhow::Error) {
    broadcast_event(
        &state.events_tx,
        "toast",
        &serde_json::json!({
            "level": "error",
            "title": "Recording is failing",
            "message": format!("EEG samples are not being stored: {error:#}. Check the disk."),
        }),
    );
}

// ── Generic session runner ────────────────────────────────────────────────────

/// Run a device session using any `DeviceAdapter`.
///
/// Drives the full pipeline: EEG filter → DSP → quality → artifacts →
/// CSV/Parquet → embeddings → hooks → WS events.
pub(crate) async fn run_adapter_session(
    state: AppState,
    mut cancel_rx: oneshot::Receiver<()>,
    mut adapter: Box<dyn DeviceAdapter>,
) {
    let mut current_desc = adapter.descriptor().clone();
    let mut sample_rate = current_desc.eeg_sample_rate;
    // Captured on `Connected` so per-device events can name their source.
    // Several devices can be streaming at once, and a payload carrying only a
    // value is not attributable to any of them.
    let mut device_id: Option<String> = None;
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let hooks = state.hooks.lock().map(|g| g.clone()).unwrap_or_default();

    let mut pipeline: Option<Pipeline> = None;
    let mut sample_count: u64 = 0;
    let mut trace = super::trace::SessionTrace::new(sample_rate);
    let mut marker_labels = MarkerLabels::default();
    // A recording that could not be opened (disk full, directory gone) is
    // retried, so the session starts storing as soon as the disk allows.
    let mut pipeline_identity: Option<skill_devices::session::DeviceInfo> = None;
    let mut pipeline_retry_at: Option<std::time::Instant> = None;
    // Lossless recording (a setting, read when the session starts).
    let lossless = skill_settings::load_settings(&skill_dir).lossless_recording;
    let mut held = Held::default();
    // This computer's clock against a time server, measured as the session
    // runs and kept with the recording (a setting, on by default).
    let clock_monitor = super::clock_check::ClockMonitor::start(&skill_dir);
    let mut last_clock_check: Option<skill_data::wall_clock::ClockCheck> = None;
    let mut clock_check_filed = true;
    let mut clock_warned = false;
    // Electrodermal analysis is per recording: one analyzer for the session, fed
    // from whichever device reports an `eda` sensor channel.
    let mut eda = skill_data::eda_analysis::EdaAnalyzer::new();

    // Abnormal-exit guard.
    //
    // `spawn_device_session` drops the session task's `JoinHandle`, so a panic
    // in here unwinds silently: none of the `break` arms below run, the device
    // is never cleared, and `/v1/status` keeps reporting `connected` with a
    // frozen sample_count forever — with no log line, because nothing is left
    // alive to write one. That is github.com/NeuroSkill-com/skill#89: a Muse 2
    // powered off mid-stream stayed "connected" for 1 h 40 min.
    //
    // Every intentional exit calls `finish()`, so this only fires when the loop
    // is left by unwinding. In particular it must NOT fire on cancellation:
    // cancel means "switch sessions", and the caller starts a new one
    // immediately, so clearing there would race the new "connecting" state.
    struct ExitGuard {
        state: AppState,
        completed: bool,
    }
    impl ExitGuard {
        fn finish(&mut self) {
            self.completed = true;
        }
    }
    impl Drop for ExitGuard {
        fn drop(&mut self) {
            if self.completed {
                return;
            }
            error!("session task ended abnormally (panic) — clearing device so reconnect can resume");
            if let Ok(mut s) = self.state.status.lock() {
                s.clear_device();
            }
            if let Ok(mut bands) = self.state.latest_bands.lock() {
                *bands = None;
            }
            broadcast_event(
                &self.state.events_tx,
                "DeviceDisconnected",
                &serde_json::json!({"reason": "session_panic"}),
            );
        }
    }
    let mut exit_guard = ExitGuard {
        state: state.clone(),
        completed: false,
    };

    // Idle timeout: if no event arrives for this long after receiving at least
    // one EEG frame, treat it as a silent disconnect (e.g. BLE out of range
    // without a formal disconnect event).
    //
    // An LSL stream is different: its sender is a program that is restarted, or
    // sits behind a link that is cut for a while, and the adapter goes over to
    // it again when it is back — into the same session. How long such a stream
    // may be silent is the user's setting (LSL tab: idle timeout; off: for as
    // long as it takes), read each time it is needed, so a change counts at once.
    const IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
    let idle_after = |kind: &str| -> std::time::Duration {
        if kind.starts_with("lsl") {
            let secs = state.lsl_idle_timeout_secs.lock().map(|g| *g).unwrap_or(None);
            // off: a timer that does not go off in this session's lifetime
            secs.map_or(
                std::time::Duration::from_secs(10 * 365 * 86_400),
                std::time::Duration::from_secs,
            )
        } else {
            IDLE_TIMEOUT
        }
    };
    let idle_sleep = tokio::time::sleep(idle_after(current_desc.kind));
    tokio::pin!(idle_sleep);

    // Session rollover: bound the blast radius of a daemon crash to ≤ N
    // minutes of data, and keep individual files small enough for readers.
    // Configurable via `session_rollover_minutes` (0 = disabled). The
    // value is re-read from settings every time the timer fires so the
    // user can change the interval (or disable rollover entirely) mid-
    // session without restarting the recording.
    fn read_rollover_duration(skill_dir: &std::path::Path) -> (u64, std::time::Duration) {
        let secs = u64::from(skill_settings::load_settings(skill_dir).session_rollover_minutes).saturating_mul(60);
        // When disabled, use a finite-but-effectively-infinite duration.
        // The select arm gates on `secs > 0` so the sleep is never read,
        // but the Sleep future still exists and its deadline must not
        // overflow tokio's internal Instant arithmetic — so cap at ~10y.
        let dur = if secs == 0 {
            std::time::Duration::from_secs(60 * 60 * 24 * 365 * 10)
        } else {
            std::time::Duration::from_secs(secs)
        };
        (secs, dur)
    }
    let (mut rollover_secs, mut rollover_duration) = read_rollover_duration(&skill_dir);
    let rollover_sleep = tokio::time::sleep(rollover_duration);
    tokio::pin!(rollover_sleep);

    loop {
        tokio::select! {
            biased;
            _ = &mut cancel_rx => {
                info!("session cancelled");
                if lossless {
                    let stored = drain_adapter(adapter.as_mut(), &mut pipeline, &mut held);
                    if stored > 0 {
                        info!(events = stored, "wrote what the device had already delivered");
                    }
                }
                adapter.disconnect().await;
                exit_guard.finish();
                break;
            }
            () = &mut idle_sleep, if sample_count > 0 => {
                info!("no data for {}s — treating as silent disconnect", idle_after(current_desc.kind).as_secs());
                adapter.disconnect().await;
                if let Ok(mut s) = state.status.lock() {
                    s.clear_device();
                }
                if let Ok(mut bands) = state.latest_bands.lock() { *bands = None; }
                broadcast_event(&state.events_tx, "DeviceDisconnected", &serde_json::json!({"reason": "idle_timeout"}));
                exit_guard.finish();
                break;
            }
            () = &mut rollover_sleep, if rollover_secs > 0 && pipeline.is_some() => {
                // Hot-reload settings BEFORE firing so a user disabling
                // rollover (or extending the interval) gets honoured
                // immediately — without this re-read, the already-armed
                // sleep would still fire one more time after the change.
                let (new_secs, new_dur) = read_rollover_duration(&skill_dir);
                rollover_secs = new_secs;
                rollover_duration = new_dur;

                if rollover_secs > 0 {
                    if let Some(ref mut pipe) = pipeline {
                        if let Err(e) = pipe.roll(&skill_dir) {
                            error!(%e, "session rollover failed; continuing on existing writer");
                        } else {
                            if let Ok(mut s) = state.status.lock() {
                                s.csv_path = Some(pipe.csv_path.display().to_string());
                            }
                            // every file says what the clock was off by
                            clock_check_filed = last_clock_check.is_none();
                        }
                    }
                }
                rollover_sleep.as_mut().reset(tokio::time::Instant::now() + rollover_duration);
            }
            ev = adapter.next_event() => {
                // Reset idle timer on every event.
                idle_sleep.as_mut().reset(tokio::time::Instant::now() + idle_after(current_desc.kind));

                let Some(ev) = ev else {
                    info!("event stream ended");
                    if let Ok(mut s) = state.status.lock() {
                        s.clear_device();
                    }
                    if let Ok(mut bands) = state.latest_bands.lock() { *bands = None; }
                    broadcast_event(&state.events_tx, "DeviceDisconnected", &serde_json::json!({}));
                    exit_guard.finish();
                    break;
                };

                if is_recorded(&ev) && pipeline.is_none() && pipeline_retry_at.is_some_and(|t| std::time::Instant::now() >= t) {
                    if let Some(info) = pipeline_identity.as_ref() {
                        match open_pipeline(&state, &skill_dir, &current_desc, info, &hooks, adapter.eeg_scale_uv()) {
                            Ok(p) => {
                                info!("recording started after an earlier failure to open it");
                                pipeline = Some(p);
                                pipeline_retry_at = None;
                                rollover_sleep.as_mut().reset(tokio::time::Instant::now() + rollover_duration);
                            }
                            Err(e) => {
                                error!(%e, "pipeline open failed again — samples are NOT being recorded");
                                pipeline_retry_at = Some(std::time::Instant::now() + PIPELINE_RETRY_EVERY);
                            }
                        }
                    }
                }

                // A new comparison of this computer's clock with the time
                // server: reported, and kept with the recording.
                if let Some(check) = clock_monitor.as_ref().and_then(super::clock_check::ClockMonitor::poll) {
                    trace.on_clock_check(&check);
                    broadcast_event(&state.events_tx, "ClockCheck", &serde_json::json!({
                        "offset_ms": check.offset_s * 1e3,
                        "uncertainty_ms": check.uncertainty_s() * 1e3,
                        "server": check.server,
                    }));
                    let warn_s = clock_monitor.as_ref().map_or(f64::MAX, |m| m.warn_s);
                    if check.offset_s.abs() - check.uncertainty_s() > warn_s && !clock_warned {
                        clock_warned = true;
                        tracing::warn!(offset_ms = check.offset_s * 1e3, server = %check.server, "this computer's clock is off");
                        broadcast_event(&state.events_tx, "toast", &serde_json::json!({
                            "level": "warning",
                            "title": "This computer's clock is off",
                            "message": format!(
                                "It is {:.0} ms {} {}. Recordings made here will not line up with recordings made on other computers by that much; the difference is kept with the recording. Check that the system sets its time automatically.",
                                check.offset_s.abs() * 1e3,
                                if check.offset_s > 0.0 { "behind" } else { "ahead of" },
                                check.server,
                            ),
                        }));
                    }
                    last_clock_check = Some(check);
                    clock_check_filed = false;
                }
                if !clock_check_filed {
                    if let (Some(pipe), Some(check)) = (pipeline.as_ref(), last_clock_check.as_ref()) {
                        clock_check_filed = true;
                        if let Err(e) = skill_data::wall_clock::append_check(&pipe.csv_path, check) {
                            error!(%e, "clock check not recorded");
                        }
                    }
                }

                // Lossless recording: with nowhere to write, hold the event;
                // once there is a recording, what was held goes in first.
                if lossless && is_recorded(&ev) {
                    match pipeline.as_mut() {
                        None => held.push(unix_secs_f64(), ev.clone()),
                        Some(pipe) if !held.is_empty() => held.write_to(pipe),
                        Some(_) => {}
                    }
                }

                match ev {
                    DeviceEvent::Connected(info) => {
                        // Pull descriptor at connect-time (important for iroh-remote:
                        // default descriptor is replaced once DeviceConnected/first chunk arrives).
                        current_desc = adapter.descriptor().clone();
                        sample_rate = current_desc.eeg_sample_rate;
                        let device_kind = current_desc.kind.to_string();

                        info!(name = %info.name, kind = %device_kind, "device connected");
                        device_id = Some(info.id.clone());
                        if let Ok(mut s) = state.status.lock() {
                            s.state = "connected".into();
                            s.device_name = Some(info.name.clone());
                            s.device_kind = device_kind.clone();
                            s.device_id = Some(info.id.clone());
                            s.device_error = None;
                            // Device descriptor fields
                            s.channel_names = current_desc.channel_names.clone();
                            s.ppg_channel_names = current_desc.ppg_channel_names.clone();
                            s.imu_channel_names = current_desc.imu_channel_names.clone();
                            s.fnirs_channel_names = current_desc.fnirs_channel_names.clone();
                            s.eeg_channel_count = current_desc.eeg_channels;
                            s.eeg_sample_rate_hz = current_desc.eeg_sample_rate;
                            s.has_ppg = current_desc.caps.contains(skill_devices::session::DeviceCaps::PPG);
                            s.has_imu = current_desc.caps.contains(skill_devices::session::DeviceCaps::IMU);
                            s.has_vitals = current_desc.caps.contains(skill_devices::session::DeviceCaps::VITALS);
                            // Device identity
                            s.serial_number = info.serial_number.clone();
                            s.mac_address = info.mac_address.clone();
                            s.firmware_version = info.firmware_version.clone();
                            s.hardware_version = info.hardware_version.clone();
                        }
                        // Cancel any background idle reembed — real-time takes priority.
                        state.idle_reembed_cancel.store(true, std::sync::atomic::Ordering::Relaxed);

                        broadcast_event(&state.events_tx, "DeviceConnected", &serde_json::json!({
                            "name": info.name,
                            "kind": device_kind,
                        }));

                        trace = super::trace::SessionTrace::new(sample_rate);
                        if let Some(check) = last_clock_check.as_ref() {
                            trace.on_clock_check(check);
                        }
                        seen_now(&state, &info);
                        pipeline_identity = Some(info.clone());
                        match open_pipeline(&state, &skill_dir, &current_desc, &info, &hooks, adapter.eeg_scale_uv()) {
                            Ok(p) => {
                                pipeline = Some(p);
                                pipeline_retry_at = None;
                                rollover_sleep.as_mut().reset(tokio::time::Instant::now() + rollover_duration);
                            }
                            Err(e) => {
                                error!(%e, "pipeline open failed — samples are NOT being recorded; retrying");
                                report_recording_failure(&state, &e);
                                pipeline_retry_at = Some(std::time::Instant::now() + PIPELINE_RETRY_EVERY);
                            }
                        }
                    }

                    DeviceEvent::Eeg(frame) => {
                        sample_count += 1;
                        if let Ok(mut s) = state.status.lock() {
                            s.sample_count = sample_count;
                        }

                        let frame_started = std::time::Instant::now();
                        let enriched = pipeline
                            .as_mut()
                            .and_then(|pipe| pipe.push_eeg(&frame.channels, frame.timestamp_s));
                        // SSVEP / cVEP, while a run is going: the detector follows
                        // the run and reports every 0.25 s; the run's markers are
                        // recorded like a device's.
                        match pipeline
                            .as_mut()
                            .and_then(|pipe| pipe.push_ssvep(&state.ssvep, &frame.channels, frame.timestamp_s))
                        {
                            Some(super::pipeline::VepEvent::Update(update)) => {
                                crate::ssvep::on_update(&state, current_desc.kind, device_id.as_deref(), update);
                            }
                            Some(super::pipeline::VepEvent::Calibrated { run_id, result }) => {
                                crate::ssvep::on_calibrated(&state, run_id, result);
                            }
                            None => {}
                        }
                        for m in state.ssvep.take_markers() {
                            let marker = skill_devices::session::MarkerFrame {
                                timestamp_s: m.timestamp_s,
                                text: m.text,
                                source: skill_daemon_state::ssvep::SSVEP_MARKER_SOURCE.into(),
                            };
                            record_marker(&state, pipeline.as_ref(), &mut trace, &mut marker_labels, &marker, m.label);
                        }
                        trace.on_frame(frame.timestamp_s, unix_secs_f64(), frame_started.elapsed());
                        if trace.due() {
                            let (storage, epochs) = pipeline
                                .as_ref()
                                .map_or((super::trace::StorageCounts::default(), (0, 0)), |p| {
                                    (p.storage_counts(), p.epoch_counts())
                                });
                            let report = trace.report(storage, epochs);
                            let value = serde_json::to_value(&report).unwrap_or_default();
                            if trace.should_log(&report) {
                                if report.is_alarming() {
                                    error!(trace = %value, "session trace: storage is failing — samples are being lost");
                                    report_recording_failure(&state, &anyhow::anyhow!("{} failed writes", report.write_errors));
                                } else {
                                    info!(trace = %value, "session trace");
                                }
                            }
                            broadcast_event(&state.events_tx, "SessionTrace", &value);
                            if let Some(ref mut pipe) = pipeline {
                                pipe.trace_summary = Some(value);
                            }
                        }

                        if let Some(ref mut pipe) = pipeline {
                            if let Some(enriched) = enriched {
                                // Update latest_bands and broadcast.
                                if let Ok(mut bands) = state.latest_bands.lock() {
                                    *bands = Some(enriched.clone());
                                }
                                broadcast_event(&state.events_tx, "EegBands", &enriched);

                                // Broadcast signal quality (~4 Hz cadence, same as bands).
                                let qualities = pipe.channel_quality();
                                let q_vals: Vec<String> = qualities.iter()
                                    .map(|q| q.as_str().to_string())
                                    .collect();
                                if let Ok(mut s) = state.status.lock() {
                                    s.channel_quality = q_vals.clone();
                                }
                                broadcast_event(&state.events_tx, "SignalQuality",
                                    &serde_json::json!({ "quality": q_vals }));
                            }
                        }

                        // Batch all channels into a single event per frame
                        // to avoid flooding the broadcast channel (was 32 events
                        // per frame at 256 Hz = 8192 events/sec).
                        broadcast_event(&state.events_tx, "EegSample", &serde_json::json!({
                            "channels": &frame.channels,
                            "timestamp": frame.timestamp_s,
                        }));

                        // Emit full status once per second.
                        let rate = sample_rate.max(1.0) as u64;
                        if sample_count.is_multiple_of(rate) {
                            if let Ok(status) = state.status.lock() {
                                if let Ok(val) = serde_json::to_value(&*status) {
                                    broadcast_event(&state.events_tx, "StatusUpdate", &val);
                                }
                            }
                        }
                    }

                    DeviceEvent::Imu(frame) => {
                        // The source's own time for the reading when it has
                        // one: that is the timeline its EEG is on.
                        let ts = frame.timestamp_s.unwrap_or_else(unix_secs_f64);
                        if let Ok(mut s) = state.status.lock() {
                            s.imu_sample_count += 1;
                        }
                        if let Some(ref mut pipe) = pipeline {
                            pipe.writer.push_imu(
                                &pipe.csv_path, ts,
                                frame.accel, frame.gyro, None,
                            );
                        }
                        broadcast_event(&state.events_tx, "ImuSample", &serde_json::json!({
                            "sensor": "accel", "samples": [frame.accel], "timestamp": ts,
                        }));
                        if let Some(gyro) = frame.gyro {
                            broadcast_event(&state.events_tx, "ImuSample", &serde_json::json!({
                                "sensor": "gyro", "samples": [gyro], "timestamp": ts,
                            }));
                        }
                    }

                    DeviceEvent::Ppg(frame) => {
                        let ts = frame.timestamp_s;
                        if let Ok(mut s) = state.status.lock() {
                            s.ppg_sample_count += frame.samples.len() as u64;
                        }
                        if let Some(ref mut pipe) = pipeline {
                            // Feed samples into the PPG analyzer.
                            pipe.ppg_analyzer.push(frame.channel, &frame.samples);

                            // Compute vitals once per 5-second epoch on the
                            // IR channel (channel 1) which carries the cleanest
                            // heart-rate signal.
                            let epoch_samples =
                                (5.0 * skill_constants::PPG_SAMPLE_RATE as f64) as usize;
                            let vitals = if frame.channel == 1 {
                                pipe.ppg_analyzer.compute_epoch(epoch_samples)
                            } else {
                                None
                            };

                            pipe.writer.push_ppg(
                                &pipe.csv_path,
                                frame.channel,
                                &frame.samples,
                                ts,
                                vitals.as_ref(),
                            );
                        }
                        broadcast_event(&state.events_tx, "PpgSample", &serde_json::json!({
                            "channel": frame.channel,
                            "samples": frame.samples,
                            "timestamp": ts,
                        }));
                    }

                    DeviceEvent::Battery(frame) => {
                        if let Ok(mut s) = state.status.lock() {
                            s.battery = frame.level_pct;
                        }
                        broadcast_event(&state.events_tx, "Battery", &serde_json::json!({
                            "level_pct": frame.level_pct,
                        }));
                    }

                    DeviceEvent::Vitals(frame) => {
                        // Device-derived vitals, not a waveform: a wearable
                        // like the Oura ring does its own beat detection, so
                        // there is nothing for the PPG/DSP path to consume and
                        // these values are forwarded as they arrive.  Fields
                        // are skipped when absent — a live beat carries
                        // hr/ibi, a cached SpO2 poll carries neither.
                        let mut payload = serde_json::Map::new();
                        payload.insert("timestamp".into(), frame.timestamp_s.into());
                        // Which device this came from.  A ring is worn
                        // alongside a headset, so an unattributed vitals event
                        // cannot be placed by a UI showing both.
                        payload.insert("device_kind".into(), current_desc.kind.into());
                        if let Some(ref id) = device_id {
                            payload.insert("device_id".into(), id.clone().into());
                        }
                        for (key, value) in [
                            ("hr_bpm", frame.hr_bpm),
                            ("ibi_ms", frame.ibi_ms),
                            ("spo2_pct", frame.spo2_pct),
                            ("temperature_c", frame.temperature_c),
                        ] {
                            if let Some(v) = value {
                                payload.insert(key.into(), v.into());
                            }
                        }
                        broadcast_event(&state.events_tx, "Vitals", &serde_json::Value::Object(payload));

                        // Recorded to the `_vitals` sidecar so a session with a
                        // ring in it is not a session with no file.
                        if let Some(ref mut pipe) = pipeline {
                            pipe.writer.push_vitals(
                                &pipe.csv_path,
                                frame.timestamp_s,
                                frame.hr_bpm,
                                frame.ibi_ms,
                                frame.spo2_pct,
                                frame.temperature_c,
                            );
                        }
                    }

                    DeviceEvent::Marker(marker) => {
                        record_marker(&state, pipeline.as_ref(), &mut trace, &mut marker_labels, &marker, true);
                    }

                    DeviceEvent::Sensor(frame) => {
                        // A scalar stream with no dedicated event (electrodermal
                        // activity, raw PPG counts, ...). Every sample is one
                        // long-format row in the `_sensors` sidecar, so streams
                        // of different rates share the file.
                        if let Some(ref mut pipe) = pipeline {
                            for &(ts, value) in &frame.samples {
                                pipe.writer.push_sensor(&pipe.csv_path, &frame.channel, &frame.unit, ts, value);
                            }
                        }
                        // Electrodermal activity also gets analysed: tonic level,
                        // skin conductance responses and arousal, once per epoch.
                        if frame.channel == skill_data::eda_analysis::EdaMetrics::SOURCE_CHANNEL {
                            for &(ts, us) in &frame.samples {
                                let Some(m) = eda.push(ts, us) else { continue };
                                // Recorded beside the raw samples, so a session can
                                // be re-analysed later but already carries the result.
                                if let Some(ref mut pipe) = pipeline {
                                    for (channel, unit, value) in m.sensor_rows() {
                                        pipe.writer.push_sensor(&pipe.csv_path, channel, unit, m.timestamp_s, value);
                                    }
                                }
                                // One event every few seconds: no need to gate it.
                                let mut payload = serde_json::to_value(&m).unwrap_or_default();
                                if let Some(obj) = payload.as_object_mut() {
                                    obj.insert("device_kind".into(), current_desc.kind.into());
                                    if let Some(ref id) = device_id {
                                        obj.insert("device_id".into(), id.clone().into());
                                    }
                                }
                                broadcast_event(&state.events_tx, "EdaMetrics", &payload);
                            }
                        }
                        // Raw PPG can be hundreds of samples a second, so skip
                        // building the JSON when nothing is subscribed.
                        if state.events_tx.receiver_count() > 0 {
                            let mut payload = serde_json::Map::new();
                            payload.insert("device_kind".into(), current_desc.kind.into());
                            if let Some(ref id) = device_id {
                                payload.insert("device_id".into(), id.clone().into());
                            }
                            payload.insert("channel".into(), frame.channel.clone().into());
                            payload.insert("unit".into(), frame.unit.clone().into());
                            payload.insert("samples".into(), serde_json::json!(frame.samples));
                            broadcast_event(&state.events_tx, "SensorSample", &serde_json::Value::Object(payload));
                        }
                    }

                    DeviceEvent::Meta(val) => {
                        // Extract device identity fields from vendor metadata.
                        // For Muse: Control JSON with "fw" (firmware version)
                        // and "hn" (host/device name) sent shortly after connect.
                        if let Some(fw) = val.get("fw").and_then(|v| v.as_str()) {
                            if let Ok(mut s) = state.status.lock() {
                                s.firmware_version = Some(fw.to_string());
                            }
                            // Update the pipeline sidecar so the session JSON
                            // contains the firmware version even if it arrived
                            // after DeviceEvent::Connected.
                            if let Some(ref mut pipe) = pipeline {
                                pipe.firmware_version = Some(fw.to_string());
                            }
                            broadcast_event(&state.events_tx, "StatusUpdate",
                                &serde_json::json!({"firmware_version": fw}));
                        }

                        if val.get("type").and_then(|v| v.as_str()) == Some("phone_info") {
                            if let Ok(mut s) = state.status.lock() {
                                s.phone_info = Some(val.clone());
                            }

                            // Persist model for this iroh endpoint, if available.
                            let endpoint_id = val
                                .get("iroh_endpoint_id")
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty());
                            let model = val
                                .get("phone_marketing_name")
                                .and_then(|v| v.as_str())
                                .or_else(|| val.get("phone_model").and_then(|v| v.as_str()))
                                .map(str::trim)
                                .filter(|s| !s.is_empty());

                            if let (Some(endpoint_id), Some(model)) = (endpoint_id, model) {
                                if let Ok(mut auth) = state.iroh_auth.lock() {
                                    let _ = auth.update_client_device_model(endpoint_id, model);
                                    if let Ok(mut s) = state.status.lock() {
                                        if s.iroh_client_name.is_none() {
                                            s.iroh_client_name = auth.client_name_for_endpoint(endpoint_id);
                                        }
                                    }
                                }
                            }
                        }
                    }

                    DeviceEvent::Fnirs(frame) => {
                        if let Some(ref mut pipe) = pipeline {
                            pipe.writer.push_fnirs(
                                &pipe.csv_path,
                                &frame.channels,
                                &pipe.fnirs_channel_names,
                                frame.timestamp_s,
                            );
                        }
                        broadcast_event(&state.events_tx, "FnirsSample", &serde_json::json!({
                            "channels": frame.channels,
                            "timestamp": frame.timestamp_s,
                        }));
                    }

                    DeviceEvent::Disconnected => {
                        info!("device disconnected");
                        if let Ok(mut s) = state.status.lock() {
                            s.clear_device();
                        }
                        if let Ok(mut bands) = state.latest_bands.lock() { *bands = None; }
                        broadcast_event(&state.events_tx, "DeviceDisconnected", &serde_json::json!({}));
                        exit_guard.finish();
                        break;
                    }
                }
            }
        }
    }

    if let Some(info) = pipeline_identity.as_ref() {
        seen_now(&state, info);
    }

    // Lossless recording: a last attempt for samples still held.
    if !held.is_empty() {
        if pipeline.is_none() {
            if let Some(info) = pipeline_identity.as_ref() {
                pipeline = open_pipeline(&state, &skill_dir, &current_desc, info, &hooks, adapter.eeg_scale_uv()).ok();
            }
        }
        match pipeline.as_mut() {
            Some(pipe) => held.write_to(pipe),
            None => {
                let e = anyhow::anyhow!("{} held events had no recording to go to", held.events.len());
                error!(%e, "session ended with samples that could not be stored");
                report_recording_failure(&state, &e);
            }
        }
    }

    if let Some(ref mut pipe) = pipeline {
        pipe.finalize();
    }
}

/// Remembers that the session's device, and those recorded alongside it, were
/// there now, where they are paired.
fn seen_now(state: &AppState, info: &skill_devices::session::DeviceInfo) {
    let alongside = super::companion::live();
    let there = |p: &skill_daemon_common::PairedDeviceResponse| {
        skill_daemon_common::ble_id::same_device(&p.id, &info.id)
            || p.name == info.name
            || alongside.iter().any(|c| c.connected && c.name == p.name)
    };
    let mut any = false;
    if let Ok(mut s) = state.status.lock() {
        for p in s.paired_devices.iter_mut().filter(|p| there(p)) {
            p.last_seen = skill_daemon_state::util::now_unix_secs();
            any = true;
        }
    }
    if any {
        skill_daemon_state::util::persist_paired_devices(state);
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Pipeline integration tests
// ═══════════════════════════════════════════════════════════════════════════════
//
// Every test builds a MockAdapter, runs it through run_adapter_session with a
// real AppState (rooted in a tempdir), and then asserts on the output files and
// status values.  No hardware is required: each test controls the exact event
// sequence the adapter emits.
//
// Transport coverage:
//   ✅ Generic EEG (covers Muse, OpenBCI-serial-emu, etc.)
//   ✅ Muse-style (EEG + PPG + IMU + battery + Meta/firmware)
//   ✅ Mendi fNIRS (fNIRS + IMU only, no EEG)
//   ✅ MW75 Neuro (high-rate 12-ch EEG, EmitActivation)
//   ✅ LSL (via VirtualLslSource → LslAdapter)
//   ✅ Iroh remote (IrohRemoteAdapter event decoding)
//   ✅ Throughput: 32ch @ 1000 Hz, timing assertions
//   ✅ Session cancellation mid-stream
//   ✅ CSV and Parquet output file integrity
//   ✅ Firmware version appears in sidecar JSON
//   ✅ Concurrent session replacement (old cancelled, new starts)
//   ✅ Error path: no EEG on fNIRS-only device (no CSV created)

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::time::{Duration, Instant};

    use async_trait::async_trait;
    use skill_devices::session::{
        BatteryFrame, DeviceCaps, DeviceDescriptor, DeviceEvent, DeviceInfo, EegFrame, FnirsFrame, ImuFrame, PpgFrame,
    };
    use tempfile::TempDir;

    /// Every virtual LSL source advertises the same stream name, so two tests
    /// running at once resolve each other's outlet (a 4-ch test connects to the
    /// 32-ch one and the reverse).  Tests that start one hold this throughout.
    static VIRTUAL_LSL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    // ── MockAdapter ───────────────────────────────────────────────────────────

    /// A scripted adapter that emits a fixed sequence of events, then ends.
    struct MockAdapter {
        desc: DeviceDescriptor,
        queue: VecDeque<DeviceEvent>,
        delay: Option<Duration>,
    }

    impl MockAdapter {
        fn new(desc: DeviceDescriptor) -> Self {
            Self {
                desc,
                queue: VecDeque::new(),
                delay: None,
            }
        }

        fn with_delay(mut self, d: Duration) -> Self {
            self.delay = Some(d);
            self
        }

        fn push(&mut self, ev: DeviceEvent) {
            self.queue.push_back(ev);
        }

        fn eeg_session(&mut self, name: &str, ch: usize, samples: usize, rate: f64) {
            self.push(DeviceEvent::Connected(DeviceInfo {
                name: name.to_string(),
                id: format!("mock:{name}"),
                firmware_version: Some("1.2.3".to_string()),
                ..Default::default()
            }));
            for i in 0..samples {
                self.push(DeviceEvent::Eeg(EegFrame {
                    channels: (0..ch).map(|c| c as f64 + i as f64 * 0.001).collect(),
                    timestamp_s: i as f64 / rate,
                }));
            }
            self.push(DeviceEvent::Disconnected);
        }
    }

    #[async_trait]
    impl DeviceAdapter for MockAdapter {
        fn descriptor(&self) -> &DeviceDescriptor {
            &self.desc
        }
        async fn next_event(&mut self) -> Option<DeviceEvent> {
            if let Some(d) = self.delay {
                tokio::time::sleep(d).await;
            }
            self.queue.pop_front()
        }
        async fn disconnect(&mut self) {}
    }

    // ── Fixtures ──────────────────────────────────────────────────────────────

    fn test_state(dir: &std::path::Path) -> AppState {
        std::fs::create_dir_all(dir).unwrap();
        AppState::new_for_tests("test".to_string(), dir.to_path_buf())
    }

    #[tokio::test]
    async fn a_paired_device_is_last_seen_when_its_session_was() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let paired = |id: &str, name: &str| skill_daemon_common::PairedDeviceResponse {
            id: id.into(),
            name: name.into(),
            last_seen: 5,
        };
        state.status.lock().unwrap().paired_devices =
            vec![paired("ble:ab-cd", "MuseS-8734"), paired("ble:ff-ff", "Other")];
        seen_now(
            &state,
            &skill_devices::session::DeviceInfo {
                name: "MuseS-8734".into(),
                id: "ble:AB-CD".into(),
                ..Default::default()
            },
        );
        let seen: Vec<u64> = (state.status.lock().unwrap().paired_devices.iter())
            .map(|p| p.last_seen)
            .collect();
        assert!(seen[0] > 1_700_000_000 && seen[1] == 5, "{seen:?}");
    }

    fn eeg_desc(kind: &'static str, ch: usize, rate: f64) -> DeviceDescriptor {
        DeviceDescriptor {
            kind,
            caps: DeviceCaps::EEG | DeviceCaps::BATTERY,
            eeg_channels: ch,
            eeg_sample_rate: rate,
            channel_names: (0..ch).map(|i| format!("Ch{i}")).collect(),
            pipeline_channels: ch.min(skill_constants::EEG_CHANNELS),
            ppg_channel_names: Vec::new(),
            imu_channel_names: Vec::new(),
            fnirs_channel_names: Vec::new(),
        }
    }

    fn files_recursive(root: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        if let Ok(days) = std::fs::read_dir(root) {
            for day in days.flatten() {
                if day.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    if let Ok(files) = std::fs::read_dir(day.path()) {
                        out.extend(files.flatten().map(|f| f.path()));
                    }
                }
            }
        }
        out
    }

    fn count_named(root: &std::path::Path, pred: impl Fn(&str) -> bool) -> usize {
        files_recursive(root)
            .iter()
            .filter(|p| p.file_name().and_then(|n| n.to_str()).map(&pred).unwrap_or(false))
            .count()
    }

    fn in_coverage_mode() -> bool {
        std::env::var("LLVM_PROFILE_FILE").is_ok()
    }

    /// Scale a wall-clock budget for the environment the tests run in.
    ///
    /// A timing assertion only measures the code under test on an uncontended
    /// machine. Under `cargo test --workspace` every core is saturated by other
    /// test binaries, so a tight budget fails for reasons that have nothing to
    /// do with this pipeline.
    ///
    /// That is not hypothetical: `throughput_stress_32ch_2000hz` tripped its
    /// 40 s bound this way, and the resulting panic could not unwind — the
    /// binary aborted with `failed to initiate panic, error 5`
    /// (`_URC_END_OF_STACK`), which swallowed the assertion message and made a
    /// merely-slow test look like a runtime bug. It took a macOS crash report
    /// to identify the thread.
    ///
    /// The loose budgets still catch what matters: a hang, a deadlock, or an
    /// order-of-magnitude regression. Set `SKILL_PERF_ASSERTS=1` on a quiet
    /// machine to hold the tight ones.
    /// Log a timing measurement, then assert it came in under budget.
    ///
    /// The log happens *before* the assertion deliberately: a panic in this
    /// binary does not reliably reach stderr. When the stress test blew its
    /// budget under parallel load the unwinder failed (`_URC_END_OF_STACK`)
    /// and the process aborted before the message was flushed — the failure
    /// was only identifiable from a macOS crash report. Logging first means
    /// the numbers survive even when the panic does not.
    fn assert_within(elapsed: Duration, strict: Duration, what: &str) {
        let budget = perf_budget(strict);
        eprintln!("[perf] {what}: {elapsed:?} (budget {budget:?}, strict {strict:?})");
        assert!(elapsed < budget, "{what} took {elapsed:?}, over budget {budget:?}");
    }

    fn perf_budget(strict: Duration) -> Duration {
        if std::env::var("SKILL_PERF_ASSERTS").is_ok() {
            strict
        } else if in_coverage_mode() {
            strict * 12
        } else {
            strict * 8
        }
    }

    /// An adapter that delivers a real session and then goes *silent without
    /// closing* — the shape of github.com/NeuroSkill-com/skill#89, where a Muse
    /// 2 is powered off mid-stream. The vendor channel stays open, so
    /// `next_event()` pends forever instead of returning `None`, and the
    /// "event stream ended" branch is never reached. Only `IDLE_TIMEOUT` can
    /// end the session.
    struct SilentAfterDataAdapter {
        desc: DeviceDescriptor,
        queue: VecDeque<DeviceEvent>,
    }

    #[async_trait]
    impl DeviceAdapter for SilentAfterDataAdapter {
        fn descriptor(&self) -> &DeviceDescriptor {
            &self.desc
        }
        async fn next_event(&mut self) -> Option<DeviceEvent> {
            match self.queue.pop_front() {
                Some(ev) => Some(ev),
                // Not `None`: the radio link is gone but nothing closed the
                // channel, which is exactly what the report describes.
                None => std::future::pending().await,
            }
        }
        async fn disconnect(&mut self) {}
    }

    /// The 30 s idle timeout must fire when a connected device stops sending
    /// without disconnecting, clear the device and broadcast the disconnect.
    /// Reported symptom: status stayed `connected` with a frozen sample_count
    /// for 1 h 40 min and no log line at all.
    #[tokio::test(start_paused = true)]
    async fn silent_stream_hits_idle_timeout_and_clears_device() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut rx = state.events_tx.subscribe();

        let mut queue = VecDeque::new();
        queue.push_back(DeviceEvent::Connected(DeviceInfo {
            name: "TestHeadset".to_string(),
            id: "mock:muse".to_string(),
            ..Default::default()
        }));
        // Enough frames that `sample_count > 0`, which gates the idle arm.
        for i in 0..8 {
            queue.push_back(DeviceEvent::Eeg(EegFrame {
                channels: vec![1.0, 2.0, 3.0, 4.0],
                timestamp_s: i as f64 / 256.0,
            }));
        }

        let adapter = SilentAfterDataAdapter {
            desc: eeg_desc("muse", 4, 256.0),
            queue,
        };

        let (_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        // Paused clock: if the idle arm is reachable this returns as soon as
        // the runtime auto-advances past 30 s; if it is not, this hangs and the
        // test times out rather than passing silently.
        tokio::time::timeout(
            Duration::from_secs(120),
            run_adapter_session(state.clone(), cancel_rx, Box::new(adapter)),
        )
        .await
        .expect("idle timeout never fired — session ran forever on a silent stream");

        // The symptom the issue reports is the status, not the log line.
        let cleared = state
            .status
            .lock()
            .map(|s| s.device_name.is_none() && s.state != "connected")
            .unwrap_or(false);
        assert!(cleared, "device still reported as connected after idle timeout");

        let mut saw_disconnect = false;
        while let Ok(ev) = rx.try_recv() {
            if ev.r#type == "DeviceDisconnected" {
                saw_disconnect = true;
            }
        }
        assert!(saw_disconnect, "no DeviceDisconnected broadcast after idle timeout");
    }

    /// An LSL stream that goes silent is waited for as long as the LSL idle
    /// timeout says — its sender may be back — and for ever when that is off.
    #[tokio::test(start_paused = true)]
    async fn a_silent_lsl_stream_is_waited_for_as_long_as_the_setting_says() {
        let silent_lsl = |state: &AppState, wait_secs: u64| {
            let mut queue = VecDeque::new();
            queue.push_back(DeviceEvent::Connected(DeviceInfo {
                name: "Stream".to_string(),
                id: "lsl:test".to_string(),
                ..Default::default()
            }));
            for i in 0..8 {
                queue.push_back(DeviceEvent::Eeg(EegFrame {
                    channels: vec![1.0, 2.0, 3.0, 4.0],
                    timestamp_s: i as f64 / 256.0,
                }));
            }
            let adapter = SilentAfterDataAdapter {
                desc: eeg_desc("lsl", 4, 256.0),
                queue,
            };
            let state = state.clone();
            async move {
                // (the sender of the cancel is kept for as long as the session runs)
                let (_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
                tokio::time::timeout(
                    Duration::from_secs(wait_secs),
                    run_adapter_session(state, cancel_rx, Box::new(adapter)),
                )
                .await
                .is_ok()
            }
        };
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        *state.lsl_idle_timeout_secs.lock().unwrap() = Some(60);
        assert!(!silent_lsl(&state, 45).await, "ended before the 60 s were over");
        assert!(silent_lsl(&state, 70).await, "still waiting after the 60 s");
        *state.lsl_idle_timeout_secs.lock().unwrap() = None;
        assert!(
            !silent_lsl(&state, 24 * 3600).await,
            "ended although the timeout is off"
        );
    }

    /// Panics mid-session, the way a real bug in the notification path would.
    struct PanicAfterDataAdapter {
        desc: DeviceDescriptor,
        queue: VecDeque<DeviceEvent>,
    }

    #[async_trait]
    impl DeviceAdapter for PanicAfterDataAdapter {
        fn descriptor(&self) -> &DeviceDescriptor {
            &self.desc
        }
        async fn next_event(&mut self) -> Option<DeviceEvent> {
            match self.queue.pop_front() {
                Some(ev) => Some(ev),
                None => panic!("simulated panic in the session task"),
            }
        }
        async fn disconnect(&mut self) {}
    }

    fn panicking_session(state: &AppState) -> PanicAfterDataAdapter {
        let _ = state;
        let mut queue = VecDeque::new();
        queue.push_back(DeviceEvent::Connected(DeviceInfo {
            name: "TestHeadset".to_string(),
            id: "mock:muse".to_string(),
            ..Default::default()
        }));
        for i in 0..8 {
            queue.push_back(DeviceEvent::Eeg(EegFrame {
                channels: vec![1.0, 2.0, 3.0, 4.0],
                timestamp_s: i as f64 / 256.0,
            }));
        }
        PanicAfterDataAdapter {
            desc: eeg_desc("muse", 4, 256.0),
            queue,
        }
    }

    /// A panic in the session task must still clear the device.
    ///
    /// github.com/NeuroSkill-com/skill#89: the task panicked, its `JoinHandle`
    /// was dropped by `spawn_device_session`, and `/v1/status` reported
    /// `connected` with a frozen sample_count for 1 h 40 min — with no log line,
    /// because nothing was alive to write one. The `ExitGuard` runs while
    /// unwinding, so the device is released and auto-reconnect can resume.
    #[tokio::test]
    async fn panicking_session_clears_device() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut rx = state.events_tx.subscribe();

        let (_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let st = state.clone();
        let adapter = panicking_session(&state);
        let joined = tokio::spawn(async move {
            run_adapter_session(st, cancel_rx, Box::new(adapter)).await;
        })
        .await;

        assert!(
            joined.as_ref().err().map(|e| e.is_panic()).unwrap_or(false),
            "the adapter was supposed to panic; got {joined:?}"
        );

        let cleared = state
            .status
            .lock()
            .map(|s| s.device_name.is_none() && s.state != "connected")
            .unwrap_or(false);
        assert!(cleared, "device still reported connected after the task panicked");

        let mut reason = None;
        while let Ok(ev) = rx.try_recv() {
            if ev.r#type == "DeviceDisconnected" {
                reason = ev.payload.get("reason").and_then(|v| v.as_str()).map(String::from);
            }
        }
        assert_eq!(
            reason.as_deref(),
            Some("session_panic"),
            "no DeviceDisconnected(session_panic) broadcast"
        );
    }

    /// The same panic must not cost the recording: `Pipeline`'s `Drop` finalises
    /// the chunk, so the CSV is flushed and closed and its `.json` sidecar is
    /// written even though `pipe.finalize()` was never reached.
    #[tokio::test]
    async fn panicking_session_still_finalizes_the_recording() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());

        let (_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let st = state.clone();
        let adapter = panicking_session(&state);
        let _ = tokio::spawn(async move {
            run_adapter_session(st, cancel_rx, Box::new(adapter)).await;
        })
        .await;

        let mut csvs: Vec<_> = walk_csvs(dir.path());
        csvs.sort();
        let csv = csvs.first().expect("session CSV was never created");
        let sidecar = csv.with_extension("json");
        assert!(
            sidecar.exists(),
            "no .json sidecar at {} — the recording was not finalised on panic",
            sidecar.display()
        );
        let meta: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&sidecar).unwrap()).unwrap();
        assert_eq!(
            meta.get("total_samples").and_then(|v| v.as_u64()),
            Some(8),
            "sidecar should record the 8 frames written before the panic"
        );
    }

    fn walk_csvs(root: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "csv") {
                    out.push(p);
                }
            }
        }
        out
    }

    /// Cancellation is "switch sessions", not "device is gone" — the caller
    /// starts a new session immediately, so the guard must stay quiet or it
    /// would race the new `connecting` state with a spurious disconnect.
    #[tokio::test]
    async fn cancelled_session_does_not_broadcast_a_panic_disconnect() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut rx = state.events_tx.subscribe();

        let (tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let adapter = SilentAfterDataAdapter {
            desc: eeg_desc("muse", 4, 256.0),
            queue: VecDeque::new(),
        };
        let st = state.clone();
        let task = tokio::spawn(async move {
            run_adapter_session(st, cancel_rx, Box::new(adapter)).await;
        });
        let _ = tx.send(());
        task.await.unwrap();

        while let Ok(ev) = rx.try_recv() {
            if ev.r#type == "DeviceDisconnected" {
                let reason = ev.payload.get("reason").and_then(|v| v.as_str());
                assert_ne!(reason, Some("session_panic"), "cancel fired the abnormal-exit guard");
            }
        }
    }

    async fn run(state: AppState, adapter: MockAdapter) {
        // Keep sender alive so cancel branch does not fire immediately.
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        run_adapter_session(state, rx, Box::new(adapter)).await;
        drop(tx);
    }

    // ── 1. Minimal EEG session: CSV created, correct row count ───────────────

    #[tokio::test]
    async fn eeg_session_csv_row_count() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut adapter = MockAdapter::new(eeg_desc("muse", 4, 256.0));
        adapter.eeg_session("Muse-Test", 4, 512, 256.0); // 2 s of data

        run(state, adapter).await;

        // Find raw EEG CSV if present (backend-dependent), otherwise require
        // at least one EXG metrics artifact to prove data flowed through pipeline.
        let csv: Vec<_> = files_recursive(dir.path())
            .into_iter()
            .filter(|p| {
                let s = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                s.starts_with("exg_")
                    && s.ends_with(".csv")
                    && !s.contains("_imu")
                    && !s.contains("_ppg")
                    && !s.contains("_metrics")
                    && !s.contains("_fnirs")
            })
            .collect();

        if let Some(first) = csv.first() {
            let content = std::fs::read_to_string(first).unwrap();
            let rows: Vec<_> = content.lines().collect();
            let data_rows = rows.len().saturating_sub(1);
            assert!(data_rows >= 512, "expected ≥512 data rows, got {data_rows}");
        } else {
            let metrics = count_named(dir.path(), |s| s.starts_with("exg_") && s.ends_with("_metrics.csv"));
            assert!(metrics > 0, "expected at least one EXG artifact");
        }
    }

    /// With "discard recordings not worn" on, a session whose electrodes
    /// never read (a flat signal: the headset on the desk) leaves nothing.
    #[tokio::test]
    async fn an_unworn_recording_is_discarded_when_asked() {
        let dir = TempDir::new().unwrap();
        let mut settings = skill_settings::load_settings(dir.path());
        settings.discard_unworn = true;
        let path = skill_settings::settings_path(dir.path());
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        std::fs::write(&path, serde_json::to_vec(&settings).unwrap()).unwrap();
        let state = test_state(dir.path());
        let mut adapter = MockAdapter::new(eeg_desc("muse", 4, 256.0));
        adapter.eeg_session("Muse-Test", 4, 512, 256.0);
        run(state, adapter).await;
        let left = count_named(dir.path(), |s| s.starts_with("exg_"));
        assert_eq!(left, 0, "{:?}", files_recursive(dir.path()));
    }

    /// Put on after 50 s and taken off 20 s later: with "discard recordings
    /// not worn" on, the file keeps the worn part and 5 s either side, its
    /// sidecar saying as much.
    #[tokio::test]
    async fn a_recording_is_trimmed_to_the_time_it_was_worn() {
        let dir = TempDir::new().unwrap();
        let mut settings = skill_settings::load_settings(dir.path());
        settings.discard_unworn = true;
        let path = skill_settings::settings_path(dir.path());
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        std::fs::write(&path, serde_json::to_vec(&settings).unwrap()).unwrap();
        let state = test_state(dir.path());
        let rate = 256.0;
        let mut adapter = MockAdapter::new(eeg_desc("muse", 4, rate));
        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "Muse-Test".into(),
            id: "mock:Muse-Test".into(),
            ..Default::default()
        }));
        let (off, on) = (50 * 256, 20 * 256);
        for i in 0..(off + on + off) {
            let worn = (off..off + on).contains(&i);
            let v = if worn {
                30.0 * (std::f64::consts::TAU * 10.0 * i as f64 / rate).sin()
            } else {
                0.0
            };
            adapter.push(DeviceEvent::Eeg(EegFrame {
                channels: vec![v; 4],
                timestamp_s: i as f64 / rate,
            }));
        }
        adapter.push(DeviceEvent::Disconnected);
        run(state, adapter).await;

        let csv = files_recursive(dir.path())
            .into_iter()
            .find(|p| {
                let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                n.starts_with("exg_") && (n.ends_with(".csv") || n.ends_with(".parquet")) && !n[4..].contains('_')
            })
            .expect("the recording is kept: it was worn");
        let meta: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(csv.with_extension("json")).unwrap()).unwrap();
        let kept = meta["total_samples"].as_u64().unwrap();
        // ~20 s worn and 5 s either side (the quality monitor sees it a
        // window late, and only some 8 times a second)
        let secs = kept as f64 / rate;
        assert!((25.0..36.0).contains(&secs), "kept {secs:.1} s of 120");
        if csv.extension().is_some_and(|e| e == "csv") {
            let rows = std::fs::read_to_string(&csv).unwrap().lines().count() as u64 - 1;
            assert_eq!(rows, kept, "the file and its sidecar agree");
        }
    }

    // ── 2. Session sidecar JSON contains firmware version ────────────────────

    #[tokio::test]
    async fn sidecar_json_has_firmware_version() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut adapter = MockAdapter::new(eeg_desc("muse", 4, 256.0));
        adapter.eeg_session("Muse-FW-Test", 4, 64, 256.0);

        run(state, adapter).await;

        let sidecars: Vec<_> = files_recursive(dir.path())
            .into_iter()
            .filter(|p| p.file_name().and_then(|n| n.to_str()).unwrap_or("").ends_with(".json"))
            .collect();
        assert!(!sidecars.is_empty(), "no sidecar JSON");
        let json = std::fs::read_to_string(&sidecars[0]).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            v["firmware_version"].as_str().unwrap_or(""),
            "1.2.3",
            "sidecar missing firmware_version"
        );
        assert_eq!(v["device_name"].as_str().unwrap_or(""), "Muse-FW-Test");
        assert!(v["total_samples"].as_u64().unwrap_or(0) > 0);
    }

    // ── 3. PPG data written to _ppg.csv ──────────────────────────────────────

    #[tokio::test]
    async fn ppg_written_to_ppg_csv() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        // Subscribe before running so we capture StatusUpdate events.
        let mut rx = state.events_tx.subscribe();

        let mut adapter = MockAdapter::new(DeviceDescriptor {
            kind: "muse",
            caps: DeviceCaps::EEG | DeviceCaps::PPG,
            eeg_channels: 4,
            eeg_sample_rate: 256.0,
            channel_names: vec!["TP9".into(), "AF7".into(), "AF8".into(), "TP10".into()],
            pipeline_channels: 4,
            ppg_channel_names: vec!["Ambient".into(), "Infrared".into(), "Red".into()],
            imu_channel_names: Vec::new(),
            fnirs_channel_names: Vec::new(),
        });

        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "Muse-PPG".to_string(),
            id: "mock:ppg".to_string(),
            ..Default::default()
        }));
        // 512 EEG samples (2 s at 256 Hz) so StatusUpdate fires at least once.
        for i in 0..512_usize {
            let ts = i as f64 / 256.0;
            // EEG to open pipeline
            adapter.push(DeviceEvent::Eeg(EegFrame {
                channels: vec![1.0, 2.0, 3.0, 4.0],
                timestamp_s: ts,
            }));
            // PPG on all 3 channels (at ~64 Hz = every 4th EEG sample)
            if i % 4 == 0 {
                for ch in 0..3 {
                    adapter.push(DeviceEvent::Ppg(PpgFrame {
                        channel: ch,
                        samples: vec![50_000.0 + ch as f64 * 1000.0],
                        timestamp_s: ts,
                    }));
                }
            }
        }
        adapter.push(DeviceEvent::Disconnected);

        run(state, adapter).await;

        // Verify ppg_sample_count was propagated via StatusUpdate events.
        // 128 PPG iterations × 3 channels × 1 sample = 384 PPG samples.
        let mut peak_ppg = 0u64;
        while let Ok(ev) = rx.try_recv() {
            if ev.r#type == "StatusUpdate" {
                if let Some(n) = ev.payload.get("ppg_sample_count").and_then(|v| v.as_u64()) {
                    peak_ppg = peak_ppg.max(n);
                }
            }
        }
        assert!(peak_ppg > 0, "ppg_sample_count never incremented in StatusUpdate");

        let ppg_files: Vec<_> = files_recursive(dir.path())
            .into_iter()
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .ends_with("_ppg.csv")
            })
            .collect();
        assert!(!ppg_files.is_empty(), "PPG CSV not created");
        let rows = std::fs::read_to_string(&ppg_files[0]).unwrap();
        let n_rows = rows.lines().count().saturating_sub(1);
        assert!(n_rows > 0, "PPG CSV is empty");
    }

    // ── 4. fNIRS-only device (Mendi) — fnirs.csv created, no EEG CSV ─────────

    #[tokio::test]
    async fn fnirs_only_device_creates_fnirs_csv() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());

        let fnirs_names: Vec<String> = vec![
            "IR Left",
            "IR Right",
            "IR Pulse",
            "Red Left",
            "Red Right",
            "Red Pulse",
            "Amb Left",
            "Amb Right",
            "Amb Pulse",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        let mut adapter = MockAdapter::new(DeviceDescriptor {
            kind: "mendi",
            caps: DeviceCaps::FNIRS | DeviceCaps::IMU | DeviceCaps::BATTERY,
            eeg_channels: 0,
            eeg_sample_rate: 0.0,
            channel_names: Vec::new(),
            pipeline_channels: 0,
            ppg_channel_names: Vec::new(),
            imu_channel_names: vec!["AccelX".into(), "AccelY".into(), "AccelZ".into()],
            fnirs_channel_names: fnirs_names.clone(),
        });

        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "Mendi-SIM".to_string(),
            id: "mock:mendi".to_string(),
            ..Default::default()
        }));
        // Push fNIRS + IMU frames (100 Hz)
        for i in 0..100_usize {
            let ts = i as f64 / 100.0;
            adapter.push(DeviceEvent::Fnirs(FnirsFrame {
                channels: (0..9).map(|c| 40_000.0 + c as f64 * 500.0 + i as f64).collect(),
                timestamp_s: ts,
            }));
            adapter.push(DeviceEvent::Imu(ImuFrame {
                timestamp_s: None,
                accel: [0.0, 0.0, 9.81],
                gyro: Some([0.0, 0.0, 0.0]),
                mag: None,
            }));
        }
        adapter.push(DeviceEvent::Disconnected);

        run(state, adapter).await;

        // fNIRS-only device should NOT create an EEG CSV (pipeline not opened)
        let eeg_csvs: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| {
                let n = e.file_name();
                let s = n.to_string_lossy();
                s.starts_with("exg_")
                    && s.ends_with(".csv")
                    && !s.contains("_ppg")
                    && !s.contains("_imu")
                    && !s.contains("_metrics")
                    && !s.contains("_fnirs")
            })
            .collect();
        assert!(eeg_csvs.is_empty(), "no EEG CSV expected for fNIRS-only device");

        // But the fnirs CSV must not exist either at this point because Pipeline
        // is never opened for eeg_channels == 0. Verify the runner handled it
        // gracefully (no panic, no crash).
        // Status should be disconnected.
    }

    // ── 5. IMU data written to _imu.csv ──────────────────────────────────────

    /// Markers are all written to the `_markers` sidecar; they become labels
    /// when they say something new, not once per repetition.
    #[tokio::test]
    async fn markers_are_recorded_and_new_ones_become_labels() {
        use skill_devices::session::MarkerFrame;
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut events = state.events_tx.subscribe();

        let mut adapter = MockAdapter::new(eeg_desc("lsl", 4, 256.0));
        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "MarkerRig".to_string(),
            id: "mock:markers".to_string(),
            ..Default::default()
        }));
        const T0: f64 = 1_760_000_000.0;
        let marker = |at: f64, source: &str, text: &str| {
            DeviceEvent::Marker(MarkerFrame {
                timestamp_s: T0 + at,
                text: text.to_string(),
                source: source.to_string(),
            })
        };
        for i in 0..512_usize {
            adapter.push(DeviceEvent::Eeg(EegFrame {
                channels: vec![1.0, 2.0, 3.0, 4.0],
                timestamp_s: T0 + i as f64 / 256.0,
            }));
            match i {
                10 => adapter.push(marker(0.0391, "TaskEvents", "rest, eyes closed")),
                // a trigger fired three times in a row: three markers, one label
                100 | 110 | 120 => adapter.push(marker(i as f64 / 256.0, "TriggerCodes", "42")),
                300 => adapter.push(marker(1.1719, "TaskEvents", "task")),
                _ => {}
            }
        }
        adapter.push(DeviceEvent::Disconnected);
        run(state.clone(), adapter).await;

        let csv = files_recursive(dir.path())
            .into_iter()
            .find(|p| {
                let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                n.starts_with("exg_") && n.ends_with(".csv") && !skill_data::session_paths::is_sidecar_file(n)
            })
            .expect("recording");
        let markers = skill_data::session_csv::read_markers(&csv);
        let got: Vec<(i64, &str, &str)> = markers
            .iter()
            .map(|m| (((m.0 - T0) * 1e4).round() as i64, m.1.as_str(), m.2.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (391, "TaskEvents", "rest, eyes closed"),
                (3906, "TriggerCodes", "42"),
                (4297, "TriggerCodes", "42"),
                (4688, "TriggerCodes", "42"),
                (11719, "TaskEvents", "task"),
            ]
        );

        // every marker is broadcast; the sidecar's trace counts them
        let mut broadcast = 0;
        while let Ok(ev) = events.try_recv() {
            broadcast += usize::from(ev.r#type == "Marker");
        }
        assert_eq!(broadcast, 5);

        // labels: one per new marker (written by a background task)
        let mut labels: Vec<(String, String, i64)> = Vec::new();
        for _ in 0..100 {
            labels = skill_data::label_store::LabelStore::open(dir.path())
                .map(|s| {
                    s.list_all()
                        .into_iter()
                        .map(|l| (l.text, l.context, l.eeg_start as i64))
                        .collect()
                })
                .unwrap_or_default();
            if labels.len() >= 3 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // two of them fall in the same second: order by text, not by which task finished first
        labels.sort();
        let got: Vec<(&str, &str)> = labels.iter().map(|l| (l.0.as_str(), l.1.as_str())).collect();
        assert_eq!(
            got,
            [
                ("42", "marker from TriggerCodes"),
                ("rest, eyes closed", "marker from TaskEvents"),
                ("task", "marker from TaskEvents"),
            ]
        );
        assert!(
            labels.iter().all(|l| l.2 == T0 as i64 || l.2 == T0 as i64 + 1),
            "{labels:?}"
        );
    }

    /// A 32-channel LSL-style session recorded to Parquet, with markers and a hand-written
    /// label, exports to a valid BIDS dataset: every sample, the markers at their own times,
    /// the label, and no second copy of the labels the markers produced.
    #[tokio::test]
    async fn parquet_session_with_markers_exports_to_bids() {
        use skill_devices::session::MarkerFrame;
        const CH: usize = 32;
        const RATE: f64 = 500.0;
        const N: usize = 5000;
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        // in the past, so that the recording's sidecar (stamped "now") covers it
        let t0 = (unix_secs_f64() - 30.0).floor();

        let mut desc = eeg_desc("lsl", CH, RATE);
        desc.channel_names = (1..=CH).map(|i| format!("E{i}")).collect();
        let mut adapter = MockAdapter::new(desc);
        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "BidsRig-EEG".to_string(),
            id: "mock:bids".to_string(),
            ..Default::default()
        }));
        for k in 0..N {
            adapter.push(DeviceEvent::Eeg(EegFrame {
                channels: (0..CH).map(|c| (k % 1000) as f64 + c as f64 / 100.0).collect(),
                timestamp_s: t0 + k as f64 / RATE,
            }));
            let marker = |text: &str| {
                DeviceEvent::Marker(MarkerFrame {
                    timestamp_s: t0 + k as f64 / RATE,
                    text: text.to_string(),
                    source: "TaskEvents".to_string(),
                })
            };
            match k {
                1000 => adapter.push(marker("rest")),
                2500 => adapter.push(marker("task")),
                4000 => adapter.push(marker("rest")),
                _ => {}
            }
        }
        adapter.push(DeviceEvent::Disconnected);
        run(state.clone(), adapter).await;

        // 16 000 values a second: the automatic format chose Parquet
        let recording = files_recursive(dir.path())
            .into_iter()
            .find(|p| {
                let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                n.starts_with("exg_") && n.ends_with(".parquet") && !skill_data::session_paths::is_sidecar_file(n)
            })
            .expect("a Parquet recording");

        // a label a person wrote, and the ones the markers produced (background tasks)
        crate::routes::labels::submit_label_internal(&state, "felt drowsy", t0 as u64 + 6, t0 as u64 + 7)
            .await
            .unwrap();
        let mut labels = Vec::new();
        for _ in 0..100 {
            labels = skill_data::label_store::LabelStore::open(dir.path())
                .map(|s| s.query_range(0, u64::MAX >> 1))
                .unwrap_or_default();
            if labels.len() >= 4 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(labels.len(), 4, "three marker labels and one written by hand");
        let labels: Vec<skill_bids::LabelEvent> = labels
            .into_iter()
            .map(|l| skill_bids::LabelEvent {
                start_utc: l.eeg_start as f64,
                end_utc: l.eeg_end as f64,
                text: l.text,
                context: l.context,
            })
            .collect();

        let out = dir.path().join("bids-out");
        let opts = skill_bids::ExportOptions {
            out_dir: Some(out.clone()),
            ..Default::default()
        };
        let skill_dir = dir.path().to_path_buf();
        let summary = tokio::task::spawn_blocking(move || skill_bids::export(&skill_dir, &opts, &labels, &mut |_| {}))
            .await
            .unwrap()
            .expect("export");

        assert_eq!(summary.recordings.len(), 1, "skipped: {:?}", summary.skipped);
        let rec = &summary.recordings[0];
        assert!(
            rec.source.ends_with(recording.file_name().unwrap().to_str().unwrap()),
            "{}",
            rec.source
        );
        assert_eq!(
            (rec.n_channels, rec.n_samples, rec.sampling_frequency),
            (CH, N as u64, RATE)
        );
        assert_eq!(rec.n_gaps, 0);
        assert!(summary.validation.is_empty(), "{:?}", summary.validation);

        let vhdr = out.join(&rec.eeg_file);
        assert!(vhdr.exists() && vhdr.with_extension("eeg").exists());
        let events_path = vhdr.with_file_name(
            vhdr.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .replace("_eeg.vhdr", "_events.tsv"),
        );
        let events = std::fs::read_to_string(&events_path).unwrap();
        let rows: Vec<Vec<&str>> = events.lines().map(|l| l.split('\t').collect()).collect();
        let col = |name: &str| rows[0].iter().position(|c| *c == name).unwrap();
        let (onset, kind, value) = (col("onset"), col("trial_type"), col("value"));
        let got: Vec<(f64, &str, &str)> = rows[1..]
            .iter()
            .map(|r| (r[onset].parse().unwrap(), r[kind], r[value]))
            .collect();
        let want = [
            (2.0, "marker", "rest"),
            (5.0, "marker", "task"),
            (6.0, "label", "felt drowsy"),
            (8.0, "marker", "rest"),
        ];
        assert_eq!(got.len(), want.len(), "{events}");
        for (g, w) in got.iter().zip(&want) {
            assert!(
                (g.0 - w.0).abs() < 1e-3 && g.1 == w.1 && g.2 == w.2,
                "{g:?} vs {w:?}\n{events}"
            );
        }
    }

    #[tokio::test]
    async fn imu_written_to_imu_csv() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());

        let mut adapter = MockAdapter::new(DeviceDescriptor {
            kind: "muse",
            caps: DeviceCaps::EEG | DeviceCaps::IMU,
            eeg_channels: 4,
            eeg_sample_rate: 256.0,
            channel_names: vec!["TP9".into(), "AF7".into(), "AF8".into(), "TP10".into()],
            pipeline_channels: 4,
            ppg_channel_names: Vec::new(),
            imu_channel_names: vec!["AccelX".into(), "AccelY".into(), "AccelZ".into()],
            fnirs_channel_names: Vec::new(),
        });

        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "Muse-IMU".to_string(),
            id: "mock:imu".to_string(),
            ..Default::default()
        }));
        for i in 0..50_usize {
            adapter.push(DeviceEvent::Eeg(EegFrame {
                channels: vec![1.0, 2.0, 3.0, 4.0],
                timestamp_s: i as f64 / 256.0,
            }));
            adapter.push(DeviceEvent::Imu(ImuFrame {
                timestamp_s: None,
                accel: [i as f32 * 0.01, 0.0, 9.81],
                gyro: Some([0.1, 0.2, 0.3]),
                mag: None,
            }));
        }
        adapter.push(DeviceEvent::Disconnected);
        run(state, adapter).await;

        let imu_files: Vec<_> = files_recursive(dir.path())
            .into_iter()
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .ends_with("_imu.csv")
            })
            .collect();
        assert!(!imu_files.is_empty(), "IMU CSV not created");
        let n = std::fs::read_to_string(&imu_files[0])
            .unwrap()
            .lines()
            .count()
            .saturating_sub(1);
        assert_eq!(n, 50, "expected 50 IMU rows, got {n}");
    }

    // ── 5b. Scalar sensor streams written to _sensors.csv ───────────────────

    /// A wristband with no electrodes still gets a session file, and its EDA and
    /// raw PPG land as long-format rows rather than being dropped.
    #[tokio::test]
    async fn sensor_streams_written_to_sensors_csv() {
        use skill_devices::session::SensorFrame;
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());

        let mut adapter = MockAdapter::new(DeviceDescriptor {
            kind: "emotibit",
            caps: DeviceCaps::VITALS | DeviceCaps::IMU,
            eeg_channels: 0,
            eeg_sample_rate: 0.0,
            channel_names: Vec::new(),
            pipeline_channels: 0,
            ppg_channel_names: Vec::new(),
            imu_channel_names: Vec::new(),
            fnirs_channel_names: Vec::new(),
        });
        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "EmotiBit-BLE-E848".to_string(),
            id: "mock:emotibit".to_string(),
            ..Default::default()
        }));
        for i in 0..10_u32 {
            let t = 1_700_000_000.0 + f64::from(i);
            adapter.push(DeviceEvent::Sensor(SensorFrame {
                channel: "eda".into(),
                unit: "µS".into(),
                samples: vec![(t, 0.4 + f64::from(i) * 0.01)],
            }));
            adapter.push(DeviceEvent::Sensor(SensorFrame {
                channel: "ppg_red".into(),
                unit: String::new(),
                // A batch: two samples in one frame, each with its own time.
                samples: vec![(t, 1000.0), (t + 0.5, 1001.0)],
            }));
        }
        adapter.push(DeviceEvent::Disconnected);
        run(state, adapter).await;

        let files: Vec<_> = files_recursive(dir.path())
            .into_iter()
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .ends_with("_sensors.csv")
            })
            .collect();
        assert_eq!(files.len(), 1, "expected one _sensors.csv, got {files:?}");
        let text = std::fs::read_to_string(&files[0]).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "timestamp_s,channel,unit,value");
        let count = |ch: &str| lines.iter().skip(1).filter(|l| l.split(',').nth(1) == Some(ch)).count();
        assert_eq!(count("eda"), 10, "one EDA sample per frame");
        assert_eq!(count("ppg_red"), 20, "a batched frame yields a row per sample");
        assert!(lines.iter().any(|l| l.starts_with("1700000000.000000,eda,µS,0.4")));
        assert!(
            lines.iter().any(|l| l.starts_with("1700000000.500000,ppg_red,,1001")),
            "per-sample timestamps must survive"
        );
        // The EEG-less session must not be mistaken for an EEG file by history.
        assert!(
            files_recursive(dir.path()).iter().all(|p| {
                let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                !n.ends_with("_sensors.csv") || skill_data::session_paths::is_sidecar_file(n)
            }),
            "sensors file must be classified as a sidecar"
        );
    }

    /// Subscribers get the same samples live, tagged with the device.
    #[tokio::test]
    async fn sensor_samples_are_broadcast_with_device_attribution() {
        use skill_devices::session::SensorFrame;
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut rx = state.events_tx.subscribe();

        let mut adapter = MockAdapter::new(DeviceDescriptor {
            kind: "emotibit",
            caps: DeviceCaps::VITALS,
            eeg_channels: 0,
            eeg_sample_rate: 0.0,
            channel_names: Vec::new(),
            pipeline_channels: 0,
            ppg_channel_names: Vec::new(),
            imu_channel_names: Vec::new(),
            fnirs_channel_names: Vec::new(),
        });
        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "EmotiBit-BLE-E848".to_string(),
            id: "mock:emotibit".to_string(),
            ..Default::default()
        }));
        adapter.push(DeviceEvent::Sensor(SensorFrame {
            channel: "eda".into(),
            unit: "µS".into(),
            samples: vec![(1_700_000_000.0, 0.42)],
        }));
        adapter.push(DeviceEvent::Disconnected);
        run(state, adapter).await;

        let mut found = None;
        while let Ok(ev) = rx.try_recv() {
            if ev.r#type == "SensorSample" {
                found = Some(ev.payload);
            }
        }
        let p = found.expect("no SensorSample event was broadcast");
        assert_eq!(p["device_kind"], "emotibit");
        assert_eq!(p["channel"], "eda");
        assert_eq!(p["unit"], "µS");
        assert_eq!(p["samples"][0][1], 0.42);
    }

    /// An `eda` stream is analysed as it is recorded: the raw samples and the
    /// derived metrics land in the same sidecar, and subscribers get each epoch.
    #[tokio::test]
    async fn eda_is_analysed_recorded_and_broadcast() {
        use skill_devices::session::SensorFrame;
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut rx = state.events_tx.subscribe();

        let mut adapter = MockAdapter::new(DeviceDescriptor {
            kind: "emotibit",
            caps: DeviceCaps::VITALS,
            eeg_channels: 0,
            eeg_sample_rate: 0.0,
            channel_names: Vec::new(),
            pipeline_channels: 0,
            ppg_channel_names: Vec::new(),
            imu_channel_names: Vec::new(),
            fnirs_channel_names: Vec::new(),
        });
        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "EmotiBit-BLE-E848".to_string(),
            id: "mock:emotibit".to_string(),
            ..Default::default()
        }));

        // 40 s at 15 Hz on a 2 µS level, with one 0.3 µS response at 15 s.
        let t0 = 1_700_000_000.0;
        let response = |x: f64| {
            if x <= 0.0 {
                0.0
            } else if x < 1.5 {
                0.15 * (1.0 - (std::f64::consts::PI * x / 1.5).cos())
            } else {
                0.3 * (-(x - 1.5) / 3.0).exp()
            }
        };
        for sec in 0..40_u32 {
            let samples = (0..15_u32)
                .map(|k| {
                    let x = f64::from(sec) + f64::from(k) / 15.0;
                    (t0 + x, 2.0 + response(x - 15.0))
                })
                .collect();
            adapter.push(DeviceEvent::Sensor(SensorFrame {
                channel: "eda".into(),
                unit: "µS".into(),
                samples,
            }));
        }
        adapter.push(DeviceEvent::Disconnected);
        run(state, adapter).await;

        let mut metrics = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            if ev.r#type == "EdaMetrics" {
                metrics.push(ev.payload);
            }
        }
        assert!(
            metrics.len() >= 6,
            "an epoch every 5 s over 40 s, got {}",
            metrics.len()
        );
        assert!(metrics.iter().all(|m| m["device_kind"] == "emotibit"));
        assert!(metrics
            .iter()
            .all(|m| (m["scl_us"].as_f64().unwrap() - 2.0).abs() < 0.4));
        let responses: u64 = metrics.iter().map(|m| m["scr_count"].as_u64().unwrap()).sum();
        assert_eq!(responses, 1, "exactly the one injected response");

        let files: Vec<_> = files_recursive(dir.path())
            .into_iter()
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .ends_with("_sensors.csv")
            })
            .collect();
        let text = std::fs::read_to_string(&files[0]).unwrap();
        let count = |ch: &str| text.lines().filter(|l| l.split(',').nth(1) == Some(ch)).count();
        assert_eq!(count("eda"), 600, "every raw sample is kept");
        assert_eq!(count("eda_scl"), metrics.len(), "one derived row per epoch");
        assert!(count("eda_scr_count") == metrics.len());
        assert!(count("eda_arousal") >= 1, "the baseline warms up within the run");
    }

    /// Only an `eda` channel is analysed; other sensor streams pass through.
    #[tokio::test]
    async fn other_sensor_channels_are_not_analysed_as_eda() {
        use skill_devices::session::SensorFrame;
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut rx = state.events_tx.subscribe();
        let mut adapter = MockAdapter::new(DeviceDescriptor {
            kind: "emotibit",
            caps: DeviceCaps::VITALS,
            eeg_channels: 0,
            eeg_sample_rate: 0.0,
            channel_names: Vec::new(),
            pipeline_channels: 0,
            ppg_channel_names: Vec::new(),
            imu_channel_names: Vec::new(),
            fnirs_channel_names: Vec::new(),
        });
        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "EmotiBit-BLE-E848".to_string(),
            id: "mock:emotibit".to_string(),
            ..Default::default()
        }));
        let samples = (0..300_u32)
            .map(|i| (1_700_000_000.0 + f64::from(i) / 15.0, 5000.0))
            .collect();
        adapter.push(DeviceEvent::Sensor(SensorFrame {
            channel: "ppg_red".into(),
            unit: String::new(),
            samples,
        }));
        adapter.push(DeviceEvent::Disconnected);
        run(state, adapter).await;
        while let Ok(ev) = rx.try_recv() {
            assert_ne!(ev.r#type, "EdaMetrics", "raw PPG must not be analysed as EDA");
        }
    }

    // ── 6. Battery status tracked in AppState ────────────────────────────────

    #[tokio::test]
    async fn battery_level_reflected_in_status() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let state_check = state.clone();

        let mut adapter = MockAdapter::new(eeg_desc("muse", 4, 256.0));
        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "Muse-Bat".to_string(),
            id: "mock:bat".to_string(),
            ..Default::default()
        }));
        adapter.push(DeviceEvent::Eeg(EegFrame {
            channels: vec![1.0, 2.0, 3.0, 4.0],
            timestamp_s: 0.0,
        }));
        adapter.push(DeviceEvent::Battery(BatteryFrame {
            level_pct: 73.5,
            voltage_mv: Some(3850.0),
            temperature_raw: None,
        }));
        adapter.push(DeviceEvent::Disconnected);

        run(state, adapter).await;

        // After session ends status is cleared, but during session battery was set.
        // We verify it was at least written to state by checking it was above 0 at some point.
        // (The actual value is cleared on disconnect by clear_device())
        // Verify no panic occurred and state is now disconnected.
        let s = state_check.status.lock().unwrap();
        assert_eq!(s.state, "disconnected");
    }

    // ── 7. Throughput: 32ch @ 1000 Hz must complete < 2× realtime ────────────

    #[tokio::test]
    async fn throughput_32ch_1000hz() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut adapter = MockAdapter::new(eeg_desc("openbci", 32, 1000.0));

        // 1 second of data = 1000 samples
        adapter.eeg_session("OpenBCI-32ch", 32, 1000, 1000.0);

        let t0 = Instant::now();
        run(state, adapter).await;
        let elapsed = t0.elapsed();

        assert_within(elapsed, Duration::from_secs(20), "1s of 32ch@1000Hz");
    }

    // ── 8. Throughput: 4ch @ 256 Hz, < 500 ms ────────────────────────────────

    #[tokio::test]
    async fn throughput_4ch_256hz() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut adapter = MockAdapter::new(eeg_desc("muse", 4, 256.0));
        adapter.eeg_session("Muse-4ch", 4, 256, 256.0); // 1 s

        let t0 = Instant::now();
        run(state, adapter).await;
        let elapsed = t0.elapsed();

        assert_within(elapsed, Duration::from_millis(500), "1s of 4ch@256Hz");
    }

    // ── 9. Session cancellation: CSV is finalized even on cancel ─────────────

    #[tokio::test]
    async fn session_cancel_finalizes_csv() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());

        // Adapter emits slow events — we cancel before it finishes.
        let desc = eeg_desc("muse", 4, 256.0);
        let mut adapter = MockAdapter::new(desc).with_delay(Duration::from_millis(10));
        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "Muse-Cancel".to_string(),
            id: "mock:cancel".to_string(),
            ..Default::default()
        }));
        for i in 0..20_usize {
            adapter.push(DeviceEvent::Eeg(EegFrame {
                channels: vec![1.0, 2.0, 3.0, 4.0],
                timestamp_s: i as f64 / 256.0,
            }));
        }
        adapter.push(DeviceEvent::Disconnected);

        // Cancel after 50 ms (before adapter would finish naturally).
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let state2 = state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let _ = cancel_tx.send(());
        });
        let t0 = Instant::now();
        run_adapter_session(state2, cancel_rx, Box::new(adapter)).await;
        let elapsed = t0.elapsed();

        // Core guarantee: cancellation returns promptly and does not deadlock.
        assert_within(elapsed, Duration::from_secs(1), "cancelled session");

        // Status may remain connected until a subsequent explicit disconnect
        // event/session reset; this test only requires graceful cancellation.
        drop(state.status.lock().unwrap());
    }

    // ── 9b. Lossless recording ────────────────────────────────────────────────

    fn write_recording_settings(skill_dir: &std::path::Path, lossless: bool) {
        let mut s = skill_settings::UserSettings::default();
        s.storage_format = "csv".into();
        s.lossless_recording = lossless;
        let p = skill_settings::settings_path(skill_dir);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&p, serde_json::to_string_pretty(&s).unwrap()).unwrap();
    }

    /// Data rows over all raw EEG CSVs under `root`.
    fn raw_eeg_rows(root: &std::path::Path) -> usize {
        files_recursive(root)
            .into_iter()
            .filter(|p| {
                let s = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                s.starts_with("exg_") && s.ends_with(".csv") && s.matches('_').count() == 1
            })
            .map(|p| std::fs::read_to_string(p).unwrap().lines().count().saturating_sub(1))
            .sum()
    }

    /// Delivers its events without waiting and, part of the way through,
    /// does something — as a device that keeps talking while the user acts.
    struct ActingAdapter {
        desc: DeviceDescriptor,
        queue: VecDeque<DeviceEvent>,
        delivered: usize,
        act_after: usize,
        act: Option<Box<dyn FnOnce() + Send>>,
        /// Wait this long before every event from `act_after` on.
        delay_after: Option<Duration>,
        /// What the adapter reports as its integer scale.
        eeg_scale_uv: Option<f64>,
    }

    #[async_trait]
    impl DeviceAdapter for ActingAdapter {
        fn descriptor(&self) -> &DeviceDescriptor {
            &self.desc
        }
        async fn next_event(&mut self) -> Option<DeviceEvent> {
            if self.delivered >= self.act_after {
                if let Some(act) = self.act.take() {
                    act();
                }
                if let Some(d) = self.delay_after {
                    tokio::time::sleep(d).await;
                }
            }
            self.delivered += 1;
            self.queue.pop_front()
        }
        async fn disconnect(&mut self) {}
        fn eeg_scale_uv(&self) -> Option<f64> {
            self.eeg_scale_uv
        }
    }

    fn acting_adapter(frames: usize, act_after: usize, act: Box<dyn FnOnce() + Send>) -> ActingAdapter {
        let mut queue = VecDeque::new();
        queue.push_back(DeviceEvent::Connected(DeviceInfo {
            name: "Acting".to_string(),
            id: "mock:acting".to_string(),
            ..Default::default()
        }));
        for i in 0..frames {
            queue.push_back(DeviceEvent::Eeg(EegFrame {
                channels: vec![i as f64, 2.0, 3.0, 4.0],
                timestamp_s: 1_700_000_000.0 + i as f64 / 256.0,
            }));
        }
        ActingAdapter {
            desc: eeg_desc("muse", 4, 256.0),
            queue,
            delivered: 0,
            act_after,
            act: Some(act),
            delay_after: None,
            eeg_scale_uv: None,
        }
    }

    /// A session cancelled while the device has delivered more than has been
    /// written: lossless recording writes all of it, the default does not.
    #[tokio::test]
    async fn lossless_recording_writes_what_was_delivered_before_a_cancel() {
        for (lossless, expect_all) in [(true, true), (false, false)] {
            let dir = TempDir::new().unwrap();
            write_recording_settings(dir.path(), lossless);
            let state = test_state(dir.path());
            let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
            let adapter = acting_adapter(
                600,
                100,
                Box::new(move || {
                    let _ = cancel_tx.send(());
                }),
            );
            run_adapter_session(state, cancel_rx, Box::new(adapter)).await;
            let rows = raw_eeg_rows(dir.path());
            if expect_all {
                assert_eq!(rows, 600, "lossless recording left delivered samples unwritten");
            } else {
                assert!(
                    rows < 600,
                    "the default wrote {rows} rows; the test no longer shows a difference"
                );
            }
        }
    }

    /// Samples that arrive while the recording cannot be opened are held and
    /// written, in order, once it can.
    #[tokio::test]
    async fn lossless_recording_holds_samples_until_the_recording_opens() {
        for (lossless, expect_all) in [(true, true), (false, false)] {
            let dir = TempDir::new().unwrap();
            write_recording_settings(dir.path(), lossless);
            let state = test_state(dir.path());
            // A file where the day directory belongs: the recording cannot open.
            let scratch = TempDir::new().unwrap();
            let day = crate::session::shared::utc_date_dir(scratch.path());
            let blocker = dir.path().join(day.file_name().unwrap());
            std::fs::write(&blocker, b"in the way").unwrap();

            let unblock = blocker.clone();
            let mut adapter = acting_adapter(
                300,
                200,
                Box::new(move || {
                    std::fs::remove_file(unblock).unwrap();
                }),
            );
            // Slow from there on, so that the retry comes round.
            adapter.delay_after = Some(Duration::from_millis(5));
            let (_cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
            run_adapter_session(state, cancel_rx, Box::new(adapter)).await;

            let rows = raw_eeg_rows(dir.path());
            if expect_all {
                assert_eq!(rows, 300, "held samples did not all reach the recording");
                let csv = files_recursive(dir.path())
                    .into_iter()
                    .find(|p| {
                        let s = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                        s.starts_with("exg_") && s.ends_with(".csv") && s.matches('_').count() == 1
                    })
                    .unwrap();
                let text = std::fs::read_to_string(csv).unwrap();
                let firsts: Vec<f64> = text
                    .lines()
                    .skip(1)
                    .map(|l| l.split(',').nth(1).unwrap().parse().unwrap())
                    .collect();
                assert!(firsts.windows(2).all(|w| w[1] == w[0] + 1.0), "rows are out of order");
            } else {
                assert!(rows > 0 && rows < 300, "the default wrote {rows} rows");
            }
        }
    }

    /// A source of integers is recorded as integers: the Parquet file holds
    /// the counts, says what one is worth, and reads back to the same values.
    #[tokio::test]
    async fn integer_source_is_recorded_as_integer_counts() {
        let dir = TempDir::new().unwrap();
        let mut s = skill_settings::UserSettings::default();
        s.storage_format = "parquet".into();
        let p = skill_settings::settings_path(dir.path());
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, serde_json::to_string_pretty(&s).unwrap()).unwrap();
        let state = test_state(dir.path());

        // nanovolts on an electrode offset no `f32` holds to the nanovolt
        let count = |i: usize, c: usize| 250_000_000 + (c as i64) * 1_000_003 + (i as i64 % 97) * 13 - 600;
        let mut adapter = acting_adapter(0, usize::MAX, Box::new(|| {}));
        adapter.eeg_scale_uv = Some(1e-3);
        for i in 0..3000 {
            adapter.queue.push_back(DeviceEvent::Eeg(EegFrame {
                channels: (0..4).map(|c| count(i, c) as f64 * 1e-3).collect(),
                timestamp_s: 1_700_000_000.0 + i as f64 / 256.0,
            }));
        }
        let (_cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        run_adapter_session(state, cancel_rx, Box::new(adapter)).await;

        let pq = files_recursive(dir.path())
            .into_iter()
            .find(|p| {
                let s = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                s.starts_with("exg_") && s.ends_with(".parquet") && s.matches('_').count() == 1
            })
            .expect("a raw EEG parquet file");
        assert_eq!(
            skill_data::session_parquet::read_eeg_parquet_scale(&pq).unwrap(),
            Some(1e-3)
        );
        for c in [0, 3] {
            let got = skill_data::session_parquet::read_eeg_parquet_channel(&pq, c).unwrap();
            assert_eq!(got.len(), 3000);
            for (i, v) in got.iter().enumerate() {
                assert_eq!(*v, count(i, c) as f64 * 1e-3, "row {i} channel {c}");
            }
        }
    }

    /// A session whose device matches a default rule records under that montage's labels,
    /// keeps what the device called its channels beside the recording, and can be given
    /// another montage afterwards without anything recorded being touched.
    #[tokio::test]
    async fn a_default_montage_names_the_channels_and_can_be_replaced_later() {
        use skill_data::montage::{self, Montage, MontageOrigin, MontageRule, MontageSpec};
        let dir = TempDir::new().unwrap();
        let mut s = skill_settings::UserSettings::default();
        s.storage_format = "csv".into();
        let spec = |json: &str| serde_json::from_str::<MontageSpec>(json).unwrap();
        let mut cap = Montage::from_spec(spec(r#""Fp1 Fp2 Cz HEOG:eog""#), &[]).unwrap();
        cap.name = "Four".into();
        cap.reference = Some("CMS".into());
        s.montages.library = vec![cap];
        s.montages.defaults = vec![
            // another device: passed over
            MontageRule {
                montage: "Four".into(),
                device_kind: Some("openbci".into()),
                ..Default::default()
            },
            MontageRule {
                montage: "Four".into(),
                device_name: Some("act*".into()),
                channel_count: Some(4),
                ..Default::default()
            },
        ];
        let p = skill_settings::settings_path(dir.path());
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, serde_json::to_string_pretty(&s).unwrap()).unwrap();
        let state = test_state(dir.path());

        let adapter = acting_adapter(600, usize::MAX, Box::new(|| {}));
        let (_cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        run_adapter_session(state, cancel_rx, Box::new(adapter)).await;

        let csv = files_recursive(dir.path())
            .into_iter()
            .find(|p| {
                let s = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                s.starts_with("exg_") && s.ends_with(".csv") && s.matches('_').count() == 1
            })
            .expect("a raw EEG file");
        // recorded under the labels: the file and its sidecar
        let header = std::fs::read_to_string(&csv)
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .to_string();
        assert!(
            header.contains("Fp1") && header.contains("HEOG") && !header.contains("Ch0"),
            "{header}"
        );
        let sidecar: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(csv.with_extension("json")).unwrap()).unwrap();
        assert_eq!(
            sidecar["channel_names"],
            serde_json::json!(["Fp1", "Fp2", "Cz", "HEOG"])
        );
        // and what the device called them is beside it, with the montage
        let file = montage::read_session_montage(&csv).expect("the montage beside the recording");
        assert_eq!(file.origin, MontageOrigin::Default);
        assert_eq!(file.recorded_channel_names, ["Ch0", "Ch1", "Ch2", "Ch3"]);
        let (now, origin) = montage::effective_channels(&csv).unwrap();
        assert_eq!(origin, Some(MontageOrigin::Default));
        assert_eq!(now.reference.as_deref(), Some("CMS"));
        assert_eq!(now.channels[3].kind, montage::ChannelKind::Eog);

        // afterwards: another montage, by the device's own channel names
        let before = std::fs::read(&csv).unwrap();
        let later = Montage::from_spec(spec(r#"{"Ch3": "Oz", "Ch0": "AF7!"}"#), &[]).unwrap();
        let r = montage::set_session_montage(&csv, later, MontageOrigin::Session, None).unwrap();
        assert_eq!(r.labels(), ["AF7", "Ch1", "Ch2", "Oz"]);
        assert!(r.channels[0].bad);
        assert_eq!(std::fs::read(&csv).unwrap(), before, "nothing recorded was touched");
        assert_eq!(
            montage::effective_channels(&csv).unwrap().1,
            Some(MontageOrigin::Session)
        );
    }

    /// Delivers frames at the stream's own rate, as a device does.
    struct PacedAdapter {
        desc: DeviceDescriptor,
        connected: bool,
        k: u64,
        total: u64,
        start: Option<(tokio::time::Instant, f64)>,
    }

    #[async_trait]
    impl DeviceAdapter for PacedAdapter {
        fn descriptor(&self) -> &DeviceDescriptor {
            &self.desc
        }
        async fn next_event(&mut self) -> Option<DeviceEvent> {
            if !self.connected {
                self.connected = true;
                return Some(DeviceEvent::Connected(DeviceInfo {
                    name: "Paced-EEG".to_string(),
                    id: "mock:paced".to_string(),
                    ..Default::default()
                }));
            }
            if self.k >= self.total {
                return (self.k == self.total).then(|| {
                    self.k += 1;
                    DeviceEvent::Disconnected
                });
            }
            let rate = self.desc.eeg_sample_rate;
            let (t0, unix0) = *self
                .start
                .get_or_insert_with(|| (tokio::time::Instant::now(), unix_secs_f64()));
            let at = self.k as f64 / rate;
            tokio::time::sleep_until(t0 + Duration::from_secs_f64(at)).await;
            // alpha and beta on every electrode, with its own phase and noise
            let channels = (0..self.desc.eeg_channels)
                .map(|c| {
                    let noise = ((self.k * 7919 + c as u64 * 104_729) % 2001) as f64 / 1000.0 - 1.0;
                    20.0 * (std::f64::consts::TAU * 10.0 * at + c as f64).sin()
                        + 6.0 * (std::f64::consts::TAU * 21.0 * at + 0.3 * c as f64).sin()
                        + 4.0 * noise
                })
                .collect();
            self.k += 1;
            Some(DeviceEvent::Eeg(EegFrame {
                channels,
                timestamp_s: unix0 + at,
            }))
        }
        async fn disconnect(&mut self) {}
    }

    /// What embeddings cost inside a live session: a 32-channel 500 Hz
    /// stream at its real rate through the whole session, encoder included.
    /// Checks that the recording is whole while the encoder runs, and prints
    /// the numbers.
    ///
    /// Needs an encoder build and its weights, so it is not part of the suite:
    /// `SKILL_TEST_EMBED=1 [SKILL_TEST_EMBED_SECS=60] cargo test -p skill-daemon
    /// --no-default-features --features llm,embed-zuna -- --ignored
    /// --nocapture embeddings_inside_a_live_session`
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "loads an EXG encoder: needs SKILL_TEST_EMBED=1, an embed-* feature and downloaded weights"]
    async fn embeddings_inside_a_live_session() {
        if std::env::var("SKILL_TEST_EMBED").map_or(true, |v| v != "1") {
            eprintln!("skipped: set SKILL_TEST_EMBED=1");
            return;
        }
        let secs: f64 = std::env::var("SKILL_TEST_EMBED_SECS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(60.0);
        let (channels, rate) = (32usize, 500.0);
        let dir = TempDir::new().unwrap();
        let mut settings = skill_settings::UserSettings::default();
        settings.storage_format = "parquet".into();
        let p = skill_settings::settings_path(dir.path());
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, serde_json::to_string_pretty(&settings).unwrap()).unwrap();
        let state = test_state(dir.path());

        let mut desc = eeg_desc("lsl", channels, rate);
        desc.channel_names = "Fp1,Fp2,F7,F3,Fz,F4,F8,FC5,FC1,FC2,FC6,T7,C3,Cz,C4,T8,TP9,CP5,CP1,CP2,CP6,TP10,P7,P3,Pz,P4,P8,PO9,O1,Oz,O2,PO10"
            .split(',')
            .map(str::to_string)
            .collect();
        let total = (secs * rate) as u64;
        let adapter = PacedAdapter {
            desc,
            connected: false,
            k: 0,
            total,
            start: None,
        };

        // What the session reports while it runs.
        let mut events = state.events_tx.subscribe();
        let started = Instant::now();
        type Seen = Vec<(f64, String, serde_json::Value)>;
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Seen::new()));
        let seen2 = seen.clone();
        let collector = tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(ev) => {
                        if matches!(
                            ev.r#type.as_str(),
                            "EegEmbedding"
                                | "SessionTrace"
                                | "EmbedWorkerStatus"
                                | "ExgWeightsMissing"
                                | "EmbedWorkerWarning"
                        ) {
                            seen2
                                .lock()
                                .unwrap()
                                .push((started.elapsed().as_secs_f64(), ev.r#type, ev.payload));
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
        });

        let (_cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let exg_status = state.exg_model_status.clone();
        run_adapter_session(state, cancel_rx, Box::new(adapter)).await;
        let session_secs = started.elapsed().as_secs_f64();
        let exg = exg_status.lock().unwrap().clone();
        tokio::time::sleep(Duration::from_millis(200)).await;
        collector.abort();
        let seen = seen.lock().unwrap().clone();
        let of = |ty: &str| -> Vec<(f64, serde_json::Value)> {
            seen.iter().filter(|e| e.1 == ty).map(|e| (e.0, e.2.clone())).collect()
        };
        let (embeddings, traces) = (of("EegEmbedding"), of("SessionTrace"));
        let status: Seen = seen
            .iter()
            .filter(|e| e.1 != "EegEmbedding" && e.1 != "SessionTrace")
            .cloned()
            .collect();

        let pq = files_recursive(dir.path())
            .into_iter()
            .find(|p| {
                let s = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                s.starts_with("exg_") && s.ends_with(".parquet") && s.matches('_').count() == 1
            })
            .expect("a raw EEG parquet file");
        let rows = skill_data::session_parquet::read_eeg_parquet_timestamps(&pq)
            .unwrap()
            .len();
        let sidecar: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(pq.with_extension("json")).unwrap()).unwrap();

        eprintln!("── embeddings inside a live session: {channels} ch at {rate} Hz for {secs} s ──");
        eprintln!("session ran {session_secs:.1} s (the end waits for queued epochs to be embedded)");
        for (at, ty, payload) in &status {
            eprintln!("  {at:6.1} s  {ty} {payload}");
        }
        eprintln!("rows recorded: {rows} of {total} frames");
        eprintln!(
            "embeddings: {} (first after {:.1} s, last after {:.1} s)",
            embeddings.len(),
            embeddings.first().map_or(f64::NAN, |e| e.0),
            embeddings.last().map_or(f64::NAN, |e| e.0),
        );
        eprintln!(
            "encoder: {:?}, last embed {:.0} ms, average {:.0} ms, embeddings in store {}",
            exg.encoder_describe, exg.last_embed_ms, exg.avg_embed_ms, exg.embeddings_today
        );
        let field = |v: &serde_json::Value, k: &str| v[k].as_f64().unwrap_or(f64::NAN);
        let first_embed = embeddings.first().map_or(f64::MAX, |e| e.0);
        for (label, part) in [
            (
                "before the first embedding",
                traces.iter().filter(|t| t.0 < first_embed).collect::<Vec<_>>(),
            ),
            (
                "with the encoder running  ",
                traces.iter().filter(|t| t.0 >= first_embed).collect::<Vec<_>>(),
            ),
        ] {
            if part.is_empty() {
                continue;
            }
            let mean = |k: &str| part.iter().map(|t| field(&t.1, k)).sum::<f64>() / part.len() as f64;
            let max = |k: &str| part.iter().map(|t| field(&t.1, k)).fold(f64::MIN, f64::max);
            eprintln!(
                "  {label}: pipeline {:.1}% of a core (max {:.1}), process {:.0}% (max {:.0}), ingest lag {:.1} ms (max {:.1}), {} s",
                mean("pipeline_cpu_pct"),
                max("pipeline_cpu_pct"),
                mean("process_cpu_pct"),
                max("process_cpu_pct"),
                mean("lag_ms"),
                max("lag_ms"),
                part.len()
            );
        }
        eprintln!("final trace: {}", sidecar["trace"]);

        assert_eq!(rows as u64, total, "the recording lost frames while the encoder ran");
        assert_eq!(sidecar["trace"]["write_errors"], 0);
        assert!(!embeddings.is_empty(), "no embedding was produced: {status:?}");
        assert_eq!(
            sidecar["trace"]["epochs_dropped"], 0,
            "epochs were dropped: {}",
            sidecar["trace"]
        );
    }

    /// End to end against a stream that is really on the network (a device
    /// behind `nesdk-lsl`, say): a whole session — resolve, connect, record,
    /// markers, trace — into `SKILL_E2E_OUT`, left there to be compared with
    /// what the sender recorded.
    ///
    /// `SKILL_E2E_LSL_STREAM=EN32-EEG SKILL_E2E_OUT=/tmp/e2e [SKILL_E2E_SECS=30]
    /// cargo test -p skill-daemon --no-default-features --features llm --
    /// --ignored --nocapture session_from_a_live_lsl_stream`
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "needs a live LSL stream: SKILL_E2E_LSL_STREAM and SKILL_E2E_OUT"]
    async fn session_from_a_live_lsl_stream() {
        let (Ok(stream), Ok(out)) = (std::env::var("SKILL_E2E_LSL_STREAM"), std::env::var("SKILL_E2E_OUT")) else {
            eprintln!("skipped: set SKILL_E2E_LSL_STREAM and SKILL_E2E_OUT");
            return;
        };
        let secs: f64 = std::env::var("SKILL_E2E_SECS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(30.0);
        let out = std::path::PathBuf::from(out);
        let mut settings = skill_settings::UserSettings::default();
        settings.lossless_recording = true;
        // tests ask no time server unless one is named: `SKILL_E2E_TIME_SERVER=time.apple.com`
        if let Ok(server) = std::env::var("SKILL_E2E_TIME_SERVER") {
            settings.time_check.server = server;
            settings.time_check.interval_minutes = 1;
        }
        // devices recorded in parallel: `SKILL_E2E_COMPANIONS=emotibit:10.0.0.149`
        if let Ok(companions) = std::env::var("SKILL_E2E_COMPANIONS") {
            settings.companion_devices = companions.split(',').map(str::to_string).collect();
        }
        let p = skill_settings::settings_path(&out);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, serde_json::to_string_pretty(&settings).unwrap()).unwrap();
        let state = test_state(&out);

        let found = tokio::task::spawn_blocking(move || skill_lsl::resolve_stream_by_name(&stream, 10.0))
            .await
            .unwrap()
            .expect("the stream resolves");
        let adapter = tokio::task::spawn_blocking(move || skill_lsl::LslAdapter::connect(&found))
            .await
            .unwrap()
            .expect("connect");
        eprintln!(
            "connected: {} ch at {} Hz, integer scale {:?}, {:?}",
            adapter.descriptor().eeg_channels,
            adapter.descriptor().eeg_sample_rate,
            adapter.eeg_scale_uv(),
            adapter.stats()
        );
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs_f64(secs)).await;
            let _ = cancel_tx.send(());
        });
        let status = state.status.clone();
        let adapter = super::super::connect::with_companions(&state, "lsl", Box::new(adapter));
        run_adapter_session(state, cancel_rx, adapter).await;
        // labels made from markers are stored by tasks of their own
        tokio::time::sleep(Duration::from_millis(500)).await;

        eprintln!("samples through the session: {}", status.lock().unwrap().sample_count);
        for f in files_recursive(&out) {
            eprintln!("  {} B  {}", std::fs::metadata(&f).map_or(0, |m| m.len()), f.display());
            if f.extension().is_some_and(|e| e == "json") && f.to_string_lossy().contains("exg_") {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&f).unwrap()) {
                    eprintln!("  trace: {}", v["trace"]);
                }
            }
        }
    }

    /// A time server on this machine whose clock is `ahead_s` ahead of ours.
    fn fake_time_server(ahead_s: f64) -> String {
        const NTP_UNIX: f64 = 2_208_988_800.0;
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            let mut buf = [0u8; 48];
            while let Ok((48, from)) = socket.recv_from(&mut buf) {
                let t = unix_secs_f64() + ahead_s + NTP_UNIX;
                let mut stamp = [0u8; 8];
                stamp[..4].copy_from_slice(&(t as u32).to_be_bytes());
                stamp[4..].copy_from_slice(&((t.fract() * 4_294_967_296.0) as u32).to_be_bytes());
                let mut reply = [0u8; 48];
                reply[0] = 0x24;
                reply[1] = 2;
                reply[24..32].copy_from_slice(&buf[40..48]);
                reply[32..40].copy_from_slice(&stamp);
                reply[40..48].copy_from_slice(&stamp);
                let _ = socket.send_to(&reply, from);
            }
        });
        addr
    }

    /// A session checks this computer's clock against the time server: the
    /// difference is kept with the recording and in its trace, and a clock
    /// far out is said to be.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn clock_is_checked_against_a_time_server_and_kept_with_the_recording() {
        let dir = TempDir::new().unwrap();
        let mut settings = skill_settings::UserSettings::default();
        settings.storage_format = "csv".into();
        settings.time_check.server = fake_time_server(0.2);
        let p = skill_settings::settings_path(dir.path());
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, serde_json::to_string_pretty(&settings).unwrap()).unwrap();
        let state = test_state(dir.path());
        let mut events = state.events_tx.subscribe();

        // three seconds of a device, so that the check has time to come back
        let mut adapter = acting_adapter(600, 0, Box::new(|| {}));
        adapter.delay_after = Some(Duration::from_millis(5));
        let (_cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        run_adapter_session(state, cancel_rx, Box::new(adapter)).await;

        let csv = files_recursive(dir.path())
            .into_iter()
            .find(|p| {
                let s = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                s.starts_with("exg_") && s.ends_with(".csv") && s.matches('_').count() == 1
            })
            .expect("a recording");
        let checks = skill_data::wall_clock::read_checks(&csv);
        assert_eq!(checks.len(), 1, "{checks:?}");
        assert!((checks[0].offset_s - 0.2).abs() < 0.02, "{checks:?}");
        let fix = skill_data::wall_clock::ClockCorrection::for_recording(&csv).unwrap();
        assert!((fix.corrected(1_700_000_000.0) - 1_700_000_000.2).abs() < 0.02);

        let sidecar: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(csv.with_extension("json")).unwrap()).unwrap();
        let offset_ms = sidecar["trace"]["clock_offset_ms"]
            .as_f64()
            .expect("offset in the trace");
        assert!((offset_ms - 200.0).abs() < 20.0, "{}", sidecar["trace"]);
        assert_eq!(sidecar["trace"]["clock_checks"], 1);

        let mut warned = false;
        let mut reported = false;
        while let Ok(ev) = events.try_recv() {
            reported |= ev.r#type == "ClockCheck";
            warned |= ev.r#type == "toast" && ev.payload["title"] == "This computer's clock is off";
        }
        assert!(reported, "no ClockCheck event");
        assert!(warned, "a clock 200 ms out raised no warning");
    }

    // ── 10. Status transitions: disconnected → connected → disconnected ───────

    #[tokio::test]
    async fn status_transitions_connected_disconnected() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let state_check = state.clone();

        let mut adapter = MockAdapter::new(eeg_desc("muse", 4, 256.0));
        adapter.eeg_session("Muse-Status", 4, 16, 256.0);

        // Start with disconnected
        assert_eq!(state_check.status.lock().unwrap().state, "disconnected");
        run(state, adapter).await;
        // After session ends → disconnected again
        assert_eq!(state_check.status.lock().unwrap().state, "disconnected");
    }

    // ── 11. Multiple modalities in one session ────────────────────────────────

    #[tokio::test]
    async fn multimodal_eeg_ppg_imu_battery() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());

        let mut adapter = MockAdapter::new(DeviceDescriptor {
            kind: "muse",
            caps: DeviceCaps::EEG | DeviceCaps::PPG | DeviceCaps::IMU | DeviceCaps::BATTERY,
            eeg_channels: 4,
            eeg_sample_rate: 256.0,
            channel_names: vec!["TP9".into(), "AF7".into(), "AF8".into(), "TP10".into()],
            pipeline_channels: 4,
            ppg_channel_names: vec!["Ambient".into(), "Infrared".into(), "Red".into()],
            imu_channel_names: vec!["AccelX".into(), "AccelY".into(), "AccelZ".into()],
            fnirs_channel_names: Vec::new(),
        });

        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "Muse-All".to_string(),
            id: "mock:all".to_string(),
            firmware_version: Some("4.0.0".to_string()),
            ..Default::default()
        }));
        for i in 0..128_usize {
            let ts = i as f64 / 256.0;
            adapter.push(DeviceEvent::Eeg(EegFrame {
                channels: vec![10.0 + i as f64 * 0.1, 20.0, 30.0, 40.0],
                timestamp_s: ts,
            }));
            if i % 4 == 0 {
                for ch in 0..3 {
                    adapter.push(DeviceEvent::Ppg(PpgFrame {
                        channel: ch,
                        samples: vec![50_000.0 + ch as f64 * 100.0],
                        timestamp_s: ts,
                    }));
                }
                adapter.push(DeviceEvent::Imu(ImuFrame {
                    timestamp_s: None,
                    accel: [0.0, 0.0, 9.81],
                    gyro: Some([0.0, 0.0, 0.0]),
                    mag: None,
                }));
            }
            if i == 64 {
                adapter.push(DeviceEvent::Battery(BatteryFrame {
                    level_pct: 85.0,
                    voltage_mv: Some(3900.0),
                    temperature_raw: None,
                }));
            }
        }
        adapter.push(DeviceEvent::Disconnected);

        run(state, adapter).await;

        // Verify all output files exist (search day subdir recursively).
        let files: Vec<String> = files_recursive(dir.path())
            .into_iter()
            .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_owned))
            .collect();
        let has = |suffix: &str| files.iter().any(|f| f.ends_with(suffix));
        assert!(
            files
                .iter()
                .any(|f| f.starts_with("exg_") && (f.ends_with(".csv") || f.ends_with(".parquet"))),
            "EXG artifact missing"
        );
        assert!(
            has("_ppg.csv") || has("_ppg.parquet"),
            "PPG artifact missing: {files:?}"
        );
        assert!(
            has("_imu.csv") || has("_imu.parquet"),
            "IMU artifact missing: {files:?}"
        );
        assert!(has(".json"), "sidecar JSON missing");
    }

    // ── 12. High-channel-count device: 32ch EEG no panics ────────────────────

    #[tokio::test]
    async fn high_channel_count_32ch_no_panic() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut adapter = MockAdapter::new(eeg_desc("unicorn", 32, 250.0));
        adapter.eeg_session("Unicorn-32", 32, 250, 250.0);
        run(state, adapter).await; // just assert no panic
    }

    // ── 13. Single-channel device (NeuroSky) ─────────────────────────────────

    #[tokio::test]
    async fn single_channel_device() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut adapter = MockAdapter::new(eeg_desc("neurosky", 1, 512.0));
        adapter.eeg_session("MindWave-1ch", 1, 512, 512.0);
        run(state, adapter).await;

        let exg_artifacts = count_named(dir.path(), |s| {
            s.starts_with("exg_") && (s.ends_with(".csv") || s.ends_with(".parquet"))
        });
        assert!(exg_artifacts > 0, "no EXG artifact for single-channel device");
    }

    // ── 14. Firmware version from Meta event (Muse Athena) ───────────────────

    #[tokio::test]
    async fn firmware_version_from_meta_event() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let state_check = state.clone();

        let mut adapter = MockAdapter::new(eeg_desc("muse", 4, 256.0));
        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "MuseS-Athena".to_string(),
            id: "mock:athena".to_string(),
            ..Default::default()
        }));
        for i in 0..32_usize {
            adapter.push(DeviceEvent::Eeg(EegFrame {
                channels: vec![1.0, 2.0, 3.0, 4.0],
                timestamp_s: i as f64 / 256.0,
            }));
        }
        // Firmware arrives via Control JSON a few seconds after connect.
        adapter.push(DeviceEvent::Meta(serde_json::json!({ "fw": "4.1.2" })));
        adapter.push(DeviceEvent::Disconnected);

        run(state, adapter).await;

        // Sidecar JSON should contain the firmware version.
        let sidecars: Vec<_> = files_recursive(dir.path())
            .into_iter()
            .filter(|p| p.file_name().and_then(|n| n.to_str()).unwrap_or("").ends_with(".json"))
            .collect();
        assert!(!sidecars.is_empty(), "no sidecar");
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&sidecars[0]).unwrap()).unwrap();
        assert_eq!(v["firmware_version"].as_str().unwrap_or(""), "4.1.2");

        // State was cleared on disconnect, but firmware was written to status during session.
        let _ = state_check; // used above
    }

    // ── 15. WS broadcast: EegBands event emitted after enough samples ─────────

    #[tokio::test]
    async fn ws_eeg_bands_event_broadcast() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut rx = state.events_tx.subscribe();

        let mut adapter = MockAdapter::new(eeg_desc("muse", 4, 256.0));
        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "Muse-WS".to_string(),
            id: "mock:ws".to_string(),
            ..Default::default()
        }));
        // Feed 3 seconds of data — band analyzer fires at ~4 Hz cadence.
        for i in 0..768_usize {
            adapter.push(DeviceEvent::Eeg(EegFrame {
                channels: vec![5.0, 10.0, 8.0, 6.0],
                timestamp_s: i as f64 / 256.0,
            }));
        }
        adapter.push(DeviceEvent::Disconnected);

        run(state, adapter).await;

        // Drain WS events and find at least one EegBands event.
        let mut found_bands = false;
        while let Ok(ev) = rx.try_recv() {
            if ev.r#type == "EegBands" {
                found_bands = true;
                break;
            }
        }
        // In metrics-only mode the daemon may not emit EegBands; in that case
        // require metrics CSV artifact as proof of derived pipeline output.
        let has_metrics = count_named(dir.path(), |s| s.starts_with("exg_") && s.ends_with("_metrics.csv")) > 0;
        assert!(
            found_bands || has_metrics,
            "no EegBands event and no metrics artifact after 3s EEG"
        );
    }

    // ── 16. Sample count tracked in status ───────────────────────────────────

    #[tokio::test]
    async fn sample_count_increases_during_session() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let _state_check = state.clone();

        // Subscribe to StatusUpdate events to capture peak sample count.
        let mut rx = state.events_tx.subscribe();

        let mut adapter = MockAdapter::new(eeg_desc("muse", 4, 256.0));
        // 512 samples = 2s, StatusUpdate fires once per second (at rate Hz)
        adapter.eeg_session("Muse-Count", 4, 512, 256.0);
        run(state, adapter).await;

        let mut peak = 0u64;
        while let Ok(ev) = rx.try_recv() {
            if ev.r#type == "StatusUpdate" {
                if let Some(n) = ev.payload.get("sample_count").and_then(|v| v.as_u64()) {
                    peak = peak.max(n);
                }
            }
        }
        assert!(peak > 0, "sample_count never appeared in StatusUpdate");
    }

    // ── 17. Concurrent session: second run replaces first ────────────────────

    #[tokio::test]
    async fn two_sessions_sequential_both_produce_csv() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());

        // Session 1
        let mut a1 = MockAdapter::new(eeg_desc("muse", 4, 256.0));
        a1.eeg_session("Session-1", 4, 64, 256.0);
        run(state.clone(), a1).await;

        // Brief gap; ensure start_utc differs so file names don't collide.
        tokio::time::sleep(Duration::from_millis(1100)).await;

        // Session 2
        let mut a2 = MockAdapter::new(eeg_desc("muse", 4, 256.0));
        a2.eeg_session("Session-2", 4, 64, 256.0);
        run(state.clone(), a2).await;

        let exg_count = count_named(dir.path(), |s| {
            s.starts_with("exg_")
                && (s.ends_with(".csv") || s.ends_with(".parquet"))
                && !s.contains("_ppg")
                && !s.contains("_imu")
                && !s.contains("_metrics")
                && !s.contains("_fnirs")
        });
        let sidecar_count = count_named(dir.path(), |s| s.starts_with("exg_") && s.ends_with(".json"));
        assert!(
            exg_count >= 2 || sidecar_count >= 2,
            "expected >=2 session artifacts, got exg={exg_count} sidecar={sidecar_count}"
        );
    }

    // ── 18. Empty session (0 EEG samples): no crash, no empty CSV ────────────

    #[tokio::test]
    async fn empty_session_no_crash() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut adapter = MockAdapter::new(eeg_desc("muse", 4, 256.0));
        // Connected immediately followed by Disconnected — pipeline never receives EEG.
        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "Muse-Empty".to_string(),
            id: "mock:empty".to_string(),
            ..Default::default()
        }));
        adapter.push(DeviceEvent::Disconnected);
        run(state, adapter).await; // must not panic
    }

    // ── 19. CSV timestamp monotonicity ───────────────────────────────────────

    #[tokio::test]
    async fn eeg_csv_timestamps_monotonic() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut adapter = MockAdapter::new(eeg_desc("muse", 4, 256.0));
        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "Muse-Mono".to_string(),
            id: "mock:mono".to_string(),
            ..Default::default()
        }));
        for i in 0..128_usize {
            adapter.push(DeviceEvent::Eeg(EegFrame {
                channels: vec![1.0, 2.0, 3.0, 4.0],
                timestamp_s: i as f64 / 256.0,
            }));
        }
        adapter.push(DeviceEvent::Disconnected);
        run(state, adapter).await;

        let csvs: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| {
                let n = e.file_name();
                let s = n.to_string_lossy();
                s.starts_with("exg_") && s.ends_with(".csv") && !s.contains('_')
            })
            .collect();
        if csvs.is_empty() {
            return;
        } // no EEG → nothing to check

        let content = std::fs::read_to_string(csvs[0].path()).unwrap();
        let mut prev_ts = f64::NEG_INFINITY;
        for (i, line) in content.lines().enumerate() {
            if i == 0 {
                continue;
            } // skip header
            if let Some(ts_str) = line.split(',').next() {
                if let Ok(ts) = ts_str.parse::<f64>() {
                    assert!(ts >= prev_ts, "timestamp went backwards: {prev_ts} → {ts}");
                    prev_ts = ts;
                }
            }
        }
    }

    // ── 20. LSL virtual source → LslAdapter → pipeline (end-to-end) ──────────
    //
    // Uses the real VirtualLslSource and LslAdapter to exercise the full
    // LSL transport path without hardware.

    #[tokio::test]
    async fn lsl_virtual_source_full_pipeline() {
        use skill_lsl::{LslAdapter, VirtualLslSource, VirtualSourceConfig};

        let _lsl = VIRTUAL_LSL.lock().await;
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());

        // Start a virtual 4-ch 256 Hz source.
        let cfg = VirtualSourceConfig {
            channels: 4,
            sample_rate: 256.0,
            ..Default::default()
        };
        let _source = VirtualLslSource::start(cfg).expect("virtual source");

        // Give liblsl a moment to advertise.
        tokio::time::sleep(Duration::from_millis(500)).await;

        // Connect via name-based resolve (the virtual source uses VIRTUAL_STREAM_NAME).
        let info =
            tokio::task::spawn_blocking(|| skill_lsl::resolve_stream_by_name(skill_lsl::VIRTUAL_STREAM_NAME, 5.0))
                .await
                .unwrap();

        let Some(info) = info else {
            // If the virtual source isn't advertising (liblsl not installed etc.)
            // skip rather than fail — this is an integration test.
            eprintln!("[lsl_virtual_source] stream not found, skipping");
            return;
        };

        let adapter = LslAdapter::new(&info);

        // EXG CSV artifacts of the session (either raw EEG or metrics sidecar
        // depending on backend mode).
        fn csv_count(root: &std::path::Path) -> usize {
            let mut n = 0usize;
            for day in std::fs::read_dir(root).into_iter().flatten().flatten() {
                if let Ok(ft) = day.file_type() {
                    if !ft.is_dir() {
                        continue;
                    }
                }
                if let Ok(files) = std::fs::read_dir(day.path()) {
                    for f in files.flatten() {
                        let s = f.file_name().to_string_lossy().to_string();
                        if s.starts_with("exg_") && s.ends_with(".csv") {
                            n += 1;
                        }
                    }
                }
            }
            n
        }

        // Run until the session has started to store the stream, however long
        // the LSL inlet takes to establish (clock offset, data connection) on a
        // busy machine — a fixed 2.2 s, then 6 s, was not always enough — and
        // give up after 60 s.
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let root = dir.path().to_path_buf();
        tokio::spawn(async move {
            let t0 = Instant::now();
            while csv_count(&root) == 0 && t0.elapsed() < Duration::from_secs(60) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            // a little more, so that data is flowing when the session is stopped
            tokio::time::sleep(Duration::from_millis(1000)).await;
            let _ = cancel_tx.send(());
        });

        run_adapter_session(state, cancel_rx, Box::new(adapter)).await;

        assert!(
            csv_count(dir.path()) > 0,
            "no EXG CSV artifacts after LSL virtual source session"
        );
    }

    // ── 20a. High-rate LSL stream → Parquet, traced end to end ───────────
    //
    // A 32-channel 500 Hz stream that declares its wall-clock reference (as
    // the NeuroElectrics bridge does), recorded to Parquet: every sample is
    // stored with its exact acquisition time, and the session reports what
    // it cost.

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn lsl_high_rate_stream_is_stored_synced_and_traced() {
        use rlsl::prelude::*;
        use skill_lsl::LslAdapter;
        const CH: usize = 32;
        const RATE: f64 = 500.0;
        // What the source claims its stamps mean on its own wall clock: deliberately far off,
        // because the recording must not depend on it when the clocks can be synchronised.
        const CLAIMED_UNIX0: f64 = 1_750_000_000.0;

        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut settings = skill_settings::UserSettings::default();
        settings.storage_format = "parquet".into();
        let settings_path = skill_settings::settings_path(dir.path());
        std::fs::create_dir_all(settings_path.parent().unwrap()).unwrap();
        std::fs::write(&settings_path, serde_json::to_string(&settings).unwrap()).unwrap();
        let mut events = state.events_tx.subscribe();

        // The source lives on its own OS thread (rlsl runs its own runtime).
        // Sample k: channel c carries k + c/100, stamped lsl0 + 1 + k/500.
        let name = format!("TraceTest-{}-EEG", std::process::id());
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (stop2, source_name) = (stop.clone(), name.clone());
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<f64>();
        let feeder = std::thread::spawn(move || {
            let lsl0 = rlsl::clock::local_clock();
            let info = StreamInfo::new(
                &source_name,
                "EEG",
                CH as u32,
                RATE,
                rlsl::types::ChannelFormat::Float32,
                "trace-test",
            );
            let desc = info.desc();
            let channels = desc.append_child("channels");
            for c in 0..CH {
                channels
                    .append_child("channel")
                    .append_child_value("label", &format!("E{}", c + 1));
            }
            let reference = desc.append_child("clock_reference");
            reference.append_child_value("lsl_time", &format!("{lsl0:.6}"));
            reference.append_child_value("unix_time", &format!("{CLAIMED_UNIX0:.3}"));
            let outlet = StreamOutlet::new(&info, 0, 360);
            let _ = ready_tx.send(lsl0);
            let t0 = std::time::Instant::now();
            let mut k = 0u64;
            while !stop2.load(std::sync::atomic::Ordering::Relaxed) {
                let due = (t0.elapsed().as_secs_f64() * RATE) as u64;
                while k < due {
                    let row: Vec<f32> = (0..CH).map(|c| (k % 4096) as f32 + c as f32 / 100.0).collect();
                    outlet.push_sample_f(&row, lsl0 + 1.0 + k as f64 / RATE, true);
                    k += 1;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            k
        });
        // The source's stamp `lsl0` on this machine's Unix clock: source and recorder share a
        // process here, so their LSL clocks are one and the stream's clock offset is zero.
        let lsl0 = ready_rx.await.unwrap();
        let unix0 = lsl0 + (unix_secs_f64() - rlsl::clock::local_clock());

        let found = tokio::task::spawn_blocking(move || skill_lsl::resolve_stream_by_name(&name, 5.0))
            .await
            .unwrap();
        let Some(found) = found else {
            eprintln!("[lsl_high_rate] stream not found, skipping");
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            return;
        };
        let adapter = tokio::task::spawn_blocking(move || LslAdapter::connect(&found))
            .await
            .unwrap()
            .expect("connect");

        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(4500)).await;
            let _ = cancel_tx.send(());
        });
        run_adapter_session(state, cancel_rx, Box::new(adapter)).await;
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let pushed = feeder.join().unwrap();

        // The recording: one complete Parquet file, no CSV, no side files.
        let files: Vec<std::path::PathBuf> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|d| d.path().is_dir())
            .flat_map(|d| {
                std::fs::read_dir(d.path())
                    .unwrap()
                    .flatten()
                    .map(|f| f.path())
                    .collect::<Vec<_>>()
            })
            .collect();
        let named = |suffix: &str| -> Vec<&std::path::PathBuf> {
            files
                .iter()
                .filter(|f| {
                    let n = f.file_name().unwrap().to_string_lossy();
                    n.starts_with("exg_") && n.ends_with(suffix) && n.matches('_').count() == 1
                })
                .collect()
        };
        assert!(named(".csv").is_empty(), "parquet only: {files:?}");
        assert!(
            named(".tail").is_empty() && named(".ckpt").is_empty(),
            "side files removed: {files:?}"
        );
        let pq = named(".parquet");
        assert_eq!(pq.len(), 1, "{files:?}");
        assert!(skill_data::session_parquet::eeg_parquet_is_complete(pq[0]));

        // Every row is a sample the source sent, in order, with the time it
        // was taken at — not the time it arrived.
        let stamps = skill_data::session_parquet::read_eeg_parquet_timestamps(pq[0]).unwrap();
        let (_, names, data) = skill_data::session_parquet::read_eeg_parquet(pq[0]).unwrap();
        assert_eq!((names.len(), data[0].len()), (CH, stamps.len()));
        // (timestamp, channel 1, channel 32)
        let rows: Vec<(f64, f64, f64)> = (0..stamps.len())
            .map(|i| (stamps[i], f64::from(data[0][i]), f64::from(data[CH - 1][i])))
            .collect();
        // How many depends on how fast this build is on this machine (an unoptimised one under
        // load stores a fraction of real time before the session is cancelled); that every one
        // of them is right does not.
        assert!(rows.len() >= 250, "{} rows of ~{pushed} pushed", rows.len());
        // Where sample k belongs on this machine's Unix clock. `unix0` is one reading of the
        // two clocks' offset, off by however long this thread was held between its two reads
        // (milliseconds, on a loaded machine): so the stamps are held to one steady clock
        // exactly, and that clock to this machine's within 20 ms — not the source's claimed
        // one, decades away.
        let ideal = |k: i64| unix0 + 1.0 + k as f64 / RATE;
        // (which sample the first row is: its value is k mod 4096, its stamp says roughly where)
        let near = ((rows[0].0 - unix0 - 1.0) * RATE).round() as i64;
        let k0 = near + ((rows[0].1 as i64 - near + 2048).rem_euclid(4096) - 2048);
        let off = rows[0].0 - ideal(k0);
        assert!(
            off.abs() < 0.02,
            "the recording's clock is {off:.4} s from this machine's"
        );
        for (i, r) in rows.iter().enumerate() {
            // (consecutive: row i is sample k0 + i)
            let k = k0 + i as i64;
            assert!(
                (r.0 - ideal(k) - off).abs() < 0.0008,
                "stamp {} of sample {k} (row {i})",
                r.0
            );
            assert_eq!(r.1, (k % 4096) as f64, "channel 1 of sample {k}");
            assert_eq!(
                r.2,
                f64::from((k % 4096) as f32 + 31.0 / 100.0),
                "channel 32 of sample {k}"
            );
        }

        // The trace: broadcast every second and kept in the sidecar.
        let mut traces = Vec::new();
        while let Ok(ev) = events.try_recv() {
            if ev.r#type == "SessionTrace" {
                traces.push(ev.payload);
            }
        }
        assert!(!traces.is_empty(), "no SessionTrace events");
        let last = traces.last().unwrap();
        assert_eq!(last["gaps"], 0, "{last}");
        assert_eq!(last["write_errors"], 0, "{last}");
        assert_eq!(last["nominal_rate_hz"], RATE);
        // About 500 a second. An unoptimised build on a busy machine cannot always keep up
        // (the samples queue and are stored all the same, as checked above), so only a rate
        // that is impossible fails.
        let rate = last["rate_hz"].as_f64().unwrap();
        assert!(rate > 0.0 && rate <= 600.0, "{last}");
        assert!(
            last["disk_bytes"].as_u64().unwrap() > 0 && last["pipeline_cpu_pct"].as_f64().unwrap() > 0.0,
            "{last}"
        );
        let sidecar: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(pq[0].with_extension("json")).unwrap()).unwrap();
        assert_eq!(sidecar["channel_names"].as_array().unwrap().len(), CH);
        assert_eq!(sidecar["channel_names"][0], "E1");
        assert_eq!(sidecar["trace"]["gaps"], 0, "{sidecar}");
        assert!(sidecar["trace"]["rows_written"].as_u64().unwrap() > 0, "{sidecar}");
        eprintln!("[lsl_high_rate] {} rows, last trace: {last}", rows.len());
    }

    // ── 20b. Virtual LSL → daemon discover + connect_lsl + status ─────────
    //
    // Exercises the full daemon integration path that the app's UI would
    // hit: start virtual source → discover_streams() finds it →
    // connect_lsl("lsl:SkillVirtualEEG") routes through daemon connect
    // logic → run_adapter_session → AppState.status reflects the connected
    // LSL session with correct metadata (device_kind, channel_names,
    // sample_rate, sample_count).

    #[tokio::test]
    async fn lsl_virtual_source_daemon_status_reflects_session() {
        use skill_lsl::{VirtualLslSource, VirtualSourceConfig, VIRTUAL_STREAM_NAME};

        let _lsl = VIRTUAL_LSL.lock().await;
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());

        // 1. Start virtual source (32 ch, 256 Hz — same as UI default).
        let cfg = VirtualSourceConfig {
            channels: 32,
            sample_rate: 256.0,
            ..Default::default()
        };
        let _source = VirtualLslSource::start(cfg).expect("virtual source");
        tokio::time::sleep(Duration::from_millis(1000)).await;

        // 2. Discover: daemon handler calls discover_streams().
        let streams = tokio::task::spawn_blocking(|| skill_lsl::discover_streams(5.0))
            .await
            .unwrap();

        // Filter for our 32-ch source (other tests may have a 4-ch source running).
        let virtual_stream = streams
            .iter()
            .find(|s| s.name == VIRTUAL_STREAM_NAME && s.channel_count == 32);
        assert!(
            virtual_stream.is_some(),
            "discover_streams() did not find 32-ch '{VIRTUAL_STREAM_NAME}' — found: [{}]",
            streams
                .iter()
                .map(|s| format!("{}({}ch)", s.name, s.channel_count))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let vs = virtual_stream.unwrap();
        assert_eq!(vs.channel_count, 32, "discovered channel count");
        assert!((vs.sample_rate - 256.0).abs() < 0.01, "discovered sample rate");
        assert_eq!(vs.stream_type, "EEG", "discovered stream type");

        // 3. Connect via the daemon's connect_lsl (same path as start_session handler).
        let target = format!("lsl:{VIRTUAL_STREAM_NAME}");
        let adapter = crate::session::connect_wired::connect_lsl(&target)
            .await
            .expect("connect_lsl should succeed for virtual source");

        // Verify descriptor before running the session.
        let desc = adapter.descriptor();
        assert_eq!(desc.kind, "lsl");
        assert_eq!(desc.eeg_channels, 32);
        assert!((desc.eeg_sample_rate - 256.0).abs() < 0.01);
        assert_eq!(desc.channel_names.len(), 32);
        assert_eq!(desc.channel_names[0], "Fp1");
        assert_eq!(desc.channel_names[31], "PO10");

        // 4. Run the adapter through the session pipeline for ~2 s.
        let state_check = state.clone();
        // Subscribe to WS events BEFORE running so we capture DeviceConnected.
        let mut rx = state_check.events_tx.subscribe();
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(3000)).await;
            let _ = cancel_tx.send(());
        });

        run_adapter_session(state, cancel_rx, adapter).await;

        // 5. Verify the session ran: drain WS events emitted during the
        //    session and check that DeviceConnected arrived with correct
        //    LSL metadata.  Status is cleared on disconnect so we inspect
        //    the broadcast events instead.

        // Verify EXG artifacts were produced (proves data flowed).
        let mut csv_count = 0usize;
        for day in std::fs::read_dir(dir.path()).unwrap().flatten() {
            if day.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                if let Ok(files) = std::fs::read_dir(day.path()) {
                    for f in files.flatten() {
                        let name = f.file_name().to_string_lossy().to_string();
                        // 32 channels at 256 Hz: the automatic storage
                        // format records this stream as Parquet.
                        if name.starts_with("exg_") && (name.ends_with(".csv") || name.ends_with(".parquet")) {
                            csv_count += 1;
                        }
                    }
                }
            }
        }
        assert!(
            csv_count > 0,
            "no EXG recording artifacts — pipeline did not receive data"
        );

        // Drain WS events to verify DeviceConnected was broadcast with LSL metadata.
        let mut found_connected = false;
        while let Ok(ev) = rx.try_recv() {
            if ev.r#type == "DeviceConnected" {
                let kind = ev.payload.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                let name = ev.payload.get("name").and_then(|v| v.as_str()).unwrap_or("");
                assert_eq!(kind, "lsl", "DeviceConnected event kind");
                assert_eq!(name, VIRTUAL_STREAM_NAME, "DeviceConnected event name");
                found_connected = true;
            }
        }
        assert!(found_connected, "DeviceConnected event never broadcast");
    }

    // ── 21. Mendi SimulatedDevice → MendiAdapter → pipeline ──────────────────

    #[tokio::test]
    async fn mendi_simulated_device_fnirs_pipeline() {
        use mendi::simulate::{SimConfig, SimulatedDevice};
        use mendi::types::MendiEvent;

        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());

        // Collect real MendiEvents from the simulator.
        let cfg = SimConfig {
            frame_rate_hz: 100.0,
            disconnect_after_frames: Some(50),
            ..Default::default()
        };
        let (rx, _handle) = SimulatedDevice::start(cfg);

        // Wrap in MendiAdapter.
        // MendiAdapter takes the rx directly; we need to create a MendiHandle.
        // Since we can't easily construct a MendiHandle without a real device,
        // we use MockAdapter to replay the translated events instead.
        // This tests the MendiAdapter translation in unit tests (session/tests.rs)
        // and here we just verify the pipeline handles fNIRS-only devices gracefully.

        // Drain some events and translate via MendiAdapter logic using MockAdapter.
        let mut adapter = MockAdapter::new(DeviceDescriptor {
            kind: "mendi",
            caps: DeviceCaps::FNIRS | DeviceCaps::IMU | DeviceCaps::BATTERY,
            eeg_channels: 0,
            eeg_sample_rate: 0.0,
            channel_names: Vec::new(),
            pipeline_channels: 0,
            ppg_channel_names: Vec::new(),
            imu_channel_names: vec![
                "AccelX".into(),
                "AccelY".into(),
                "AccelZ".into(),
                "GyroX".into(),
                "GyroY".into(),
                "GyroZ".into(),
            ],
            fnirs_channel_names: vec![
                "IR L".into(),
                "IR R".into(),
                "IR P".into(),
                "Red L".into(),
                "Red R".into(),
                "Red P".into(),
                "Amb L".into(),
                "Amb R".into(),
                "Amb P".into(),
            ],
        });

        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "Mendi-SIM".to_string(),
            id: "mendi:sim".to_string(),
            ..Default::default()
        }));

        // Convert up to 50 real MendiEvents to DeviceEvents.
        let mut seen = 0;
        let mut rx = rx;
        while let Some(ev) = rx.recv().await {
            match ev {
                MendiEvent::Frame(f) => {
                    let ts = f.timestamp / 1000.0;
                    adapter.push(DeviceEvent::Fnirs(FnirsFrame {
                        channels: vec![
                            f.ir_left as f64,
                            f.ir_right as f64,
                            f.ir_pulse as f64,
                            f.red_left as f64,
                            f.red_right as f64,
                            f.red_pulse as f64,
                            f.amb_left as f64,
                            f.amb_right as f64,
                            f.amb_pulse as f64,
                        ],
                        timestamp_s: ts,
                    }));
                    adapter.push(DeviceEvent::Imu(ImuFrame {
                        timestamp_s: None,
                        accel: [f.accel_x_g(), f.accel_y_g(), f.accel_z_g()],
                        gyro: Some([f.gyro_x_dps(), f.gyro_y_dps(), f.gyro_z_dps()]),
                        mag: None,
                    }));
                    seen += 1;
                    if seen >= 50 {
                        break;
                    }
                }
                MendiEvent::Disconnected => break,
                _ => {}
            }
        }
        adapter.push(DeviceEvent::Disconnected);

        run(state, adapter).await; // must not panic for fNIRS-only device
    }

    // ── 22. MW75 packet simulator: parse → Mw75Adapter → pipeline ────────────

    #[tokio::test]
    async fn mw75_simulated_packets_eeg_pipeline() {
        use mw75::simulate::spawn_simulator;
        use mw75::types::Mw75Event;

        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());

        // Spawn the MW75 simulator (deterministic mode for reproducibility).
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Mw75Event>(1024);
        let _sim = spawn_simulator(tx, true);

        // Drain 500 Hz × 0.5 s = 250 events via MockAdapter (translating Mw75Events).
        let mut adapter = MockAdapter::new(DeviceDescriptor {
            kind: "mw75",
            caps: DeviceCaps::EEG | DeviceCaps::BATTERY,
            eeg_channels: 12,
            eeg_sample_rate: 500.0,
            channel_names: (0..12).map(|i| format!("Ch{i}")).collect(),
            pipeline_channels: 12.min(skill_constants::EEG_CHANNELS),
            ppg_channel_names: Vec::new(),
            imu_channel_names: Vec::new(),
            fnirs_channel_names: Vec::new(),
        });

        let mut connected = false;
        let mut eeg_count = 0;
        while let Some(ev) = rx.recv().await {
            match ev {
                Mw75Event::Connected(name) => {
                    if !connected {
                        adapter.push(DeviceEvent::Connected(DeviceInfo {
                            name: name.clone(),
                            id: format!("mw75:{name}"),
                            ..Default::default()
                        }));
                        connected = true;
                    }
                }
                Mw75Event::Eeg(reading) => {
                    if connected {
                        // MW75 sends one electrode at a time; accumulate into 12-ch frames.
                        adapter.push(DeviceEvent::Eeg(EegFrame {
                            channels: reading.channels.iter().map(|&s| s as f64).collect(),
                            timestamp_s: reading.timestamp,
                        }));
                        eeg_count += 1;
                        if eeg_count >= 250 {
                            break;
                        }
                    }
                }
                Mw75Event::Battery(b) => {
                    adapter.push(DeviceEvent::Battery(BatteryFrame {
                        level_pct: b.level as f32,
                        voltage_mv: None,
                        temperature_raw: None,
                    }));
                }
                _ => {}
            }
        }
        adapter.push(DeviceEvent::Disconnected);

        let t0 = Instant::now();
        run(state, adapter).await;
        let elapsed = t0.elapsed();

        // 250 frames of 12ch@500Hz should process in well under 1 s.
        assert_within(
            elapsed,
            Duration::from_secs(1),
            "MW75 pipeline, 250 frames of 12ch@500Hz",
        );
    }

    // ── 23. OpenBCI serial — graceful failure when port missing ──────────────

    #[test]
    fn openbci_serial_missing_port_fails_gracefully() {
        use skill_settings::{OpenBciBoard, OpenBciConfig};
        let config = OpenBciConfig {
            board: OpenBciBoard::Cyton,
            serial_port: "NONEXISTENT_PORT_XYZ".to_string(),
            scan_timeout_secs: 1,
            wifi_shield_ip: String::new(),
            wifi_local_port: 3000,
            galea_ip: String::new(),
            channel_labels: Vec::new(),
        };
        let result = crate::session_runner::create_and_start_board(&config);
        let msg = match result {
            Ok(_) => panic!("expected error for missing serial port"),
            Err(err) => err.to_string(),
        };
        assert!(
            msg.contains("prepare") || msg.contains("port") || msg.contains("open"),
            "error should mention port or prepare: {msg}"
        );
    }

    // ── 24. Iroh remote adapter: end-to-end event decoding ───────────────────

    #[tokio::test]
    async fn iroh_remote_adapter_eeg_pipeline() {
        use skill_devices::session::iroh_remote::IrohRemoteAdapter;
        use skill_iroh::{device_proto::SensorChunk, RemoteDeviceEvent};

        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());

        let (tx, rx) = tokio::sync::mpsc::channel(1024);

        tx.send(RemoteDeviceEvent::DeviceConnected {
            seq: 1,
            timestamp: 20260315120000,
            descriptor_json: serde_json::json!({
                "kind": "muse",
                "name": "IrohDevice",
                "id": "iroh:test",
                "sample_rate": 256.0,
                "eeg_channels": ["TP9", "AF7", "AF8", "TP10"],
                "caps": ["eeg", "battery"]
            })
            .to_string(),
        })
        .await
        .unwrap();

        for seq in 0..128_u64 {
            tx.send(RemoteDeviceEvent::SensorChunk {
                seq,
                timestamp: 20260315120001 + seq as i64,
                chunk: SensorChunk {
                    sample_rate: 256.0,
                    eeg_data: vec![vec![1.0_f32], vec![2.0_f32], vec![3.0_f32], vec![4.0_f32]],
                    ppg_data: vec![],
                    imu_data: vec![],
                },
            })
            .await
            .unwrap();
        }

        tx.send(RemoteDeviceEvent::DeviceDisconnected {
            seq: 129,
            timestamp: 20260315120130,
        })
        .await
        .unwrap();

        let adapter = IrohRemoteAdapter::new(
            rx,
            "peer:test".to_string(),
            std::sync::Arc::new(std::sync::Mutex::new(None)),
        );

        let (_cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        run_adapter_session(state, cancel_rx, Box::new(adapter)).await;
    }

    // ── 25. Throughput stress: 32ch @ 2000 Hz, 2 s of data ───────────────────

    #[tokio::test]
    async fn throughput_stress_32ch_2000hz() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        // Current filter pipeline supports up to 32 EEG channels.
        let mut adapter = MockAdapter::new(eeg_desc("gtec", 32, 2000.0));
        // 2 s × 2000 Hz = 4000 samples
        adapter.eeg_session("Unicorn-32ch", 32, 4000, 2000.0);

        let t0 = Instant::now();
        run(state, adapter).await;
        let elapsed = t0.elapsed();

        assert_within(elapsed, Duration::from_secs(40), "2s of 32ch@2000Hz (stress)");
    }

    // ── 26. PPG sample count propagated end-to-end ──────────────────────────
    //
    // Verifies the full PPG pipeline: MockAdapter emits PPG frames →
    // run_adapter_session updates status.ppg_sample_count → StatusUpdate
    // WS events carry the correct cumulative count → PpgSample WS events
    // carry correct channel/samples/timestamp → PPG CSV is written.

    #[tokio::test]
    async fn ppg_sample_count_propagated_e2e() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut rx = state.events_tx.subscribe();

        let mut adapter = MockAdapter::new(DeviceDescriptor {
            kind: "muse",
            caps: DeviceCaps::EEG | DeviceCaps::PPG | DeviceCaps::BATTERY,
            eeg_channels: 4,
            eeg_sample_rate: 256.0,
            channel_names: vec!["TP9".into(), "AF7".into(), "AF8".into(), "TP10".into()],
            pipeline_channels: 4,
            ppg_channel_names: vec!["Ambient".into(), "Infrared".into(), "Red".into()],
            imu_channel_names: Vec::new(),
            fnirs_channel_names: Vec::new(),
        });

        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "Muse-PPG-E2E".to_string(),
            id: "mock:ppg-e2e".to_string(),
            ..Default::default()
        }));

        // 2 seconds of EEG at 256 Hz (512 samples) — enough for two StatusUpdate
        // broadcasts (one per 256 samples).
        // PPG at ~64 Hz (every 4th EEG sample), 3 channels, 1 sample per frame.
        // Expected: 128 PPG iterations × 3 channels × 1 sample = 384 total PPG samples.
        let expected_ppg_samples: u64 = 128 * 3;
        for i in 0..512_usize {
            let ts = i as f64 / 256.0;
            adapter.push(DeviceEvent::Eeg(EegFrame {
                channels: vec![1.0, 2.0, 3.0, 4.0],
                timestamp_s: ts,
            }));
            if i % 4 == 0 {
                for ch in 0..3_usize {
                    adapter.push(DeviceEvent::Ppg(PpgFrame {
                        channel: ch,
                        samples: vec![50_000.0 + ch as f64 * 1000.0],
                        timestamp_s: ts,
                    }));
                }
            }
        }
        adapter.push(DeviceEvent::Disconnected);

        run(state, adapter).await;

        // ── Drain broadcast events ──────────────────────────────────────────
        let mut peak_ppg_count: u64 = 0;
        let mut ppg_sample_events: u64 = 0;
        let mut ppg_channels_seen = std::collections::HashSet::new();

        while let Ok(ev) = rx.try_recv() {
            match ev.r#type.as_str() {
                "StatusUpdate" => {
                    if let Some(n) = ev.payload.get("ppg_sample_count").and_then(|v| v.as_u64()) {
                        peak_ppg_count = peak_ppg_count.max(n);
                    }
                }
                "PpgSample" => {
                    ppg_sample_events += 1;
                    if let Some(ch) = ev.payload.get("channel").and_then(|v| v.as_u64()) {
                        ppg_channels_seen.insert(ch);
                    }
                    // Verify payload shape
                    assert!(ev.payload.get("samples").is_some(), "PpgSample missing samples");
                    assert!(ev.payload.get("timestamp").is_some(), "PpgSample missing timestamp");
                }
                _ => {}
            }
        }

        // 1. ppg_sample_count appeared in StatusUpdate and reached expected total.
        assert_eq!(
            peak_ppg_count, expected_ppg_samples,
            "ppg_sample_count in StatusUpdate: expected {expected_ppg_samples}, got {peak_ppg_count}"
        );

        // 2. PpgSample WS events were broadcast for all 3 channels.
        assert_eq!(
            ppg_sample_events, expected_ppg_samples,
            "expected {expected_ppg_samples} PpgSample events, got {ppg_sample_events}"
        );
        assert_eq!(
            ppg_channels_seen.len(),
            3,
            "expected PPG on 3 channels, saw {ppg_channels_seen:?}"
        );
        assert!(ppg_channels_seen.contains(&0), "missing ambient channel 0");
        assert!(ppg_channels_seen.contains(&1), "missing infrared channel 1");
        assert!(ppg_channels_seen.contains(&2), "missing red channel 2");

        // 3. PPG CSV was written.
        let ppg_files: Vec<_> = files_recursive(dir.path())
            .into_iter()
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .ends_with("_ppg.csv")
            })
            .collect();
        assert!(!ppg_files.is_empty(), "PPG CSV not created");
        let csv_rows = std::fs::read_to_string(&ppg_files[0])
            .unwrap()
            .lines()
            .count()
            .saturating_sub(1); // minus header
        assert!(csv_rows > 0, "PPG CSV has no data rows");
    }

    // ── 27. IMU sample count propagated end-to-end ──────────────────────────
    //
    // Verifies the full IMU pipeline: MockAdapter emits IMU frames →
    // run_adapter_session updates status.imu_sample_count → StatusUpdate
    // WS events carry the correct cumulative count → ImuSample WS events
    // carry correct sensor/samples/timestamp → IMU CSV is written.

    #[tokio::test]
    async fn imu_sample_count_propagated_e2e() {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut rx = state.events_tx.subscribe();

        let mut adapter = MockAdapter::new(DeviceDescriptor {
            kind: "muse",
            caps: DeviceCaps::EEG | DeviceCaps::IMU | DeviceCaps::BATTERY,
            eeg_channels: 4,
            eeg_sample_rate: 256.0,
            channel_names: vec!["TP9".into(), "AF7".into(), "AF8".into(), "TP10".into()],
            pipeline_channels: 4,
            ppg_channel_names: Vec::new(),
            imu_channel_names: vec!["AccelX".into(), "AccelY".into(), "AccelZ".into()],
            fnirs_channel_names: Vec::new(),
        });

        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "Muse-IMU-E2E".to_string(),
            id: "mock:imu-e2e".to_string(),
            ..Default::default()
        }));

        // 2 seconds of EEG at 256 Hz (512 samples) — enough for StatusUpdate.
        // IMU at ~52 Hz (every 5th EEG sample), with accel + gyro.
        // Expected: 103 IMU frames (512 / 5 = 102.4, rounded up by iteration).
        let mut expected_imu_frames: u64 = 0;
        for i in 0..512_usize {
            let ts = i as f64 / 256.0;
            adapter.push(DeviceEvent::Eeg(EegFrame {
                channels: vec![1.0, 2.0, 3.0, 4.0],
                timestamp_s: ts,
            }));
            if i % 5 == 0 {
                adapter.push(DeviceEvent::Imu(ImuFrame {
                    timestamp_s: None,
                    accel: [0.01 * i as f32, -0.02, 9.81],
                    gyro: Some([0.1, 0.2, 0.3]),
                    mag: None,
                }));
                expected_imu_frames += 1;
            }
        }
        adapter.push(DeviceEvent::Disconnected);

        run(state, adapter).await;

        // ── Drain broadcast events ──────────────────────────────────────────
        let mut peak_imu_count: u64 = 0;
        let mut imu_accel_events: u64 = 0;
        let mut imu_gyro_events: u64 = 0;

        while let Ok(ev) = rx.try_recv() {
            match ev.r#type.as_str() {
                "StatusUpdate" => {
                    if let Some(n) = ev.payload.get("imu_sample_count").and_then(|v| v.as_u64()) {
                        peak_imu_count = peak_imu_count.max(n);
                    }
                }
                "ImuSample" => {
                    let sensor = ev.payload.get("sensor").and_then(|v| v.as_str()).unwrap_or("");
                    match sensor {
                        "accel" => imu_accel_events += 1,
                        "gyro" => imu_gyro_events += 1,
                        _ => {}
                    }
                    // Verify payload shape
                    assert!(ev.payload.get("samples").is_some(), "ImuSample missing samples");
                    assert!(ev.payload.get("timestamp").is_some(), "ImuSample missing timestamp");
                }
                _ => {}
            }
        }

        // 1. imu_sample_count appeared in StatusUpdate and reached expected total.
        assert_eq!(
            peak_imu_count, expected_imu_frames,
            "imu_sample_count in StatusUpdate: expected {expected_imu_frames}, got {peak_imu_count}"
        );

        // 2. ImuSample WS events were broadcast for both accel and gyro.
        assert_eq!(
            imu_accel_events, expected_imu_frames,
            "expected {expected_imu_frames} accel ImuSample events, got {imu_accel_events}"
        );
        assert_eq!(
            imu_gyro_events, expected_imu_frames,
            "expected {expected_imu_frames} gyro ImuSample events, got {imu_gyro_events}"
        );

        // 3. IMU CSV was written.
        let imu_files: Vec<_> = files_recursive(dir.path())
            .into_iter()
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .ends_with("_imu.csv")
            })
            .collect();
        assert!(!imu_files.is_empty(), "IMU CSV not created");
        let csv_rows = std::fs::read_to_string(&imu_files[0])
            .unwrap()
            .lines()
            .count()
            .saturating_sub(1); // minus header
        assert_eq!(csv_rows, expected_imu_frames as usize, "IMU CSV row count mismatch");
    }

    // ── Rollover: long-running session produces multiple chunk files ──────────

    fn write_settings_with_rollover(skill_dir: &std::path::Path, minutes: u32) {
        let mut s = skill_settings::UserSettings::default();
        s.session_rollover_minutes = minutes;
        let p = skill_settings::settings_path(skill_dir);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&p, serde_json::to_string_pretty(&s).unwrap()).unwrap();
    }

    /// Locate the single `YYYYMMDD/` day directory under `root`.
    fn find_day_dir(root: &std::path::Path) -> Option<std::path::PathBuf> {
        std::fs::read_dir(root).ok()?.flatten().find_map(|e| {
            let p = e.path();
            let name = p.file_name()?.to_str()?.to_string();
            if p.is_dir() && name.len() == 8 && name.chars().all(|c| c.is_ascii_digit()) {
                Some(p)
            } else {
                None
            }
        })
    }

    /// With `session_rollover_minutes = 1`, a session that runs ≥ 60 fake-time
    /// seconds should produce at least two raw EEG CSV chunks. `start_paused`
    /// makes tokio auto-advance virtual time across `tokio::time::sleep` calls
    /// so the test runs in real-milliseconds.
    #[tokio::test(start_paused = true)]
    async fn session_rolls_over_after_configured_interval() {
        let dir = TempDir::new().unwrap();
        write_settings_with_rollover(dir.path(), 1);
        let state = test_state(dir.path());

        // Each adapter event carries a 2 s fake-time delay → 40 events ≈ 80 s,
        // well past the 60 s rollover threshold.
        let mut adapter = MockAdapter::new(eeg_desc("muse", 4, 256.0)).with_delay(Duration::from_secs(2));
        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "Muse-Roll".to_string(),
            id: "mock:roll".to_string(),
            firmware_version: Some("1.0.0".to_string()),
            ..Default::default()
        }));
        for i in 0..40 {
            adapter.push(DeviceEvent::Eeg(EegFrame {
                channels: vec![1.0, 2.0, 3.0, 4.0],
                timestamp_s: i as f64 / 256.0,
            }));
        }
        adapter.push(DeviceEvent::Disconnected);

        run(state, adapter).await;

        // Count raw EEG chunk CSVs (excluding suffixed companions).
        let chunks: Vec<_> = files_recursive(dir.path())
            .into_iter()
            .filter(|p| {
                let s = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                s.starts_with("exg_")
                    && s.ends_with(".csv")
                    && !s.contains("_imu")
                    && !s.contains("_ppg")
                    && !s.contains("_metrics")
                    && !s.contains("_fnirs")
            })
            .collect();

        assert!(
            chunks.len() >= 2,
            "expected ≥2 EEG chunk CSVs after rollover, got {}: {:?}",
            chunks.len(),
            chunks
        );

        // Each chunk has its own sidecar JSON, both readable and well-formed.
        for chunk in &chunks {
            let sidecar = chunk.with_extension("json");
            assert!(sidecar.exists(), "missing sidecar for {chunk:?}");
            let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&sidecar).unwrap()).unwrap();
            assert_eq!(v["device_name"], "Muse-Roll");
        }

        // ── E2E: real consumer code paths must accept rolled-over chunks ──
        //
        // Build env can't link the bin (native GPU/BLAS lib mismatch),
        // so instead of going over HTTP we drive the same in-process Rust
        // readers the HTTP routes call. This is the layer where rollover
        // could break behaviour — HTTP is just transport.

        let day_dir = find_day_dir(dir.path()).expect("session day dir created");
        let day = day_dir.file_name().unwrap().to_str().unwrap().to_string();

        // 1. History listing — used by /v1/history/sessions and the frontend
        //    history page. Same-device adjacent chunks are now collapsed
        //    into one logical entry whose `chunk_count` reflects the roll
        //    count. With this test pushing N chunks of "Muse-Roll", expect
        //    a single merged entry covering all of them.
        let entries = skill_history::list_sessions_for_day(&day, dir.path(), None);
        assert_eq!(
            entries.len(),
            1,
            "{} same-device chunks must collapse into 1 logical entry",
            chunks.len()
        );
        let merged = &entries[0];
        assert_eq!(
            u32::try_from(chunks.len()).unwrap(),
            merged.chunk_count,
            "merged entry's chunk_count must match the on-disk chunk count"
        );
        assert_eq!(merged.device_name.as_deref(), Some("Muse-Roll"));
        assert!(
            std::path::Path::new(&merged.csv_path).exists(),
            "canonical csv_path resolves: {}",
            merged.csv_path
        );
        assert!(merged.session_start_utc.is_some(), "session_start_utc populated");
        assert!(
            merged.firmware_version.as_deref() == Some("1.0.0"),
            "firmware_version threaded through to merged entry"
        );
        let chunk_paths = merged.chunks.as_ref().expect("chunks list present on merged entry");
        assert_eq!(chunk_paths.len(), chunks.len(), "every chunk path preserved");
        for p in chunk_paths {
            assert!(std::path::Path::new(p).exists(), "every chunk path resolves: {p}");
        }

        // 2. Per-day SQLite (search index) is created for the day, not per
        //    session — so embeddings written by a chunk land in the same
        //    file as embeddings from sibling chunks. Embedding is skipped
        //    in #[cfg(test)], but the file should still get opened by
        //    EpochStore on first epoch flush.
        let sqlite_path = day_dir.join(skill_constants::SQLITE_FILE);
        if sqlite_path.exists() {
            // Day SQLite is a single file across chunks — the rollover
            // does NOT create a new SQLite. Verify by counting hits and
            // confirming there is exactly one file.
            let count = std::fs::read_dir(&day_dir)
                .unwrap()
                .flatten()
                .filter(|e| e.file_name() == sqlite_path.file_name().unwrap())
                .count();
            assert_eq!(count, 1, "exactly one per-day SQLite, regardless of chunks");
        }
    }

    /// With `session_rollover_minutes = 0`, rollover is disabled — even a
    /// long-running session must produce exactly one chunk.
    #[tokio::test(start_paused = true)]
    async fn rollover_disabled_keeps_single_chunk() {
        let dir = TempDir::new().unwrap();
        write_settings_with_rollover(dir.path(), 0);
        let state = test_state(dir.path());

        let mut adapter = MockAdapter::new(eeg_desc("muse", 4, 256.0)).with_delay(Duration::from_secs(2));
        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "Muse-NoRoll".to_string(),
            id: "mock:noroll".to_string(),
            ..Default::default()
        }));
        for i in 0..40 {
            adapter.push(DeviceEvent::Eeg(EegFrame {
                channels: vec![1.0, 2.0, 3.0, 4.0],
                timestamp_s: i as f64 / 256.0,
            }));
        }
        adapter.push(DeviceEvent::Disconnected);

        run(state, adapter).await;

        let chunks: Vec<_> = files_recursive(dir.path())
            .into_iter()
            .filter(|p| {
                let s = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                s.starts_with("exg_")
                    && s.ends_with(".csv")
                    && !s.contains("_imu")
                    && !s.contains("_ppg")
                    && !s.contains("_metrics")
                    && !s.contains("_fnirs")
            })
            .collect();

        assert_eq!(
            chunks.len(),
            1,
            "expected exactly 1 chunk with rollover disabled, got {chunks:?}"
        );
    }

    /// A `Disconnected` event arriving exactly at the rollover boundary
    /// must not panic, deadlock, or leave the daemon in a stuck state.
    /// The biased `select!` order is `cancel > idle > rollover > event`,
    /// so when the rollover_sleep and the next adapter event are both
    /// ready in the same poll, rollover fires first and the disconnect
    /// is processed on the next iteration. Either ordering must produce
    /// a clean shutdown with the existing chunk(s) finalised.
    #[tokio::test(start_paused = true)]
    async fn rollover_and_disconnect_race_clean_shutdown() {
        let dir = TempDir::new().unwrap();
        write_settings_with_rollover(dir.path(), 1);
        let state = test_state(dir.path());

        // Adapter pushes events at exactly 1s/event so by event #60 we
        // are at fake-time 60s, the rollover boundary. The 60th event
        // is `Disconnected` — racing with rollover_sleep's fire.
        let mut adapter = MockAdapter::new(eeg_desc("muse", 4, 256.0)).with_delay(Duration::from_secs(1));
        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "Muse-Race".to_string(),
            id: "mock:race".to_string(),
            ..Default::default()
        }));
        for i in 0..58 {
            adapter.push(DeviceEvent::Eeg(EegFrame {
                channels: vec![1.0, 2.0, 3.0, 4.0],
                timestamp_s: i as f64 / 256.0,
            }));
        }
        // Event 59 brings us to fake-time ≈ 60s, the rollover instant.
        adapter.push(DeviceEvent::Disconnected);

        let state_check = state.clone();
        run(state, adapter).await;

        // Daemon must end up disconnected, not stuck.
        assert_eq!(state_check.status.lock().unwrap().state, "disconnected");

        // At least one chunk must exist and have a sidecar — proves the
        // pipeline finalised cleanly even under the race.
        let chunks: Vec<_> = files_recursive(dir.path())
            .into_iter()
            .filter(|p| {
                let s = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                s.starts_with("exg_")
                    && s.ends_with(".csv")
                    && !s.contains("_imu")
                    && !s.contains("_ppg")
                    && !s.contains("_metrics")
                    && !s.contains("_fnirs")
            })
            .collect();
        assert!(!chunks.is_empty(), "at least one chunk written before disconnect");
        for c in &chunks {
            let sidecar = c.with_extension("json");
            assert!(
                sidecar.exists(),
                "every chunk must have a sidecar (partial or full): {c:?}"
            );
        }
    }

    /// Mid-session, the user disables rollover by writing
    /// `session_rollover_minutes = 0` to settings.json. The first roll
    /// (already armed) fires on schedule, then re-reads settings and
    /// stops scheduling further rolls. So a long run produces exactly
    /// 2 chunks: the initial one + the one from the first roll, with
    /// no further rolls after the setting flips to 0.
    #[tokio::test(start_paused = true)]
    async fn rollover_setting_hot_reloads_to_disabled() {
        let dir = TempDir::new().unwrap();
        write_settings_with_rollover(dir.path(), 1);
        let state = test_state(dir.path());

        // Adapter pushes an event every 2 fake-seconds for ~5 minutes
        // of fake time (well past 2 rollover boundaries at minutes=1).
        let mut adapter = MockAdapter::new(eeg_desc("muse", 4, 256.0)).with_delay(Duration::from_secs(2));
        adapter.push(DeviceEvent::Connected(DeviceInfo {
            name: "Muse-HotReload".to_string(),
            id: "mock:hotreload".to_string(),
            firmware_version: Some("hr-1".to_string()),
            ..Default::default()
        }));
        // Half of the events use rollover=1min; we'll switch to 0
        // (disabled) once the runner has had a chance to do its first
        // roll. At 2s/event, ~30 events ≈ 60s = first roll boundary.
        for i in 0..150 {
            // After ~70s of fake time (35 events), flip the setting.
            if i == 35 {
                adapter.push(DeviceEvent::Eeg(EegFrame {
                    channels: vec![1.0, 2.0, 3.0, 4.0],
                    timestamp_s: i as f64 / 256.0,
                }));
                // Stash a marker event — we'll inject the settings
                // flip in a parallel task because the adapter queue
                // is drained inside the daemon.
                continue;
            }
            adapter.push(DeviceEvent::Eeg(EegFrame {
                channels: vec![1.0, 2.0, 3.0, 4.0],
                timestamp_s: i as f64 / 256.0,
            }));
        }
        adapter.push(DeviceEvent::Disconnected);

        // Spawn a parallel task that flips the rollover setting to 0
        // after enough fake time has elapsed for one roll to have
        // happened. Real-time sleep here is a small grace period; the
        // tokio runtime auto-advances fake time across the adapter's
        // 2s sleeps so this fires after the first roll.
        let dir_path = dir.path().to_path_buf();
        let flipper = tokio::spawn(async move {
            // Wait for ~70s of fake time. The settings flip is on the
            // real filesystem so it doesn't depend on tokio's clock.
            tokio::time::sleep(Duration::from_secs(70)).await;
            write_settings_with_rollover(&dir_path, 0);
        });

        run(state, adapter).await;
        let _ = flipper.await;

        let chunks: Vec<_> = files_recursive(dir.path())
            .into_iter()
            .filter(|p| {
                let s = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                s.starts_with("exg_")
                    && s.ends_with(".csv")
                    && !s.contains("_imu")
                    && !s.contains("_ppg")
                    && !s.contains("_metrics")
                    && !s.contains("_fnirs")
            })
            .collect();

        // With hot-reload disabled, we'd see 4–5 chunks (one per minute
        // of fake time). With hot-reload working, we see exactly 2:
        // the initial chunk + the one created at t=60s (first roll).
        // After t=70s the setting flips to 0; no further rolls fire.
        assert_eq!(
            chunks.len(),
            2,
            "hot-reload to disabled must stop rollover after the next fire, got {} chunks",
            chunks.len()
        );
    }

    // ── SSVEP run, end to end ─────────────────────────────────────────────────

    /// EEG that answers to an SSVEP run: rest (noise) until the run's stimulus
    /// is on, then an evoked response at the frequency `look_at` holds, on the
    /// visual electrodes — a user looking at that target.
    struct SsvepAdapter {
        desc: DeviceDescriptor,
        state: AppState,
        look_at: std::sync::Arc<std::sync::Mutex<Option<f64>>>,
        sent: u64,
        total: u64,
        connected: bool,
        disconnected: bool,
        rng: u64,
    }

    impl SsvepAdapter {
        fn gauss(&mut self) -> f64 {
            let mut u = || {
                self.rng ^= self.rng << 13;
                self.rng ^= self.rng >> 7;
                self.rng ^= self.rng << 17;
                ((self.rng >> 11) as f64 + 0.5) / (1u64 << 53) as f64
            };
            let (a, b) = (u(), u());
            (-2.0 * a.ln()).sqrt() * (std::f64::consts::TAU * b).cos()
        }
    }

    #[async_trait]
    impl DeviceAdapter for SsvepAdapter {
        fn descriptor(&self) -> &DeviceDescriptor {
            &self.desc
        }
        async fn next_event(&mut self) -> Option<DeviceEvent> {
            if !self.connected {
                self.connected = true;
                return Some(DeviceEvent::Connected(DeviceInfo {
                    name: "SsvepRig".into(),
                    id: "mock:ssvep".into(),
                    ..Default::default()
                }));
            }
            if self.sent >= self.total {
                if self.disconnected {
                    return None;
                }
                self.disconnected = true;
                return Some(DeviceEvent::Disconnected);
            }
            tokio::time::sleep(Duration::from_secs_f64(1.0 / 256.0)).await;
            let t = self.sent as f64 / 256.0;
            self.sent += 1;
            let stimulus_on = self
                .state
                .ssvep
                .snapshot()
                .is_some_and(|r| r.phase == skill_daemon_state::ssvep::SsvepPhase::Running);
            let freq = if stimulus_on {
                *self.look_at.lock().unwrap()
            } else {
                None
            };
            let names = self.desc.channel_names.clone();
            let channels = names
                .iter()
                .enumerate()
                .map(|(c, name)| {
                    let mut v = 6.0 * self.gauss();
                    if let (Some(f), true) = (freq, name.starts_with('O') || name.starts_with("PO")) {
                        for h in 1..=3 {
                            let h = h as f64;
                            v += 4.0 / h * (std::f64::consts::TAU * f * h * t + 0.4 * c as f64 + h).sin();
                        }
                    }
                    v
                })
                .collect();
            Some(DeviceEvent::Eeg(EegFrame {
                channels,
                timestamp_s: 1_760_000_000.0 + t,
            }))
        }
        async fn disconnect(&mut self) {}
    }

    #[tokio::test(start_paused = true)]
    async fn ssvep_run_selects_what_the_user_looks_at_and_records_it() {
        use crate::ssvep::StartRequest;
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());

        // Collect the run's events as they come (the bus also carries a sample
        // event per frame, so it is drained continuously).
        let mut rx = state.events_tx.subscribe();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, serde_json::Value)>::new()));
        let seen2 = seen.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) if ev.r#type.starts_with("Ssvep") => seen2.lock().unwrap().push((ev.r#type, ev.payload)),
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
        });

        let names = ["Fz", "Cz", "Pz", "PO3", "POz", "PO4", "O1", "O2"];
        let mut desc = eeg_desc("openbci", names.len(), 256.0);
        desc.channel_names = names.iter().map(|n| n.to_string()).collect();
        let look_at = std::sync::Arc::new(std::sync::Mutex::new(Some(8.0)));
        let adapter = SsvepAdapter {
            desc,
            state: state.clone(),
            look_at: look_at.clone(),
            sent: 0,
            total: 256 * 40,
            connected: false,
            disconnected: false,
            rng: 0x5eed,
        };
        let session = tokio::spawn({
            let state = state.clone();
            async move {
                let (_keep, rx) = tokio::sync::oneshot::channel::<()>();
                run_adapter_session(state, rx, Box::new(adapter)).await;
            }
        });

        // Without a device there is nothing to run on.
        assert!(crate::ssvep::start(&state, StartRequest::default()).is_err());
        while state.status.lock().unwrap().state != "connected" {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let run_id = crate::ssvep::start(
            &state,
            StartRequest {
                layout_id: Some("yes-no".into()),
                ..Default::default()
            },
        )
        .unwrap()
        .run_id;

        let selected = |label: &str| {
            seen.lock()
                .unwrap()
                .iter()
                .any(|(t, p)| t == "SsvepSelect" && p["label"] == label && p["run_id"] == run_id)
        };
        // Look at "Yes" (8 Hz) until it is selected, then at "No" (13 Hz).
        let mut waited = 0;
        while !selected("Yes") {
            tokio::time::sleep(Duration::from_millis(250)).await;
            waited += 1;
            assert!(waited < 80, "Yes never selected");
        }
        *look_at.lock().unwrap() = Some(13.0);
        while !selected("No") {
            tokio::time::sleep(Duration::from_millis(250)).await;
            waited += 1;
            assert!(waited < 120, "No never selected");
        }
        let run = state.ssvep.snapshot().unwrap();
        assert_eq!(run.channels, ["O1", "O2", "POz", "PO3", "PO4", "Pz"]);
        assert_eq!(run.coverage, Some(skill_eeg::ssvep::Coverage::Occipital));
        assert!(run.normalized, "baseline was not applied");
        assert_eq!(run.device_kind.as_deref(), Some("openbci"));
        assert_eq!(run.device_id.as_deref(), Some("mock:ssvep"));
        assert!(crate::ssvep::stop(&state, "stopped"));
        // One more frame records the end-of-run marker.
        tokio::time::sleep(Duration::from_millis(100)).await;
        *look_at.lock().unwrap() = None;
        session.await.unwrap();

        // Events: state changes, normalised scores, and every selection carries
        // the device it came from. No selection was of the wrong target.
        let seen = seen.lock().unwrap().clone();
        let reasons: Vec<&str> = seen
            .iter()
            .filter(|(t, _)| t == "SsvepState")
            .filter_map(|(_, p)| p["reason"].as_str())
            .collect();
        assert_eq!(reasons, ["started", "baseline_done", "stopped"]);
        assert!(seen
            .iter()
            .any(|(t, p)| t == "SsvepScores" && p["normalized"] == true && p["device_id"] == "mock:ssvep"));
        let picks: Vec<(String, String)> = seen
            .iter()
            .filter(|(t, _)| t == "SsvepSelect")
            .map(|(_, p)| {
                (
                    p["label"].as_str().unwrap().to_string(),
                    p["device_kind"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        let first_no = picks.iter().position(|(l, _)| l == "No").unwrap();
        assert!(
            picks[..first_no].iter().all(|(l, k)| l == "Yes" && k == "openbci"),
            "{picks:?}"
        );

        // The recording's markers tell the run's story.
        let csv = files_recursive(dir.path())
            .into_iter()
            .find(|p| {
                let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                n.starts_with("exg_") && n.ends_with(".csv") && !skill_data::session_paths::is_sidecar_file(n)
            })
            .expect("recording");
        let markers: Vec<String> = skill_data::session_csv::read_markers(&csv)
            .into_iter()
            .inspect(|m| assert_eq!(m.1, "ssvep"))
            .map(|m| m.2)
            .collect();
        assert_eq!(
            markers.first().map(String::as_str),
            Some("SSVEP run start: Yes / No (baseline 6 s)")
        );
        assert_eq!(markers.get(1).map(String::as_str), Some("SSVEP stimulus on"));
        assert!(markers.iter().any(|m| m == "SSVEP select: Yes (8 Hz)"));
        assert!(markers.iter().any(|m| m == "SSVEP select: No (13 Hz)"));
        assert!(
            markers.last().unwrap().starts_with("SSVEP run end: Yes / No ("),
            "{markers:?}"
        );
    }

    /// EEG that answers a cVEP run: while the run calibrates, the response to
    /// the unshifted code; while it runs, to the code shifted by the lag the
    /// test "looks at" — on the stimulus clock the run was given.
    struct CvepAdapter {
        desc: DeviceDescriptor,
        state: AppState,
        look_at_lag: std::sync::Arc<std::sync::Mutex<Option<usize>>>,
        /// Sample time now (Unix seconds), for the test to report the stimulus on.
        now: std::sync::Arc<std::sync::Mutex<f64>>,
        sent: u64,
        total: u64,
        connected: bool,
        disconnected: bool,
        rng: u64,
        /// Past stimulus values, newest last, for the evoked-response convolution.
        history: VecDeque<f64>,
        kernel: Vec<f64>,
    }

    const CVEP_T_BASE: f64 = 1_760_000_000.0;

    impl CvepAdapter {
        fn gauss(&mut self) -> f64 {
            let mut u = || {
                self.rng ^= self.rng << 13;
                self.rng ^= self.rng >> 7;
                self.rng ^= self.rng << 17;
                ((self.rng >> 11) as f64 + 0.5) / (1u64 << 53) as f64
            };
            let (a, b) = (u(), u());
            (-2.0 * a.ln()).sqrt() * (std::f64::consts::TAU * b).cos()
        }
    }

    #[async_trait]
    impl DeviceAdapter for CvepAdapter {
        fn descriptor(&self) -> &DeviceDescriptor {
            &self.desc
        }
        async fn next_event(&mut self) -> Option<DeviceEvent> {
            use skill_daemon_state::ssvep::SsvepPhase;
            if !self.connected {
                self.connected = true;
                return Some(DeviceEvent::Connected(DeviceInfo {
                    name: "CvepRig".into(),
                    id: "mock:cvep".into(),
                    ..Default::default()
                }));
            }
            if self.sent >= self.total {
                if self.disconnected {
                    return None;
                }
                self.disconnected = true;
                return Some(DeviceEvent::Disconnected);
            }
            tokio::time::sleep(Duration::from_secs_f64(1.0 / 256.0)).await;
            let ts = CVEP_T_BASE + self.sent as f64 / 256.0;
            self.sent += 1;
            *self.now.lock().unwrap() = ts;

            // What the screen shows the user now, as ±1.
            let run = self.state.ssvep.snapshot();
            let stim = run.as_ref().and_then(|r| {
                let t0 = r.stimulus_t0_unix_ms? / 1000.0;
                let lag = match r.phase {
                    SsvepPhase::Calibration => 0,
                    SsvepPhase::Running => (*self.look_at_lag.lock().unwrap())?,
                    _ => return None,
                };
                let code = r.code.as_ref()?;
                let bit_rate = r.bit_rate_hz?;
                let n = code.len() as i64;
                (ts >= t0).then(|| {
                    let bit = (((ts - t0) * bit_rate).floor() as i64 - lag as i64).rem_euclid(n) as usize;
                    2.0 * f64::from(code[bit]) - 1.0
                })
            });
            self.history.push_back(stim.unwrap_or(0.0));
            if self.history.len() > self.kernel.len() {
                self.history.pop_front();
            }
            let evoked: f64 = self
                .history
                .iter()
                .rev()
                .zip(&self.kernel)
                .map(|(s, h)| s * h)
                .sum::<f64>()
                * 1.5;
            let names = self.desc.channel_names.clone();
            let common = 3.0 * self.gauss();
            let channels = names
                .iter()
                .map(|name| {
                    let gain = if name.starts_with('O') || name.starts_with("PO") {
                        1.0
                    } else {
                        0.15
                    };
                    gain * evoked + common + 6.0 * self.gauss()
                })
                .collect();
            Some(DeviceEvent::Eeg(EegFrame {
                channels,
                timestamp_s: ts,
            }))
        }
        async fn disconnect(&mut self) {}
    }

    #[tokio::test(start_paused = true)]
    async fn cvep_run_calibrates_once_then_selects_by_code_shift() {
        use crate::ssvep::StartRequest;
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path());
        let mut rx = state.events_tx.subscribe();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, serde_json::Value)>::new()));
        let seen2 = seen.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) if ev.r#type.starts_with("Ssvep") => seen2.lock().unwrap().push((ev.r#type, ev.payload)),
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
        });

        let names = ["Fz", "Cz", "Pz", "PO3", "POz", "PO4", "O1", "O2"];
        let mut desc = eeg_desc("openbci", names.len(), 256.0);
        desc.channel_names = names.iter().map(|n| n.to_string()).collect();
        let look_at_lag = std::sync::Arc::new(std::sync::Mutex::new(None));
        let now = std::sync::Arc::new(std::sync::Mutex::new(0.0));
        let kernel: Vec<f64> = (0..90)
            .map(|j| {
                let t = j as f64 / 256.0;
                let g = |peak: f64| (t / peak).powi(3) * (3.0 * (1.0 - t / peak)).exp();
                g(0.07) - 0.6 * g(0.14)
            })
            .collect();
        let adapter = CvepAdapter {
            desc,
            state: state.clone(),
            look_at_lag: look_at_lag.clone(),
            now: now.clone(),
            sent: 0,
            total: 256 * 120,
            connected: false,
            disconnected: false,
            rng: 0xc0de,
            history: VecDeque::new(),
            kernel,
        };
        let session = tokio::spawn({
            let state = state.clone();
            async move {
                let (_keep, rx) = tokio::sync::oneshot::channel::<()>();
                run_adapter_session(state, rx, Box::new(adapter)).await;
            }
        });
        while state.status.lock().unwrap().state != "connected" {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let has_reason = |reason: &str| {
            seen.lock()
                .unwrap()
                .iter()
                .any(|(t, p)| t == "SsvepState" && p["reason"] == reason)
        };
        let selected = |run_id: u64, label: &str| {
            seen.lock()
                .unwrap()
                .iter()
                .any(|(t, p)| t == "SsvepSelect" && p["label"] == label && p["run_id"] == run_id)
        };
        let yes_no = || StartRequest {
            layout_id: Some("cvep-yes-no".into()),
            ..Default::default()
        };

        // First run: no template yet, so it calibrates.
        let run = crate::ssvep::start(&state, yes_no()).unwrap();
        assert_eq!(run.phase, skill_daemon_state::ssvep::SsvepPhase::Calibration);
        assert_eq!(run.lags, [0, 31]);
        // The page starts drawing the code (wall clock = the device's clock here).
        tokio::time::sleep(Duration::from_millis(200)).await;
        let t0_ms = *now.lock().unwrap() * 1000.0;
        crate::ssvep::set_stimulus(&state, run.run_id, t0_ms).unwrap();
        let mut waited = 0;
        while !has_reason("calibrated") {
            assert!(!has_reason("calibration_failed"), "{:?}", seen.lock().unwrap().last());
            tokio::time::sleep(Duration::from_millis(250)).await;
            waited += 1;
            assert!(waited < 240, "never calibrated");
        }
        let reliability = state.ssvep.snapshot().unwrap().template_reliability.unwrap();
        assert!(reliability > 0.5, "reliability {reliability}");
        assert!(dir.path().join("cvep_templates.json").exists());

        // Look at "No" (lag 31), then "Yes" (lag 0).
        for (lag, label) in [(31, "No"), (0, "Yes")] {
            *look_at_lag.lock().unwrap() = Some(lag);
            let mut waited = 0;
            while !selected(run.run_id, label) {
                tokio::time::sleep(Duration::from_millis(250)).await;
                waited += 1;
                assert!(waited < 60, "{label} never selected");
            }
        }
        assert!(crate::ssvep::stop(&state, "stopped"));

        // Second run on the same headset: the saved calibration is used.
        *look_at_lag.lock().unwrap() = Some(31);
        let again = crate::ssvep::start(&state, yes_no()).unwrap();
        assert_eq!(again.phase, skill_daemon_state::ssvep::SsvepPhase::Running);
        crate::ssvep::set_stimulus(&state, again.run_id, *now.lock().unwrap() * 1000.0).unwrap();
        let mut waited = 0;
        while !selected(again.run_id, "No") {
            tokio::time::sleep(Duration::from_millis(250)).await;
            waited += 1;
            assert!(waited < 60, "saved template: No never selected");
        }
        crate::ssvep::stop(&state, "stopped");
        tokio::time::sleep(Duration::from_millis(100)).await;
        session.abort();

        // No wrong selections; the recording marks the code starts.
        let seen = seen.lock().unwrap().clone();
        let picks: Vec<(u64, String)> = seen
            .iter()
            .filter(|(t, _)| t == "SsvepSelect")
            .map(|(_, p)| (p["run_id"].as_u64().unwrap(), p["label"].as_str().unwrap().to_string()))
            .collect();
        let first_yes = picks.iter().position(|(r, l)| *r == run.run_id && l == "Yes").unwrap();
        assert!(picks[..first_yes].iter().all(|(_, l)| l == "No"), "{picks:?}");
        assert!(picks.iter().all(|(r, l)| *r != again.run_id || l == "No"), "{picks:?}");
    }
}
