// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//
// Session history, metrics, time-series, sleep staging, and analysis.
// Pure library crate; the daemon's history routes call into it.

use std::path::Path;

use serde::{Deserialize, Serialize};
use skill_data::label_store::LabelRow;
use skill_data::session_csv::{metrics_csv_path, ppg_csv_path};

mod local_days;
pub use local_days::*;

pub mod body;
pub mod cache;
pub mod metrics;

// Re-export types consumed by the daemon's routes.
pub use cache::*;
pub use metrics::*;
pub use skill_data::label_store;

// ── Session file helpers ──────────────────────────────────────────────────────

/// Canonical prefix for new session files.
const SESSION_PREFIX: &str = "exg_";
/// Legacy prefix kept for backward compatibility.
const LEGACY_PREFIX: &str = "muse_";

/// Returns `true` if `fname` is a session JSON sidecar (exg_*.json or muse_*.json).
fn is_session_json(fname: &str) -> bool {
    (fname.starts_with(SESSION_PREFIX) || fname.starts_with(LEGACY_PREFIX)) && fname.ends_with(".json")
}

/// Returns `true` if `fname` is a primary EEG data file (CSV or Parquet), not a
/// sidecar such as `_metrics`, `_ppg`, `_imu`, `_fnirs`, `_vitals` or `_sensors`.
fn is_session_data(fname: &str) -> bool {
    let has_prefix = fname.starts_with(SESSION_PREFIX) || fname.starts_with(LEGACY_PREFIX);
    has_prefix
        && (fname.ends_with(".csv") || fname.ends_with(".parquet"))
        && !skill_data::session_paths::is_sidecar_file(fname)
}

/// Backward-compatible alias.
fn is_session_csv(fname: &str) -> bool {
    is_session_data(fname)
}

/// Extract the Unix timestamp from a session filename like `exg_1700000000.csv`,
/// `exg_1700000000.parquet`, or `muse_1700000000.json`.
fn extract_timestamp(fname: &str) -> Option<u64> {
    fname
        .rsplit_once('_')
        .and_then(|(_, ts_part)| {
            ts_part
                .strip_suffix(".csv")
                .or_else(|| ts_part.strip_suffix(".parquet"))
                .or_else(|| ts_part.strip_suffix(".json"))
        })
        .and_then(|s| s.parse().ok())
}

/// Given a base EEG path (`.csv` or `.parquet`), find the corresponding
/// metrics data file, preferring `.parquet` if it exists, falling back to `.csv`.
pub fn find_metrics_path(eeg_path: &Path) -> Option<std::path::PathBuf> {
    use skill_data::session_paths::metrics_parquet_path;
    let pq = metrics_parquet_path(eeg_path);
    if pq.exists() {
        return Some(pq);
    }
    let csv = metrics_csv_path(eeg_path);
    if csv.exists() {
        return Some(csv);
    }
    None
}

/// Given a base EEG path, find the corresponding PPG data file.
pub fn find_ppg_path(eeg_path: &Path) -> Option<std::path::PathBuf> {
    use skill_data::session_paths::ppg_parquet_path;
    let pq = ppg_parquet_path(eeg_path);
    if pq.exists() {
        return Some(pq);
    }
    let csv = ppg_csv_path(eeg_path);
    if csv.exists() {
        return Some(csv);
    }
    None
}

// ── SessionEntry ──────────────────────────────────────────────────────────────

/// A session entry read from a JSON sidecar file.
#[derive(Serialize, Deserialize, Clone, Debug)]
/// A session entry populated from the JSON sidecar file of an EEG recording.
/// Contains device metadata, timing, sample counts, labels, and file size.
pub struct SessionEntry {
    pub csv_file: String,
    pub csv_path: String,
    pub session_start_utc: Option<u64>,
    pub session_end_utc: Option<u64>,
    pub session_duration_s: Option<u64>,
    pub device_name: Option<String>,
    pub device_id: Option<String>,
    pub serial_number: Option<String>,
    pub mac_address: Option<String>,
    pub firmware_version: Option<String>,
    pub hardware_version: Option<String>,
    pub headset_preset: Option<String>,
    pub battery_pct: Option<f64>,
    pub total_samples: Option<u64>,
    pub sample_rate_hz: Option<u64>,
    pub labels: Vec<LabelRow>,
    /// Of all its files, the EEG and what is beside it.
    pub file_size_bytes: u64,
    /// Being recorded now.
    #[serde(default)]
    pub in_progress: bool,
    /// Average signal-to-noise ratio (dB) for the session.
    /// `None` for legacy sessions recorded before SNR tracking.
    pub avg_snr_db: Option<f64>,
    /// Number of underlying rollover chunks merged into this entry. `1`
    /// for ordinary single-chunk sessions; `>1` when adjacent same-device
    /// chunks have been collapsed into one logical session for the UI.
    #[serde(default = "default_chunk_count")]
    pub chunk_count: u32,
    /// CSV paths of every chunk in this logical session, oldest first.
    /// `None` for non-collapsed entries (the canonical `csv_path` is the
    /// only chunk).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunks: Option<Vec<String>>,
}

fn default_chunk_count() -> u32 {
    1
}

// ── Typed session JSON sidecar (replaces serde_json::Value for speed) ─────────

/// Lightweight typed representation of the session JSON sidecar.
///
/// Using a typed struct avoids the cost of `serde_json::Value` which internally
/// uses `BTreeMap<String, Value>` for JSON objects — expensive to build and
/// drop for every session file.  Only the fields needed by `list_sessions_for_day`
/// are included; unknown fields are silently ignored via `deny_unknown_fields = false`.
///
/// All numeric fields use `relaxed_*` deserializers so that int/float/string
/// representations all parse successfully — a `"sample_rate_hz": 128.0` (float)
/// won't silently kill the entire session.
#[derive(Deserialize, Default)]
struct SessionJsonMeta {
    #[serde(default)]
    csv_file: Option<String>,
    #[serde(default, deserialize_with = "relaxed_opt_u64")]
    session_start_utc: Option<u64>,
    #[serde(default, deserialize_with = "relaxed_opt_u64")]
    session_end_utc: Option<u64>,
    #[serde(default)]
    in_progress: bool,
    #[serde(default, deserialize_with = "relaxed_opt_u64")]
    session_duration_s: Option<u64>,
    #[serde(default)]
    device: SessionDeviceMeta,
    // Flat fallback fields (legacy format without nested `device` object).
    #[serde(default)]
    device_name: Option<String>,
    #[serde(default)]
    device_id: Option<String>,
    #[serde(default)]
    serial_number: Option<String>,
    #[serde(default)]
    mac_address: Option<String>,
    #[serde(default)]
    firmware_version: Option<String>,
    #[serde(default)]
    hardware_version: Option<String>,
    #[serde(default)]
    headset_preset: Option<String>,
    #[serde(default, deserialize_with = "relaxed_opt_f64")]
    battery_pct_end: Option<f64>,
    #[serde(default, deserialize_with = "relaxed_opt_f64")]
    battery_pct: Option<f64>,
    #[serde(default, deserialize_with = "relaxed_opt_f64")]
    avg_snr_db: Option<f64>,
    #[serde(default, deserialize_with = "relaxed_opt_u64")]
    total_samples: Option<u64>,
    #[serde(default, deserialize_with = "relaxed_opt_u64")]
    sample_rate_hz: Option<u64>,
}

#[derive(Deserialize, Default)]
struct SessionDeviceMeta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    serial_number: Option<String>,
    #[serde(default)]
    mac_address: Option<String>,
    #[serde(default)]
    firmware_version: Option<String>,
    #[serde(default)]
    hardware_version: Option<String>,
    #[serde(default)]
    preset: Option<String>,
}

// ── Relaxed numeric deserializers ─────────────────────────────────────────────
//
// Session JSON sidecars are written by various app versions and device drivers.
// Numeric fields may arrive as JSON integers (`128`), floats (`128.0`), or even
// stringified numbers (`"128"`).  These helpers accept all three forms so that
// a type mismatch never silently drops an entire session.

/// Deserialize an `Option<u64>` from int, float, string, or null.
fn relaxed_opt_u64<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<u64>, D::Error> {
    use serde::de::{self, Visitor};

    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = Option<u64>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a number (int, float, or string) or null")
        }
        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Some(v))
        }
        fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
            Ok(if v >= 0 { Some(v as u64) } else { None })
        }
        fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
            Ok(if v >= 0.0 && v <= u64::MAX as f64 {
                Some(v as u64)
            } else {
                None
            })
        }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(v.parse::<u64>()
                .ok()
                .or_else(|| v.parse::<f64>().ok().map(|f| f as u64)))
        }
    }
    de.deserialize_any(V)
}

/// Deserialize an `Option<f64>` from int, float, string, or null.
fn relaxed_opt_f64<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<f64>, D::Error> {
    use serde::de::{self, Visitor};

    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = Option<f64>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a number (int, float, or string) or null")
        }
        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Some(v as f64))
        }
        fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
            Ok(Some(v as f64))
        }
        fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
            Ok(Some(v))
        }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(v.parse::<f64>().ok())
        }
    }
    de.deserialize_any(V)
}

// ── SessionMetrics ────────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
/// Aggregated band-power metrics computed from a session's metrics CSV.
/// Each field is the mean across all epochs in the session.
pub struct SessionMetrics {
    pub n_epochs: usize,
    pub rel_delta: f64,
    pub rel_theta: f64,
    pub rel_alpha: f64,
    pub rel_beta: f64,
    pub rel_gamma: f64,
    pub rel_high_gamma: f64,
    pub relaxation: f64,
    pub engagement: f64,
    pub faa: f64,
    pub tar: f64,
    pub bar: f64,
    pub dtr: f64,
    pub pse: f64,
    pub apf: f64,
    pub bps: f64,
    pub snr: f64,
    pub coherence: f64,
    pub mu_suppression: f64,
    pub mood: f64,
    pub tbr: f64,
    pub sef95: f64,
    pub spectral_centroid: f64,
    pub hjorth_activity: f64,
    pub hjorth_mobility: f64,
    pub hjorth_complexity: f64,
    pub permutation_entropy: f64,
    pub higuchi_fd: f64,
    pub dfa_exponent: f64,
    pub sample_entropy: f64,
    pub pac_theta_gamma: f64,
    pub laterality_index: f64,
    pub echt: f64,
    pub hr: f64,
    pub rmssd: f64,
    pub sdnn: f64,
    pub pnn50: f64,
    pub lf_hf_ratio: f64,
    pub respiratory_rate: f64,
    pub spo2_estimate: f64,
    pub perfusion_index: f64,
    pub stress_index: f64,
    pub blink_count: f64,
    pub blink_rate: f64,
    pub head_pitch: f64,
    pub head_roll: f64,
    pub stillness: f64,
    pub nod_count: f64,
    pub shake_count: f64,
    pub meditation: f64,
    pub cognitive_load: f64,
    pub drowsiness: f64,
}

// ── EpochRow ──────────────────────────────────────────────────────────────────

/// A single epoch's metrics, returned as part of a time-series query.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
/// A single epoch (time window) of band-power metrics from a session.
/// Corresponds to one row in the metrics CSV file.
pub struct EpochRow {
    pub t: f64,
    pub rd: f64,
    pub rt: f64,
    pub ra: f64,
    pub rb: f64,
    pub rg: f64,
    pub relaxation: f64,
    pub engagement: f64,
    pub faa: f64,
    pub tar: f64,
    pub bar: f64,
    pub dtr: f64,
    pub tbr: f64,
    pub pse: f64,
    pub apf: f64,
    pub sef95: f64,
    pub sc: f64,
    pub bps: f64,
    pub snr: f64,
    pub coherence: f64,
    pub mu: f64,
    pub ha: f64,
    pub hm: f64,
    pub hc: f64,
    pub pe: f64,
    pub hfd: f64,
    pub dfa: f64,
    pub se: f64,
    pub pac: f64,
    pub lat: f64,
    pub echt: f64,
    pub mood: f64,
    pub hr: f64,
    pub rmssd: f64,
    pub sdnn: f64,
    pub pnn50: f64,
    pub lf_hf: f64,
    pub resp: f64,
    pub spo2: f64,
    pub perf: f64,
    pub stress: f64,
    pub blinks: f64,
    pub blink_r: f64,
    pub pitch: f64,
    pub roll: f64,
    pub still: f64,
    pub nods: f64,
    pub shakes: f64,
    pub med: f64,
    pub cog: f64,
    pub drow: f64,
    pub gpu: f64,
    pub gpu_render: f64,
    pub gpu_tiler: f64,
}

// ── CsvMetricsResult ──────────────────────────────────────────────────────────

/// Combined summary + time-series data loaded directly from `_metrics.csv`.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
/// Result of loading a session's metrics CSV: per-epoch time-series + summary.
pub struct CsvMetricsResult {
    pub n_rows: usize,
    pub summary: SessionMetrics,
    pub timeseries: Vec<EpochRow>,
}

// ── Sleep types ───────────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
/// A single sleep staging epoch (30-second window).
pub struct SleepEpoch {
    pub utc: u64,
    pub stage: u8,
    pub rel_delta: f64,
    pub rel_theta: f64,
    pub rel_alpha: f64,
    pub rel_beta: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
/// Summary statistics for a sleep session (total time in each stage).
pub struct SleepSummary {
    pub total_epochs: usize,
    pub wake_epochs: usize,
    pub n1_epochs: usize,
    pub n2_epochs: usize,
    pub n3_epochs: usize,
    pub rem_epochs: usize,
    pub epoch_secs: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
/// Complete sleep staging result: per-epoch classification + summary.
pub struct SleepStages {
    pub epochs: Vec<SleepEpoch>,
    pub summary: SleepSummary,
}

// ── History stats ─────────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, Clone, Debug)]
/// High-level recording statistics: total sessions, hours, and weekly breakdown.
pub struct HistoryStats {
    pub total_sessions: usize,
    pub total_secs: u64,
    pub this_week_secs: u64,
    pub last_week_secs: u64,
}

// ── EmbeddingSession ──────────────────────────────────────────────────────────

/// One contiguous recording range discovered from embedding timestamps.
#[derive(Serialize, Deserialize, Clone, Debug)]
/// A contiguous recording session discovered from embedding timestamps.
/// Used when the JSON sidecar is missing (legacy or corrupted data).
pub struct EmbeddingSession {
    pub start_utc: u64,
    pub end_utc: u64,
    pub n_epochs: u64,
    pub day: String,
}

// ═══════════════════════════════════════════════════════════════════════════════
// Session listing
// ═══════════════════════════════════════════════════════════════════════════════

/// Return recording day directories as `YYYYMMDD` strings, newest first.
pub fn list_session_days(skill_dir: &Path) -> Vec<String> {
    let mut days: Vec<String> = std::fs::read_dir(skill_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let s = name.to_string_lossy();
            if !(s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit()) && e.path().is_dir()) {
                return None;
            }
            let has_sessions = std::fs::read_dir(e.path()).into_iter().flatten().flatten().any(|f| {
                let fname = f.file_name();
                let fname = fname.to_string_lossy();
                if is_session_json(&fname) {
                    return true;
                }
                if is_session_csv(&fname) {
                    return !f.path().with_extension("json").exists();
                }
                false
            });
            if has_sessions {
                Some(s.to_string())
            } else {
                None
            }
        })
        .collect();
    days.sort_by(|a, b| b.cmp(a));
    days
}

/// Load all sessions belonging to a single recording day (`YYYYMMDD`).
pub fn list_sessions_for_day(
    day: &str,
    skill_dir: &Path,
    label_store: Option<&label_store::LabelStore>,
) -> Vec<SessionEntry> {
    let day_dir = skill_dir.join(day);
    if !day_dir.is_dir() {
        return vec![];
    }

    let files: Vec<_> = std::fs::read_dir(&day_dir).into_iter().flatten().flatten().collect();
    let mut raw: Vec<(SessionEntry, Option<u64>, Option<u64>)> = Vec::new();

    // First pass: JSON sidecars
    for jf in &files {
        let jp = jf.path();
        let fname = jp.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !is_session_json(fname) {
            continue;
        }

        let Ok(json_bytes) = std::fs::read(&jp) else {
            continue;
        };
        let Ok(meta) = serde_json::from_slice::<SessionJsonMeta>(&json_bytes) else {
            continue;
        };

        let csv_file = meta.csv_file.unwrap_or_default();
        let csv_full = day_dir.join(&csv_file);
        // Prefer Parquet over CSV when both exist.
        let pq_full = csv_full.with_extension("parquet");
        let (data_path, csv_size) = if pq_full.exists() {
            (
                pq_full.clone(),
                std::fs::metadata(&pq_full).map(|m| m.len()).unwrap_or(0),
            )
        } else {
            (
                csv_full.clone(),
                std::fs::metadata(&csv_full).map(|m| m.len()).unwrap_or(0),
            )
        };
        let start = meta.session_start_utc;
        let end = meta.session_end_utc;
        let dev = &meta.device;
        let str_field = |dev_field: &Option<String>, fallback: &Option<String>| -> Option<String> {
            dev_field.clone().or_else(|| fallback.clone())
        };
        raw.push((
            SessionEntry {
                csv_file,
                csv_path: data_path.to_string_lossy().into_owned(),
                session_start_utc: start,
                session_end_utc: end,
                session_duration_s: meta
                    .session_duration_s
                    .or_else(|| start.zip(end).map(|(s, e)| e.saturating_sub(s))),
                device_name: str_field(&dev.name, &meta.device_name),
                device_id: str_field(&dev.id, &meta.device_id),
                serial_number: str_field(&dev.serial_number, &meta.serial_number),
                mac_address: str_field(&dev.mac_address, &meta.mac_address),
                firmware_version: str_field(&dev.firmware_version, &meta.firmware_version),
                hardware_version: str_field(&dev.hardware_version, &meta.hardware_version),
                headset_preset: str_field(&dev.preset, &meta.headset_preset),
                battery_pct: meta.battery_pct_end.or(meta.battery_pct),
                total_samples: meta.total_samples,
                sample_rate_hz: meta.sample_rate_hz,
                labels: vec![],
                file_size_bytes: files_size(&data_path, csv_size),
                in_progress: meta.in_progress && last_written(&data_path).is_some_and(is_recent),
                avg_snr_db: meta.avg_snr_db,
                chunk_count: 1,
                chunks: None,
            },
            start,
            end,
        ));
    }

    // Second pass: orphaned CSVs
    for cf in &files {
        let cp = cf.path();
        let cfname = cp.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !is_session_csv(cfname) {
            continue;
        }
        if cp.with_extension("json").exists() {
            continue;
        }
        let meta_fs = std::fs::metadata(&cp);
        let csv_size = meta_fs.as_ref().map(std::fs::Metadata::len).unwrap_or(0);
        let ts: Option<u64> = extract_timestamp(cfname);
        let end_ts: Option<u64> = meta_fs
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        raw.push((
            SessionEntry {
                csv_file: cfname.to_string(),
                csv_path: cp.to_string_lossy().into_owned(),
                session_start_utc: ts,
                session_end_utc: end_ts,
                session_duration_s: ts.zip(end_ts).map(|(s, e)| e.saturating_sub(s)),
                device_name: None,
                device_id: None,
                serial_number: None,
                mac_address: None,
                firmware_version: None,
                hardware_version: None,
                headset_preset: None,
                battery_pct: None,
                total_samples: None,
                sample_rate_hz: None, // unknown — no JSON metadata available
                labels: vec![],
                file_size_bytes: files_size(&cp, csv_size),
                in_progress: false,
                avg_snr_db: None, // no sidecar available
                chunk_count: 1,
                chunks: None,
            },
            ts,
            end_ts,
        ));
    }

    patch_session_timestamps(&mut raw);

    // Hydrate labels
    if let Some(store) = label_store {
        for (session, start, end) in raw.iter_mut() {
            if let (Some(s), Some(e)) = (start, end) {
                session.labels = store.query_range(*s, *e);
            }
        }
    }

    // Backfill avg_snr_db from SQLite for sessions that don't have it in the
    // sidecar (legacy sessions recorded before SNR tracking was added).
    // This is a cheap AVG() query — no full table scan of raw data.
    backfill_avg_snr(&day_dir, &mut raw);

    let mut sessions: Vec<SessionEntry> = raw.into_iter().map(|(s, _, _)| s).collect();
    sessions.sort_by_key(|s| std::cmp::Reverse(s.session_start_utc));
    collapse_adjacent_chunks(sessions)
}

/// Maximum gap (seconds) between two same-device chunks for them to be
/// considered the "same logical session" and merged into one entry.
/// Rollover boundaries normally produce 0–1s gaps; tolerate up to 5s for
/// LSL/BLE jitter or a brief reconnect.
const ROLLOVER_GAP_TOLERANCE_S: u64 = 5;

/// Collapse adjacent same-device chunks into single logical entries.
///
/// Rollover (`session_rollover_minutes`) splits long recordings into many
/// chunk files. For UI listing, runs of chunks with the same `device_name`
/// and ≤ `ROLLOVER_GAP_TOLERANCE_S` seconds between adjacent end → start
/// are merged into one entry that aggregates `total_samples`,
/// `session_duration_s`, `file_size_bytes`, and labels. The newest
/// chunk's `csv_path` is kept as the canonical reference; every chunk's
/// path is preserved in the new `chunks` field for drill-down.
///
/// Crate-internal alias so sibling modules (`local_days`) can re-collapse
/// after dir-merging. Kept thin and named to match its private twin.
pub(crate) fn collapse_adjacent_chunks_pub(sorted_desc: Vec<SessionEntry>) -> Vec<SessionEntry> {
    collapse_adjacent_chunks(sorted_desc)
}

/// Input must be sorted by `session_start_utc` descending.
fn collapse_adjacent_chunks(sorted_desc: Vec<SessionEntry>) -> Vec<SessionEntry> {
    if sorted_desc.is_empty() {
        return sorted_desc;
    }

    let mut out: Vec<SessionEntry> = Vec::with_capacity(sorted_desc.len());
    for s in sorted_desc {
        let Some(head) = out.last_mut() else {
            out.push(s);
            continue;
        };
        // `s` is older than head (input sorted DESC). Adjacent if `s.end`
        // is within ROLLOVER_GAP_TOLERANCE_S of `head.start`, AND device
        // names match (skip merging across device swaps).
        let same_device = match (&head.device_name, &s.device_name) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        };
        let adjacent = match (head.session_start_utc, s.session_end_utc) {
            (Some(hs), Some(se)) => hs.saturating_sub(se) <= ROLLOVER_GAP_TOLERANCE_S && hs >= se,
            _ => false,
        };
        if !same_device || !adjacent {
            out.push(s);
            continue;
        }
        // Merge `s` into `head` (head is the newer one; absorb older).
        head.session_start_utc = s.session_start_utc.or(head.session_start_utc);
        if let (Some(hs), Some(he)) = (head.session_start_utc, head.session_end_utc) {
            head.session_duration_s = Some(he.saturating_sub(hs));
        }
        head.total_samples = match (head.total_samples, s.total_samples) {
            (Some(a), Some(b)) => Some(a + b),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        };
        head.file_size_bytes = head.file_size_bytes.saturating_add(s.file_size_bytes);
        head.chunk_count = head.chunk_count.saturating_add(1);
        // Inherit identity / hardware fields from the absorbed chunk if
        // the head is missing them (e.g. an in-progress chunk with a
        // partial sidecar).
        head.firmware_version = head.firmware_version.clone().or(s.firmware_version);
        head.serial_number = head.serial_number.clone().or(s.serial_number);
        head.mac_address = head.mac_address.clone().or(s.mac_address);
        head.hardware_version = head.hardware_version.clone().or(s.hardware_version);
        head.sample_rate_hz = head.sample_rate_hz.or(s.sample_rate_hz);
        // Keep all chunk paths in oldest → newest order. We walk
        // newest → older (input sorted DESC), so prepend each absorbed
        // chunk to the front. This stays correct under repeated calls
        // (e.g. the second collapse in `list_sessions_for_local_day`)
        // — no post-pass reverse, which would flip an already-correct
        // list.
        let chunks = head.chunks.get_or_insert_with(|| vec![head.csv_path.clone()]);
        chunks.insert(0, s.csv_path);
        head.labels.extend(s.labels);
        // avg_snr_db: take the simple average of available values for now
        // (a sample-weighted average would require keeping per-chunk
        // counts; not worth the extra plumbing for a UI summary field).
        head.avg_snr_db = match (head.avg_snr_db, s.avg_snr_db) {
            (Some(a), Some(b)) => Some((a + b) / 2.0),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        };
    }
    out
}

/// Compute average SNR (dB) from the day's embeddings store for sessions that
/// lack `avg_snr_db` in their sidecar.  Only issues queries when there are
/// sessions to backfill, and only one connection per day directory.
fn backfill_avg_snr(day_dir: &Path, sessions: &mut [(SessionEntry, Option<u64>, Option<u64>)]) {
    // Any work to do?
    let needs_backfill = sessions.iter().any(|(s, ..)| s.avg_snr_db.is_none());
    if !needs_backfill {
        return;
    }

    let Some(conn) = skill_data::eeg_store::open_existing(day_dir) else {
        return;
    };

    let query = format!(
        "SELECT AVG(TRY_CAST(json_extract_string(metrics_json, '$.snr') AS DOUBLE))
         FROM embeddings
         WHERE ({})
           AND TRY_CAST(json_extract_string(metrics_json, '$.snr') AS DOUBLE) IS NOT NULL",
        skill_data::util::DualTimestampRange::WHERE_CLAUSE
    );

    let Ok(mut stmt) = conn.prepare(&query) else {
        return;
    };

    for (session, start, end) in sessions.iter_mut() {
        if session.avg_snr_db.is_some() {
            continue;
        }
        let (Some(s), Some(e)) = (*start, *end) else {
            continue;
        };
        let r = skill_data::util::DualTimestampRange::from_unix_secs(s, e);
        if let Ok(avg) = stmt.query_row(
            skill_data::duck::params![
                r.unix_ms_start,
                r.unix_ms_end,
                r.dt14_start,
                r.dt14_end,
                r.dt17_start,
                r.dt17_end
            ],
            |row| row.get::<_, Option<f64>>(0),
        ) {
            session.avg_snr_db = avg;
        }
    }
}

/// Delete a session: its primary file, JSON metadata, metrics cache and every
/// data sidecar (`_metrics`, `_ppg`, `_imu`, `_fnirs`, `_vitals`, `_sensors`) in
/// both CSV and Parquet.
///
/// The primary CSV, the JSON and the CSV sidecars must delete or this returns an
/// error; the Parquet variants and the cache are best-effort, since which exist
/// depends on the storage format the session was recorded with.
pub fn delete_session(csv_path: &str) -> anyhow::Result<()> {
    let csv = std::path::PathBuf::from(csv_path);
    // Its time, read before its files go: its epochs go from the day's store.
    let span = csv.parent().and_then(|day_dir| {
        let day = day_dir.file_name()?.to_str()?;
        let skill_dir = day_dir.parent()?;
        // (found by its start, the time its file is named by)
        let start = extract_timestamp(csv.file_name()?.to_str()?)?;
        let s = list_sessions_for_day(day, skill_dir, None)
            .into_iter()
            .find(|s| s.csv_path == csv_path || s.session_start_utc == Some(start))?;
        Some((day_dir.to_path_buf(), start, s.session_end_utc?))
    });
    let stem = csv.file_stem().and_then(|s| s.to_str()).unwrap_or("muse");
    let sidecars = skill_data::session_paths::sidecar_paths(&csv);

    let required = [csv.clone(), csv.with_extension("json")].into_iter().chain(
        sidecars
            .iter()
            .filter(|p| p.extension().is_some_and(|e| e == "csv"))
            .cloned(),
    );
    for path in required {
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
    }

    let best_effort = [
        csv.with_file_name(format!("{stem}_metrics_cache.json")),
        csv.with_extension("parquet"),
        skill_data::montage::montage_path(&csv),
    ]
    .into_iter()
    .chain(
        sidecars
            .into_iter()
            .filter(|p| p.extension().is_some_and(|e| e == "parquet")),
    );
    for path in best_effort {
        let _ = std::fs::remove_file(&path);
    }
    if let Some((day_dir, start, end)) = span {
        skill_data::eeg_store::delete_between(&day_dir, start as i64 * 1000, (end as i64 + 1) * 1000);
    }
    Ok(())
}

/// Recordings left open by a crash or power loss (their sidecar still says
/// 0 samples and has no end): each finished from its file — the samples
/// counted (CSV rows; a Parquet file's own count), its end and length
/// worked out, `"recovered": true` noted. Run before any session opens.
/// Returns how many were finished.
pub fn repair_unclosed(skill_dir: &Path) -> usize {
    let mut fixed = 0;
    for day in std::fs::read_dir(skill_dir).into_iter().flatten().flatten() {
        let name = day.file_name();
        let is_day = name
            .to_str()
            .is_some_and(|n| n.len() == 8 && n.bytes().all(|b| b.is_ascii_digit()));
        if !is_day || !day.path().is_dir() {
            continue;
        }
        for f in std::fs::read_dir(day.path()).into_iter().flatten().flatten() {
            let fname = f.file_name().to_string_lossy().into_owned();
            if !is_session_json(&fname) || skill_data::session_paths::is_sidecar_file(&fname) {
                continue;
            }
            let json_path = f.path();
            let Some(mut meta) = std::fs::read_to_string(&json_path)
                .ok()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            else {
                continue;
            };
            let open = meta["total_samples"].as_u64().unwrap_or(0) == 0 && meta.get("session_end_utc").is_none();
            if !open {
                continue;
            }
            // (one still being written — a session opened just now — is not
            // left open: its file was written to in the last half minute)
            let data = [json_path.with_extension("csv"), json_path.with_extension("parquet")];
            let fresh = data.iter().any(|p| {
                std::fs::metadata(p)
                    .and_then(|m| m.modified())
                    .is_ok_and(|m| m.elapsed().map_or(true, |e| e.as_secs() < 30))
            });
            if fresh {
                continue;
            }
            let samples = count_samples(&data[0]).or_else(|| count_samples(&data[1])).unwrap_or(0);
            let (Some(start), Some(rate)) = (meta["session_start_utc"].as_u64(), meta["sample_rate_hz"].as_f64())
            else {
                continue;
            };
            if samples == 0 || rate <= 0.0 {
                continue;
            }
            let secs = (samples as f64 / rate).round() as u64;
            if let Some(o) = meta.as_object_mut() {
                o.insert("total_samples".into(), serde_json::json!(samples));
                o.insert("session_end_utc".into(), serde_json::json!(start + secs));
                o.insert("session_duration_s".into(), serde_json::json!(secs));
                o.insert("recovered".into(), serde_json::json!(true));
            }
            let written = serde_json::to_string_pretty(&meta).is_ok_and(|t| std::fs::write(&json_path, t).is_ok());
            if written {
                fixed += 1;
            }
        }
    }
    fixed
}

/// How many samples a recording's file holds: a CSV's rows (its header
/// aside), a Parquet file's own count. `None` without the file.
fn count_samples(path: &Path) -> Option<u64> {
    if !path.exists() {
        return None;
    }
    if path.extension().is_some_and(|e| e == "parquet") {
        #[cfg(feature = "parquet")]
        {
            use parquet::file::reader::{FileReader, SerializedFileReader};
            let r = SerializedFileReader::new(std::fs::File::open(path).ok()?).ok()?;
            return Some(r.metadata().file_metadata().num_rows().max(0) as u64);
        }
        #[cfg(not(feature = "parquet"))]
        return None;
    }
    use std::io::BufRead;
    let lines = std::io::BufReader::new(std::fs::File::open(path).ok()?).lines().count() as u64;
    Some(lines.saturating_sub(1))
}

/// Aggregate history stats — total sessions/hours and week-over-week breakdown.
pub fn get_history_stats(skill_dir: &Path) -> HistoryStats {
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days_since_epoch = now_secs / 86400;
    let weekday = (days_since_epoch + 3) % 7;
    let this_week_start = (days_since_epoch - weekday) * 86400;
    let last_week_start = this_week_start.saturating_sub(7 * 86400);

    let mut total_sessions = 0usize;
    let mut total_secs = 0u64;
    let mut this_week_secs = 0u64;
    let mut last_week_secs = 0u64;

    let day_dirs = std::fs::read_dir(skill_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name();
            let s = n.to_string_lossy();
            s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit()) && e.path().is_dir()
        });

    for day_entry in day_dirs {
        let json_files = std::fs::read_dir(day_entry.path())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                let n = e.file_name();
                let s = n.to_string_lossy();
                is_session_json(&s)
            });
        for jf in json_files {
            let Ok(text) = std::fs::read_to_string(jf.path()) else {
                continue;
            };
            let Ok(meta) = serde_json::from_str::<serde_json::Value>(&text) else {
                continue;
            };
            let Some(start) = meta["session_start_utc"].as_u64() else {
                continue;
            };
            let end = meta["session_end_utc"].as_u64().unwrap_or(start);
            let dur = end.saturating_sub(start);
            total_sessions += 1;
            total_secs += dur;
            if start >= this_week_start {
                this_week_secs += dur;
            } else if start >= last_week_start {
                last_week_secs += dur;
            }
        }
    }
    HistoryStats {
        total_sessions,
        total_secs,
        this_week_secs,
        last_week_secs,
    }
}

/// Find a session CSV path that contains or is nearest to a given timestamp.
pub fn find_session_csv_for_timestamp(skill_dir: &Path, ts_utc: u64) -> Option<String> {
    let mut containing: Option<String> = None;
    let mut nearest: Option<(u64, String)> = None;

    let entries = std::fs::read_dir(skill_dir).ok()?;
    for entry in entries.filter_map(std::result::Result::ok) {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Ok(files) = std::fs::read_dir(&path) else {
            continue;
        };
        for file in files.filter_map(std::result::Result::ok) {
            let jp = file.path();
            let fname = jp.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !is_session_json(fname) {
                continue;
            }
            let Ok(json) = std::fs::read_to_string(&jp) else {
                continue;
            };
            let Ok(meta) = serde_json::from_str::<serde_json::Value>(&json) else {
                continue;
            };
            let start = meta["session_start_utc"].as_u64();
            let end = meta["session_end_utc"].as_u64().or(start);
            let csv_file = meta["csv_file"].as_str().unwrap_or("");
            if csv_file.is_empty() {
                continue;
            }
            let csv_path = path.join(csv_file).to_string_lossy().into_owned();
            if let (Some(s), Some(e)) = (start, end) {
                if ts_utc >= s && ts_utc <= e {
                    containing = Some(csv_path);
                    break;
                }
                let dist = if ts_utc < s {
                    s - ts_utc
                } else {
                    ts_utc.saturating_sub(e)
                };
                match &nearest {
                    Some((best, _)) if *best <= dist => {}
                    _ => nearest = Some((dist, csv_path)),
                }
            }
        }
        if containing.is_some() {
            break;
        }
    }
    containing.or_else(|| nearest.map(|(_, p)| p))
}

/// Scan embedding databases and return distinct recording sessions.
pub fn list_embedding_sessions(skill_dir: &Path) -> Vec<EmbeddingSession> {
    const GAP_SECS: u64 = skill_constants::SESSION_GAP_SECS;

    let mut all_ts: Vec<(u64, usize)> = Vec::new();
    let mut day_names: Vec<String> = Vec::new();

    let Ok(entries) = std::fs::read_dir(skill_dir) else {
        return vec![];
    };
    for entry in entries.filter_map(std::result::Result::ok) {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let day_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
        if day_name.len() != 8 || !day_name.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Some(conn) = skill_data::eeg_store::open_existing(&path) else {
            continue;
        };
        let Ok(mut stmt) = conn.prepare("SELECT timestamp FROM embeddings ORDER BY timestamp") else {
            continue;
        };
        let rows = stmt.query_map([], |row| row.get::<_, i64>(0));
        let day_idx = day_names.len();
        day_names.push(day_name);
        if let Ok(rows) = rows {
            for row in rows.filter_map(std::result::Result::ok) {
                all_ts.push((skill_data::util::epoch_ts_to_unix(row), day_idx));
            }
        }
    }

    if all_ts.is_empty() {
        return vec![];
    }
    all_ts.sort_by_key(|(ts, _)| *ts);

    let mut sessions: Vec<EmbeddingSession> = Vec::new();
    let mut start = all_ts[0].0;
    let mut end = start;
    let mut count: u64 = 1;
    let mut day_idx = all_ts[0].1;

    for &(ts, di) in &all_ts[1..] {
        if ts.saturating_sub(end) > GAP_SECS {
            sessions.push(EmbeddingSession {
                start_utc: start,
                end_utc: end,
                n_epochs: count,
                day: day_names[day_idx].clone(),
            });
            start = ts;
            end = ts;
            count = 1;
            day_idx = di;
        } else {
            end = ts;
            count += 1;
        }
    }
    sessions.push(EmbeddingSession {
        start_utc: start,
        end_utc: end,
        n_epochs: count,
        day: day_names[day_idx].clone(),
    });
    sessions.reverse();
    sessions
}

// ── CSV timestamp helpers ─────────────────────────────────────────────────────

/// Read the first and last timestamp from a metrics file (CSV or Parquet).
fn read_metrics_time_range(metrics_path: &Path) -> Option<(u64, u64)> {
    #[cfg(feature = "parquet")]
    if metrics_path.extension().and_then(|e| e.to_str()) == Some("parquet") {
        return read_metrics_parquet_time_range(metrics_path);
    }
    read_metrics_csv_time_range(metrics_path)
}

#[cfg(feature = "parquet")]
fn read_metrics_parquet_time_range(path: &Path) -> Option<(u64, u64)> {
    use arrow_array::Array;
    use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
    let file = std::fs::File::open(path).ok()?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file).ok()?;
    let reader = builder.build().ok()?;
    let mut first: Option<u64> = None;
    let mut last: Option<u64> = None;
    for batch in reader {
        let Ok(batch) = batch else { continue };
        let ts_col = batch.column(0).as_any().downcast_ref::<arrow_array::Float64Array>()?;
        for i in 0..ts_col.len() {
            if ts_col.is_null(i) {
                continue;
            }
            let t = ts_col.value(i);
            if t > 1_000_000_000.0 {
                let ts = t as u64;
                if first.is_none() {
                    first = Some(ts);
                }
                last = Some(ts);
            }
        }
    }
    Some((first?, last?))
}

fn read_metrics_csv_time_range(metrics_path: &Path) -> Option<(u64, u64)> {
    use std::io::{Read, Seek, SeekFrom};

    if !metrics_path.exists() {
        return None;
    }

    let mut file = std::fs::File::open(metrics_path).ok()?;
    let file_len = file.metadata().ok()?.len();
    if file_len == 0 {
        return None;
    }

    // Read the first ~4 KB to get the header + first data record.
    let head_size = (file_len as usize).min(4096);
    let mut head_buf = vec![0u8; head_size];
    file.read_exact(&mut head_buf).ok()?;
    let first = parse_first_ts_from_bytes(&head_buf);

    // Read the last ~4 KB to get the last data record.
    let tail_size = (file_len as usize).min(4096);
    let tail_offset = file_len.saturating_sub(tail_size as u64);
    file.seek(SeekFrom::Start(tail_offset)).ok()?;
    let mut tail_buf = vec![0u8; tail_size];
    let n = file.read(&mut tail_buf).ok()?;
    tail_buf.truncate(n);
    let last = parse_last_ts_from_bytes(&tail_buf);

    Some((first?, last?))
}

/// Parse the first valid timestamp from raw CSV bytes (skipping the header).
pub(crate) fn parse_first_ts_from_bytes(data: &[u8]) -> Option<u64> {
    let mut lines = data.split(|&b| b == b'\n');
    // Skip header.
    lines.next()?;
    for line in lines {
        if let Some(ts) = parse_ts_from_line(line) {
            return Some(ts);
        }
    }
    None
}

/// Parse the last valid timestamp from raw CSV bytes by scanning backwards.
pub(crate) fn parse_last_ts_from_bytes(data: &[u8]) -> Option<u64> {
    // Walk backwards through the last few lines (skip trailing newlines).
    let mut end = data.len();
    while end > 0 && data[end - 1] == b'\n' {
        end -= 1;
    }
    // Try up to 5 lines from the end to find a valid timestamp.
    for _ in 0..5 {
        if end == 0 {
            break;
        }
        let line_start = data[..end]
            .iter()
            .rposition(|&b| b == b'\n')
            .map(|p| p + 1)
            .unwrap_or(0);
        let line = &data[line_start..end];
        if let Some(ts) = parse_ts_from_line(line) {
            return Some(ts);
        }
        end = if line_start > 0 { line_start - 1 } else { 0 };
    }
    None
}

/// Extract the first CSV field from a raw line and parse it as a Unix timestamp.
pub(crate) fn parse_ts_from_line(line: &[u8]) -> Option<u64> {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.is_empty() {
        return None;
    }
    let field_end = line.iter().position(|&b| b == b',').unwrap_or(line.len());
    let field = std::str::from_utf8(&line[..field_end]).ok()?;
    let t: f64 = field.parse().ok()?;
    if t > 1_000_000_000.0 {
        Some(t as u64)
    } else {
        None
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn is_session_json_accepts_valid() {
        assert!(is_session_json("exg_1700000000.json"));
        assert!(is_session_json("muse_1700000000.json"));
    }

    #[test]
    fn is_session_json_rejects_invalid() {
        assert!(!is_session_json("notes.json"));
        assert!(!is_session_json("exg_1700000000.csv"));
        assert!(!is_session_json("config.json"));
        assert!(!is_session_json("random_file.json"));
    }

    #[test]
    fn is_session_data_accepts_csv_and_parquet() {
        assert!(is_session_data("exg_1700000000.csv"));
        assert!(is_session_data("exg_1700000000.parquet"));
        assert!(is_session_data("muse_1700000000.csv"));
    }

    /// `_fnirs`, `_vitals` and `_sensors` used to slip through: they have the
    /// session prefix and a data extension, so each one was counted as a session.
    #[test]
    fn is_session_data_rejects_every_sidecar() {
        for suffix in skill_data::session_paths::SIDECAR_SUFFIXES {
            for ext in ["csv", "parquet"] {
                let name = format!("exg_1700000000{suffix}.{ext}");
                assert!(!is_session_data(&name), "{name} was taken for a session");
            }
        }
        assert!(is_session_data("exg_1700000000.csv"));
        assert!(is_session_data("exg_1700000000.parquet"));
    }

    /// A recording deleted takes its epochs out of the day's store (search
    /// and metrics read it); another recording's stay.
    /// A recording left open (crash: its sidecar at 0 samples, no end) is
    /// finished from its file; a closed one is left alone.
    #[test]
    fn an_unclosed_recording_is_finished_from_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let day = dir.path().join("20231114");
        std::fs::create_dir_all(&day).unwrap();
        let mut csv = String::from("timestamp,TP9\n");
        for k in 0..2560 {
            csv += &format!("{k},1.0\n");
        }
        std::fs::write(day.join("exg_1700000000.csv"), &csv).unwrap();
        std::fs::write(
            day.join("exg_1700000000.json"),
            r#"{"session_start_utc":1700000000,"sample_rate_hz":256.0,"total_samples":0}"#,
        )
        .unwrap();
        std::fs::write(day.join("exg_1700000999.csv"), &csv).unwrap();
        let closed = r#"{"session_start_utc":1700000999,"session_end_utc":1700001009,"sample_rate_hz":256.0,"total_samples":2560}"#;
        std::fs::write(day.join("exg_1700000999.json"), closed).unwrap();

        // (as written just now, it might be a session under way: left)
        assert_eq!(repair_unclosed(dir.path()), 0, "a file written just now is left");
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(120);
        for f in ["exg_1700000000.csv", "exg_1700000999.csv"] {
            std::fs::File::options()
                .write(true)
                .open(day.join(f))
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        assert_eq!(repair_unclosed(dir.path()), 1);
        let meta: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(day.join("exg_1700000000.json")).unwrap()).unwrap();
        assert_eq!(meta["total_samples"], 2560);
        assert_eq!(meta["session_end_utc"], 1700000010);
        assert_eq!(meta["recovered"], true);
        assert_eq!(
            std::fs::read_to_string(day.join("exg_1700000999.json")).unwrap(),
            closed
        );
        assert_eq!(repair_unclosed(dir.path()), 0, "done once");
    }

    #[test]
    fn delete_session_removes_its_epochs_from_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let day = dir.path().join("20231114");
        std::fs::create_dir_all(&day).unwrap();
        let start = 1_700_000_000u64;
        let csv = day.join(format!("exg_{start}.csv"));
        let mut text = String::from("timestamp,TP9\n");
        for k in 0..600 {
            text += &format!("{}.0,1.0\n", start + k / 10);
        }
        std::fs::write(&csv, text).unwrap();
        std::fs::write(
            day.join(format!("exg_{start}.json")),
            format!(
                r#"{{"session_start_utc":{start},"session_end_utc":{},"sample_rate_hz":10.0,"total_samples":600}}"#,
                start + 60
            ),
        )
        .unwrap();
        let conn = skill_data::eeg_store::open(&day).unwrap();
        for (i, at) in [start + 10, start + 50, start + 500].iter().enumerate() {
            conn.execute(
                "INSERT INTO embeddings (timestamp, unix_ms, device_name) VALUES (?1, ?2, 'x')",
                skill_data::duck::params![i as i64, (*at as i64) * 1000],
            )
            .unwrap();
        }
        drop(conn);
        delete_session(csv.to_str().unwrap()).unwrap();
        let conn = skill_data::eeg_store::open(&day).unwrap();
        let left: i64 = conn
            .query_row("SELECT COUNT(*) FROM embeddings", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 1, "only the epoch outside the recording stays");
    }

    #[test]
    fn delete_session_removes_every_sidecar_and_leaves_other_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let mine = d.join("exg_1700000000.csv");
        let mut files = vec![
            mine.clone(),
            d.join("exg_1700000000.json"),
            d.join("exg_1700000000.parquet"),
            d.join("exg_1700000000_metrics_cache.json"),
        ];
        files.extend(skill_data::session_paths::sidecar_paths(&mine));
        for f in &files {
            std::fs::write(f, "x").unwrap();
        }
        // A neighbouring session must survive, including its sensors file.
        let other = [d.join("exg_1700000999.csv"), d.join("exg_1700000999_sensors.csv")];
        for f in &other {
            std::fs::write(f, "x").unwrap();
        }

        delete_session(mine.to_str().unwrap()).unwrap();

        for f in &files {
            assert!(!f.exists(), "{} was left behind", f.display());
        }
        for f in &other {
            assert!(f.exists(), "{} belongs to another session", f.display());
        }
    }

    #[test]
    fn is_session_data_rejects_metrics_and_ppg() {
        assert!(!is_session_data("exg_1700000000_metrics.csv"));
        assert!(!is_session_data("exg_1700000000_ppg.csv"));
        assert!(!is_session_data("exg_1700000000_imu.csv"));
        assert!(!is_session_data("exg_1700000000_metrics.parquet"));
        assert!(!is_session_data("exg_1700000000_ppg.parquet"));
        assert!(!is_session_data("exg_1700000000_imu.parquet"));
    }

    #[test]
    fn extract_timestamp_valid() {
        assert_eq!(extract_timestamp("exg_1700000000.csv"), Some(1700000000));
        assert_eq!(extract_timestamp("muse_1700000000.json"), Some(1700000000));
        assert_eq!(extract_timestamp("exg_1700000000.parquet"), Some(1700000000));
    }

    #[test]
    fn extract_timestamp_invalid() {
        assert_eq!(extract_timestamp("notes.csv"), None);
        assert_eq!(extract_timestamp("exg_abc.csv"), None);
    }

    #[test]
    fn parse_ts_from_line_valid() {
        assert_eq!(parse_ts_from_line(b"1700000000.123,0.5,0.6"), Some(1700000000));
    }

    #[test]
    fn parse_ts_from_line_small_rejected() {
        assert_eq!(parse_ts_from_line(b"999999999,0.1"), None);
    }

    #[test]
    fn parse_ts_from_line_empty() {
        assert_eq!(parse_ts_from_line(b""), None);
    }

    #[test]
    fn parse_ts_from_line_header() {
        assert_eq!(parse_ts_from_line(b"timestamp,ch0"), None);
    }

    #[test]
    fn parse_ts_from_line_crlf() {
        assert_eq!(parse_ts_from_line(b"1700000000.0,0.1\r"), Some(1700000000));
    }

    #[test]
    fn parse_first_ts_skips_header() {
        let data = b"timestamp,ch0\n1700000000.0,0.1\n1700000001.0,0.2\n";
        assert_eq!(parse_first_ts_from_bytes(data), Some(1700000000));
    }

    #[test]
    fn parse_last_ts_finds_last() {
        let data = b"t,ch0\n1700000000.0,0.1\n1700000100.5,0.2\n";
        assert_eq!(parse_last_ts_from_bytes(data), Some(1700000100));
    }

    #[test]
    fn parse_last_ts_trailing_newlines() {
        let data = b"t,ch0\n1700000000.0,0.1\n1700000999.0,0.2\n\n\n";
        assert_eq!(parse_last_ts_from_bytes(data), Some(1700000999));
    }

    // ── relaxed deserializers via SessionJsonMeta ─────────────────────────

    #[test]
    fn relaxed_u64_from_float() {
        let json = r#"{"session_start_utc": 1700000000.0}"#;
        let meta: SessionJsonMeta = serde_json::from_str(json).unwrap();
        assert_eq!(meta.session_start_utc, Some(1700000000));
    }

    #[test]
    fn relaxed_u64_from_string() {
        let json = r#"{"total_samples": "76800"}"#;
        let meta: SessionJsonMeta = serde_json::from_str(json).unwrap();
        assert_eq!(meta.total_samples, Some(76800));
    }

    #[test]
    fn relaxed_u64_null_returns_none() {
        let json = r#"{"session_start_utc": null}"#;
        let meta: SessionJsonMeta = serde_json::from_str(json).unwrap();
        assert_eq!(meta.session_start_utc, None);
    }

    #[test]
    fn relaxed_f64_from_int() {
        let json = r#"{"battery_pct": 85}"#;
        let meta: SessionJsonMeta = serde_json::from_str(json).unwrap();
        assert_eq!(meta.battery_pct, Some(85.0));
    }

    #[test]
    fn relaxed_f64_from_string() {
        let json = r#"{"battery_pct_end": "92.5"}"#;
        let meta: SessionJsonMeta = serde_json::from_str(json).unwrap();
        assert_eq!(meta.battery_pct_end, Some(92.5));
    }

    #[test]
    fn session_json_meta_default_all_none() {
        let meta = SessionJsonMeta::default();
        assert!(meta.csv_file.is_none());
        assert!(meta.session_start_utc.is_none());
        assert!(meta.total_samples.is_none());
    }

    // ── is_session_csv alias ─────────────────────────────────────────────

    #[test]
    fn is_session_csv_matches_data() {
        assert!(is_session_csv("exg_1700000000.csv"));
        assert!(is_session_csv("exg_1700000000.parquet"));
        assert!(!is_session_csv("exg_1700000000_metrics.csv"));
    }
}

/// The bytes of a recording: its EEG file's and those of what is beside it.
fn files_size(eeg: &Path, eeg_size: u64) -> u64 {
    skill_data::session_paths::sidecar_paths(eeg)
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok())
        .fold(eeg_size, |sum, m| sum.saturating_add(m.len()))
}

/// When a recording's files were last written to.
fn last_written(eeg: &Path) -> Option<u64> {
    let mut files = skill_data::session_paths::sidecar_paths(eeg);
    files.push(eeg.to_path_buf());
    files
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok()?.modified().ok())
        .max()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
}

/// Lately enough to be recording still (one cut short keeps saying it is).
fn is_recent(at: u64) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    now.saturating_sub(at) < 120
}

fn patch_session_timestamps(raw: &mut [(SessionEntry, Option<u64>, Option<u64>)]) {
    for (session, start, end) in raw.iter_mut() {
        // Skip sessions that already have valid timestamps from the JSON sidecar.
        if start.is_some() && end.is_some() {
            continue;
        }
        let mp = find_metrics_path(Path::new(&session.csv_path));
        let measured = mp.and_then(|mp| read_metrics_time_range(&mp));
        // (a wristband's own has no EEG measured: until it was last written to)
        let written = || Some((session.session_start_utc?, last_written(Path::new(&session.csv_path))?));
        if let Some((first_ts, last_ts)) = measured.or_else(written) {
            *start = Some(first_ts);
            *end = Some(last_ts);
            session.session_start_utc = Some(first_ts);
            session.session_end_utc = Some(last_ts);
            session.session_duration_s = Some(last_ts.saturating_sub(first_ts));
        }
    }
}

#[cfg(test)]
mod session_listing_tests {

    #[test]
    fn list_sessions_empty_dir() {
        let dir = tempfile::tempdir().unwrap();
        let day = "20991231"; // unlikely to exist
        let sessions = super::list_sessions_for_day(day, dir.path(), None);
        assert!(sessions.is_empty(), "Expected no sessions in empty dir");
    }

    #[test]
    fn list_sessions_with_json_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let day = "20231114";
        let day_dir = dir.path().join(day);
        std::fs::create_dir_all(&day_dir).unwrap();

        // Create a session JSON sidecar
        let json = r#"{
            "csv_file": "exg_1700000000.csv",
            "session_start_utc": 1700000000,
            "session_end_utc": 1700000300,
            "session_duration_s": 300,
            "device": {"name": "Muse 2", "id": "AA:BB:CC"},
            "total_samples": 76800,
            "sample_rate_hz": 256
        }"#;
        std::fs::write(day_dir.join("exg_1700000000.json"), json).unwrap();
        // Create a matching CSV file (even empty, just needs to exist for file_size)
        std::fs::write(day_dir.join("exg_1700000000.csv"), "timestamp_s\n").unwrap();

        let sessions = super::list_sessions_for_day(day, dir.path(), None);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].csv_file, "exg_1700000000.csv");
        assert_eq!(sessions[0].session_start_utc, Some(1700000000));
        assert_eq!(sessions[0].device_name.as_deref(), Some("Muse 2"));
        assert_eq!(sessions[0].total_samples, Some(76800));
    }

    #[test]
    fn list_sessions_orphaned_csv() {
        let dir = tempfile::tempdir().unwrap();
        let day = "20231114";
        let day_dir = dir.path().join(day);
        std::fs::create_dir_all(&day_dir).unwrap();

        // Create a CSV without a JSON sidecar
        std::fs::write(day_dir.join("exg_1700000000.csv"), "timestamp_s\n1700000000.0,1.0\n").unwrap();

        let sessions = super::list_sessions_for_day(day, dir.path(), None);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].csv_file, "exg_1700000000.csv");
        assert_eq!(sessions[0].session_start_utc, Some(1700000000));
        // No device info for orphaned CSVs
        assert!(sessions[0].device_name.is_none());
    }

    #[test]
    fn list_sessions_multiple() {
        let dir = tempfile::tempdir().unwrap();
        let day = "20231114";
        let day_dir = dir.path().join(day);
        std::fs::create_dir_all(&day_dir).unwrap();

        for ts in [1700000000u64, 1700010000, 1700020000] {
            let json = format!(r#"{{"csv_file":"exg_{ts}.csv","session_start_utc":{ts}}}"#);
            std::fs::write(day_dir.join(format!("exg_{ts}.json")), json).unwrap();
            std::fs::write(day_dir.join(format!("exg_{ts}.csv")), "ts\n").unwrap();
        }

        let sessions = super::list_sessions_for_day(day, dir.path(), None);
        assert_eq!(sessions.len(), 3);
        // Should be sorted by start time descending
        assert!(sessions[0].session_start_utc >= sessions[1].session_start_utc);
    }

    #[test]
    fn handle_corrupt_session_file() {
        let dir = tempfile::tempdir().unwrap();
        let day = "20231114";
        let day_dir = dir.path().join(day);
        std::fs::create_dir_all(&day_dir).unwrap();

        // Corrupt JSON
        std::fs::write(day_dir.join("exg_1700000000.json"), "not valid json{{{").unwrap();
        std::fs::write(day_dir.join("exg_1700000000.csv"), "ts\n").unwrap();

        // Valid JSON
        let json = r#"{"csv_file":"exg_1700010000.csv","session_start_utc":1700010000}"#;
        std::fs::write(day_dir.join("exg_1700010000.json"), json).unwrap();
        std::fs::write(day_dir.join("exg_1700010000.csv"), "ts\n").unwrap();

        let sessions = super::list_sessions_for_day(day, dir.path(), None);
        // Should skip corrupt JSON, still return valid one
        assert!(!sessions.is_empty());
        // The orphaned CSV (corrupt JSON means no sidecar match) may or may not appear
    }

    #[test]
    fn list_sessions_ignores_metrics_ppg_imu() {
        let dir = tempfile::tempdir().unwrap();
        let day = "20231114";
        let day_dir = dir.path().join(day);
        std::fs::create_dir_all(&day_dir).unwrap();

        // These should NOT be listed as sessions
        std::fs::write(day_dir.join("exg_1700000000_metrics.csv"), "ts\n").unwrap();
        std::fs::write(day_dir.join("exg_1700000000_ppg.csv"), "ts\n").unwrap();
        std::fs::write(day_dir.join("exg_1700000000_imu.csv"), "ts\n").unwrap();
        std::fs::write(day_dir.join("notes.json"), "{}").unwrap();

        let sessions = super::list_sessions_for_day(day, dir.path(), None);
        assert!(sessions.is_empty(), "metrics/ppg/imu should not be listed");
    }

    // ── list_session_days ────────────────────────────────────────────────

    #[test]
    fn list_session_days_returns_yyyymmdd_dirs() {
        let dir = tempfile::tempdir().unwrap();
        // Days need session files inside to be listed
        let d1 = dir.path().join("20231114");
        let d2 = dir.path().join("20231115");
        std::fs::create_dir_all(&d1).unwrap();
        std::fs::create_dir_all(&d2).unwrap();
        std::fs::create_dir_all(dir.path().join("not_a_date")).unwrap();
        std::fs::write(dir.path().join("file.txt"), "").unwrap();
        // Add session files
        std::fs::write(d1.join("exg_1700000000.json"), "{}").unwrap();
        std::fs::write(d2.join("exg_1700010000.csv"), "ts\n").unwrap();

        let days = super::list_session_days(dir.path());
        assert!(days.contains(&"20231114".to_string()));
        assert!(days.contains(&"20231115".to_string()));
        assert!(!days.iter().any(|d| d == "not_a_date"));
    }

    #[test]
    fn a_wristbands_recording_is_sized_and_timed_by_what_it_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let day = dir.path().join("20231114");
        std::fs::create_dir_all(&day).unwrap();
        let json = r#"{"csv_file":"exg_1700000000.csv","session_start_utc":1700000000,"in_progress":true}"#;
        std::fs::write(day.join("exg_1700000000.json"), json).unwrap();
        std::fs::write(day.join("exg_1700000000.csv"), "").unwrap();
        std::fs::write(day.join("exg_1700000000_vitals.csv"), "0123456789").unwrap();
        let all = super::list_sessions_for_day("20231114", dir.path(), None);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].file_size_bytes, 10);
        assert!(all[0].in_progress, "just written to");
        assert!(all[0].session_end_utc > Some(1_700_000_000));
        assert!(all[0].session_duration_s > Some(0));
        // Cut short long ago, it is not recording.
        assert!(!super::is_recent(1_700_000_000));
    }

    // ── find_session_csv_for_timestamp ────────────────────────────────────

    #[test]
    fn find_session_csv_for_timestamp_finds_match() {
        let dir = tempfile::tempdir().unwrap();
        let day_dir = dir.path().join("20231114");
        std::fs::create_dir_all(&day_dir).unwrap();

        let json = r#"{"csv_file":"exg_1700000000.csv","session_start_utc":1700000000,"session_end_utc":1700000300}"#;
        std::fs::write(day_dir.join("exg_1700000000.json"), json).unwrap();
        std::fs::write(day_dir.join("exg_1700000000.csv"), "ts\n").unwrap();

        let result = super::find_session_csv_for_timestamp(dir.path(), 1700000150);
        assert!(result.is_some());
    }

    #[test]
    fn find_session_csv_for_timestamp_no_match() {
        let dir = tempfile::tempdir().unwrap();
        let day_dir = dir.path().join("20231114");
        std::fs::create_dir_all(&day_dir).unwrap();

        let result = super::find_session_csv_for_timestamp(dir.path(), 9999999999);
        assert!(result.is_none());
    }

    // ── delete_session ───────────────────────────────────────────────────

    #[test]
    fn delete_session_removes_all_files() {
        let dir = tempfile::tempdir().unwrap();
        let day_dir = dir.path().join("20231114");
        std::fs::create_dir_all(&day_dir).unwrap();

        let csv = day_dir.join("exg_1700000000.csv");
        let json = day_dir.join("exg_1700000000.json");
        let metrics = day_dir.join("exg_1700000000_metrics.csv");
        let ppg = day_dir.join("exg_1700000000_ppg.csv");
        for f in [&csv, &json, &metrics, &ppg] {
            std::fs::write(f, "data").unwrap();
        }

        super::delete_session(csv.to_str().unwrap()).unwrap();
        assert!(!csv.exists());
        assert!(!json.exists());
        assert!(!metrics.exists());
        assert!(!ppg.exists());
    }

    // ── collapse_adjacent_chunks ──────────────────────────────────────────

    /// Helper: build a SessionEntry with the fields the collapser actually
    /// reads, defaulting the rest. Input `(start, end, samples, dev)`.
    fn mk(start: u64, end: u64, samples: u64, device: &str, path: &str) -> super::SessionEntry {
        super::SessionEntry {
            csv_file: format!("{path}.csv"),
            csv_path: path.to_string(),
            session_start_utc: Some(start),
            session_end_utc: Some(end),
            session_duration_s: Some(end - start),
            device_name: Some(device.to_string()),
            device_id: None,
            serial_number: None,
            mac_address: None,
            firmware_version: None,
            hardware_version: None,
            headset_preset: None,
            battery_pct: None,
            total_samples: Some(samples),
            sample_rate_hz: Some(256),
            labels: vec![],
            file_size_bytes: 100,
            in_progress: false,
            avg_snr_db: Some(15.0),
            chunk_count: 1,
            chunks: None,
        }
    }

    #[test]
    fn collapse_merges_60_adjacent_chunks_into_one_entry() {
        // Mirror the 1-hour test: 60 chunks back-to-back, same device.
        let mut chunks: Vec<super::SessionEntry> = (0..60)
            .map(|i| {
                let start = 1_777_900_000 + i as u64 * 60;
                mk(start, start + 60, 15360, "Muse-Roll", &format!("p{i}"))
            })
            .collect();
        chunks.sort_by_key(|s| std::cmp::Reverse(s.session_start_utc));

        let merged = super::collapse_adjacent_chunks(chunks);
        assert_eq!(merged.len(), 1, "60 adjacent chunks must collapse to one");
        let m = &merged[0];
        assert_eq!(m.chunk_count, 60);
        assert_eq!(m.total_samples, Some(15360 * 60));
        assert_eq!(m.session_duration_s, Some(60 * 60));
        assert_eq!(m.session_start_utc, Some(1_777_900_000));
        assert_eq!(m.session_end_utc, Some(1_777_900_000 + 60 * 60));
        let chunk_paths = m.chunks.as_ref().expect("chunks list populated");
        assert_eq!(chunk_paths.len(), 60);
        assert_eq!(chunk_paths.first().unwrap(), "p0", "oldest first");
        assert_eq!(chunk_paths.last().unwrap(), "p59", "newest last");
    }

    #[test]
    fn collapse_keeps_non_adjacent_separate() {
        // Two clusters separated by a 5-minute gap.
        let mut entries = vec![
            mk(1000, 1060, 100, "Muse", "a1"),
            mk(1060, 1120, 100, "Muse", "a2"),
            mk(1500, 1560, 100, "Muse", "b1"), // 380s gap → separate
            mk(1560, 1620, 100, "Muse", "b2"),
        ];
        entries.sort_by_key(|s| std::cmp::Reverse(s.session_start_utc));

        let merged = super::collapse_adjacent_chunks(entries);
        assert_eq!(merged.len(), 2, "two distinct sessions must remain");
        assert_eq!(merged[0].chunk_count, 2);
        assert_eq!(merged[1].chunk_count, 2);
    }

    #[test]
    fn collapse_keeps_different_devices_separate() {
        let mut entries = vec![
            mk(1000, 1060, 100, "Muse", "muse1"),
            mk(1060, 1120, 100, "Muse", "muse2"),
            mk(1120, 1180, 100, "OpenBCI", "obci1"), // device swap
            mk(1180, 1240, 100, "OpenBCI", "obci2"),
        ];
        entries.sort_by_key(|s| std::cmp::Reverse(s.session_start_utc));

        let merged = super::collapse_adjacent_chunks(entries);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].device_name.as_deref(), Some("OpenBCI"));
        assert_eq!(merged[0].chunk_count, 2);
        assert_eq!(merged[1].device_name.as_deref(), Some("Muse"));
        assert_eq!(merged[1].chunk_count, 2);
    }

    #[test]
    fn collapse_tolerates_gaps_within_5s() {
        // 3-second BLE jitter between chunks — must still merge.
        let mut entries = vec![
            mk(1000, 1060, 100, "Muse", "a"),
            mk(1063, 1123, 100, "Muse", "b"), // 3s gap
            mk(1128, 1188, 100, "Muse", "c"), // 5s gap (boundary)
        ];
        entries.sort_by_key(|s| std::cmp::Reverse(s.session_start_utc));

        let merged = super::collapse_adjacent_chunks(entries);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].chunk_count, 3);
    }

    #[test]
    fn collapse_breaks_on_6s_gap() {
        let mut entries = vec![
            mk(1000, 1060, 100, "Muse", "a"),
            mk(1066, 1126, 100, "Muse", "b"), // 6s gap → split
        ];
        entries.sort_by_key(|s| std::cmp::Reverse(s.session_start_utc));

        let merged = super::collapse_adjacent_chunks(entries);
        assert_eq!(merged.len(), 2);
    }

    #[test]
    fn collapse_singleton_unchanged() {
        let entries = vec![mk(1000, 1060, 100, "Muse", "solo")];
        let merged = super::collapse_adjacent_chunks(entries);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].chunk_count, 1);
        assert!(merged[0].chunks.is_none(), "singleton has no chunks list");
    }

    #[test]
    fn collapse_empty_input() {
        let merged = super::collapse_adjacent_chunks(vec![]);
        assert!(merged.is_empty());
    }

    /// Calling collapse twice must not flip the `chunks` ordering.
    /// Important because `list_sessions_for_local_day` re-collapses the
    /// merged result of `list_sessions_for_day` to handle UTC-midnight
    /// crossings.
    #[test]
    fn collapse_is_idempotent_for_chunks_order() {
        let mut entries: Vec<super::SessionEntry> = (0..10)
            .map(|i| {
                let start = 1_700_000_000 + i as u64 * 60;
                mk(start, start + 60, 1000, "Muse", &format!("p{i}"))
            })
            .collect();
        entries.sort_by_key(|s| std::cmp::Reverse(s.session_start_utc));

        let pass1 = super::collapse_adjacent_chunks(entries);
        let pass1_chunks = pass1[0].chunks.clone().unwrap();

        let pass2 = super::collapse_adjacent_chunks(pass1);
        let pass2_chunks = pass2[0].chunks.clone().unwrap();

        assert_eq!(pass1_chunks, pass2_chunks, "second collapse must not reorder");
        assert_eq!(pass1_chunks.first().unwrap(), "p0", "oldest first");
        assert_eq!(pass1_chunks.last().unwrap(), "p9", "newest last");
        assert_eq!(pass2[0].chunk_count, 10, "chunk_count preserved through re-collapse");
    }
}
