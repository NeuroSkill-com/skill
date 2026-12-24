// SPDX-License-Identifier: GPL-3.0-only
//! Daemon history routes — list/delete sessions, stats.

use axum::{
    extract::State,
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};

use crate::state::AppState;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub csv_path: String,
    pub session_start_utc: Option<u64>,
    pub session_end_utc: Option<u64>,
    pub device_name: Option<String>,
    pub total_samples: Option<u64>,
    // Fields expected by compare page (EmbeddingSession shape)
    pub start_utc: Option<u64>,
    pub end_utc: Option<u64>,
    pub n_epochs: Option<u64>,
    pub day: Option<String>,
    /// Its epochs with an EEG embedding (searchable; none when the EEG model
    /// was not running as it recorded).
    #[serde(default)]
    pub embedded: u64,
}

/// How many epochs with an embedding each recording (start, end, unix
/// seconds) of a day's folder has: the day's store opened once.
fn embedded_counts(dir: &std::path::Path, ranges: &[(u64, u64)]) -> Vec<u64> {
    let Some(conn) = skill_data::eeg_store::open_existing(dir) else {
        return vec![0; ranges.len()];
    };
    ranges
        .iter()
        .map(|&(start, end)| {
            conn.query_row(
                "SELECT count(*) FROM embeddings \
                 WHERE unix_ms BETWEEN ?1 AND ?2 AND octet_length(eeg_embedding) >= 4",
                skill_data::duck::params![start as i64 * 1000, end as i64 * 1000 + 999],
                |row| row.get::<_, i64>(0),
            )
            .map_or(0, |n| n.max(0) as u64)
        })
        .collect()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteSessionRequest {
    pub csv_path: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindSessionRequest {
    pub timestamp_unix: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyRecordingMinsRequest {
    pub days: Option<u32>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/history/sessions", get(list_sessions).post(sessions_post))
        .route("/history/sessions/delete", post(delete_session))
        .route("/history/stats", get(history_stats))
        .route("/history/find-session", post(find_session))
        .route("/history/daily-recording-mins", post(daily_recording_mins))
        .route("/history/export/bids/preview", post(bids_export_preview))
        .route("/history/export/bids", post(bids_export))
        .route("/history/export/edf", post(edf_export))
        .route("/history/export/cancel", post(export_cancel))
        .route("/history/raw", post(raw_window))
}

/// POST /history/export/bids/preview — recordings a BIDS export with these
/// options would include (range clipping, no files written).
async fn bids_export_preview(
    State(state): State<AppState>,
    Json(opts): Json<skill_bids::ExportOptions>,
) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let items = tokio::task::spawn_blocking(move || skill_bids::preview(&skill_dir, &opts))
        .await
        .unwrap_or_default();
    Json(serde_json::json!({ "recordings": items }))
}

/// One export at a time: it is disk- and CPU-heavy and writes a whole tree.
static BIDS_EXPORT_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// POST /history/export/bids — write a BIDS-EEG dataset for the requested
/// range. Progress is broadcast as `bids-export-progress` events; the reply
/// is the export summary (output folder, runs, skipped, validation).
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawWindowRequest {
    csv_path: String,
    /// From (unix seconds; default: the recording's start).
    from_utc: Option<f64>,
    /// How long (seconds, at most 30).
    seconds: Option<f64>,
    /// With all the recording's labels too (default): asked once, not with
    /// every window (ten a second, playing).
    all_labels: Option<bool>,
}

/// A recording's samples over a window, a column a channel: what its raw
/// signal is drawn from (Raw Signal, looking back at a recording).
async fn raw_window(State(state): State<AppState>, Json(req): Json<RawWindowRequest>) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let read = tokio::task::spawn_blocking(move || -> anyhow::Result<serde_json::Value> {
        // (only a recording under the data folder)
        let canonical = std::path::Path::new(&req.csv_path).canonicalize()?;
        anyhow::ensure!(canonical.starts_with(&skill_dir), "not a recording here");
        let rec = skill_bids::source::discover(&skill_dir, None, None, std::slice::from_ref(&req.csv_path))
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("no such recording"))?;
        let seconds = req.seconds.unwrap_or(10.0).clamp(1.0, 30.0);
        // (a window asked from before the recording began: what of it there is)
        let asked = req.from_utc.unwrap_or(rec.start_utc);
        let from = asked.max(rec.start_utc);
        let mut data: Vec<Vec<f32>> = vec![vec![]; rec.channel_names.len()];
        // (when the first sample read was: the window may start before the
        // recording's samples do)
        let mut first: Option<f64> = None;
        // (and the last: how fast the samples came, by the clock)
        let mut last: Option<f64> = None;
        skill_bids::source::read_eeg(&rec, Some(from), Some(asked + seconds), |at, frame| {
            first.get_or_insert(at);
            last = Some(at);
            for (col, v) in data.iter_mut().zip(frame) {
                col.push(*v);
            }
            Ok(())
        })?;
        // (the labels in the window: lines where they were)
        let labels: Vec<serde_json::Value> = labels_between(&skill_dir, Some(from), Some(asked + seconds))
            .into_iter()
            .map(|l| serde_json::json!({ "at": l.start_utc, "text": l.text }))
            .collect();
        // (and all of the recording's, to go to, if asked)
        let all: Option<Vec<serde_json::Value>> = req.all_labels.unwrap_or(true).then(|| {
            labels_between(&skill_dir, Some(rec.start_utc), rec.end_utc.or(Some(f64::MAX)))
                .into_iter()
                .map(|l| serde_json::json!({ "at": l.start_utc, "text": l.text }))
                .collect()
        });
        let mut out = serde_json::json!({
            "ok": true,
            "labels": labels,
            "rate": rec.sample_rate,
            "channels": rec.channel_names,
            "startUtc": rec.start_utc,
            "endUtc": rec.end_utc,
            "fromUtc": asked,
            "firstUtc": first,
            "lastUtc": last,
            "data": data,
        });
        if let Some(all) = all {
            out["allLabels"] = serde_json::json!(all);
        }
        Ok(out)
    })
    .await;
    match read {
        Ok(Ok(v)) => Json(v),
        Ok(Err(e)) => Json(serde_json::json!({ "ok": false, "error": format!("{e:#}") })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
    }
}

/// An export's error in the app's language where it is one of those known
/// (cancelled stays as it is: the app words that itself), else as it came.
fn export_error(e: &anyhow::Error) -> String {
    let said = format!("{e:#}");
    if said == skill_bids::CANCELLED {
        return said;
    }
    if said.starts_with("none of those recordings were found") {
        return skill_i18n::t("export.err.notFound");
    }
    if let Some(why) = said.strip_prefix("nothing exported: ") {
        return skill_i18n::tf("export.err.nothing", &[("why", why)]);
    }
    said
}

/// Set to stop the export under way (BIDS or EDF); cleared as one starts.
fn export_cancel_flag() -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    static FLAG: std::sync::OnceLock<std::sync::Arc<std::sync::atomic::AtomicBool>> = std::sync::OnceLock::new();
    FLAG.get_or_init(Default::default).clone()
}

/// Stops the export under way; it ends with "export cancelled" and leaves
/// nothing behind.
async fn export_cancel() -> Json<serde_json::Value> {
    export_cancel_flag().store(true, std::sync::atomic::Ordering::SeqCst);
    Json(serde_json::json!({ "ok": true }))
}

/// `progress` as an event of `kind` (`bids-export-progress`, …).
fn progress_event(kind: &str, p: &skill_bids::ExportProgress) -> skill_daemon_common::EventEnvelope {
    skill_daemon_common::EventEnvelope {
        r#type: kind.into(),
        ts_unix_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
        correlation_id: None,
        payload: serde_json::to_value(p).unwrap_or_default(),
    }
}

/// The user's labels from `start` to `end` (unix seconds; open ends: all).
fn labels_between(skill_dir: &std::path::Path, start: Option<f64>, end: Option<f64>) -> Vec<skill_bids::LabelEvent> {
    skill_data::label_store::LabelStore::open(skill_dir)
        .map(|store| {
            let from = start.map_or(0, |t| t.max(0.0) as u64);
            let to = end.map_or(u64::MAX >> 1, |t| t.max(0.0).ceil() as u64);
            store
                .query_range(from, to)
                .into_iter()
                .map(|l| skill_bids::LabelEvent {
                    start_utc: l.eeg_start as f64,
                    end_utc: l.eeg_end as f64,
                    text: l.text,
                    context: l.context,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Recordings as EDF files, one each (see `skill_bids::edf`), its progress
/// as `edf-export-progress` events.
async fn edf_export(
    State(state): State<AppState>,
    Json(mut opts): Json<skill_bids::EdfOptions>,
) -> Json<serde_json::Value> {
    use std::sync::atomic::Ordering;
    if BIDS_EXPORT_RUNNING.swap(true, Ordering::SeqCst) {
        return Json(serde_json::json!({ "ok": false, "error": skill_i18n::t("export.err.busy") }));
    }
    let cancel = export_cancel_flag();
    cancel.store(false, Ordering::SeqCst);
    opts.cancel = Some(cancel);
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let events_tx = state.events_tx.clone();
    let result = tokio::task::spawn_blocking(move || {
        // (the labels go in as EDF+ annotations)
        opts.labels = labels_between(&skill_dir, None, None);
        skill_bids::export_edf(&skill_dir, &opts, &mut |p| {
            let _ = events_tx.send(progress_event("edf-export-progress", &p));
        })
    })
    .await;
    BIDS_EXPORT_RUNNING.store(false, Ordering::SeqCst);
    match result {
        Ok(Ok(summary)) => Json(serde_json::json!({ "ok": true, "summary": summary })),
        Ok(Err(e)) => Json(serde_json::json!({ "ok": false, "error": export_error(&e) })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": format!("export task failed: {e}") })),
    }
}

async fn bids_export(
    State(state): State<AppState>,
    Json(mut opts): Json<skill_bids::ExportOptions>,
) -> Json<serde_json::Value> {
    use std::sync::atomic::Ordering;
    if BIDS_EXPORT_RUNNING.swap(true, Ordering::SeqCst) {
        return Json(serde_json::json!({ "ok": false, "error": skill_i18n::t("export.err.busy") }));
    }
    let cancel = export_cancel_flag();
    cancel.store(false, Ordering::SeqCst);
    opts.cancel = Some(cancel);
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let events_tx = state.events_tx.clone();
    let result = tokio::task::spawn_blocking(move || {
        let labels = labels_between(&skill_dir, opts.start_utc, opts.end_utc);
        skill_bids::export(&skill_dir, &opts, &labels, &mut |p| {
            let _ = events_tx.send(progress_event("bids-export-progress", &p));
        })
    })
    .await;
    BIDS_EXPORT_RUNNING.store(false, Ordering::SeqCst);
    match result {
        Ok(Ok(summary)) => Json(serde_json::json!({ "ok": true, "summary": summary })),
        Ok(Err(e)) => Json(serde_json::json!({ "ok": false, "error": export_error(&e) })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": format!("export task failed: {e}") })),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionsPostRequest {
    pub tz_offset_secs: Option<i64>,
    pub local_key: Option<String>,
}

/// POST /history/sessions — dispatches to list_local_session_days or list_sessions_for_local_day
async fn sessions_post(State(state): State<AppState>, Json(req): Json<SessionsPostRequest>) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let tz = req.tz_offset_secs.unwrap_or(0);

    if let Some(local_key) = req.local_key {
        // list_sessions_for_local_day
        let sessions = tokio::task::spawn_blocking(move || {
            // (with each recording's labels: History shows them in its day)
            let labels = skill_data::label_store::LabelStore::open(&skill_dir);
            let list = skill_history::list_sessions_for_local_day(&local_key, tz, &skill_dir, labels.as_ref());
            let mut v = serde_json::to_value(list).unwrap_or_default();
            // …and how each went, at a glance (what tells a day's recordings apart).
            for s in v.as_array_mut().into_iter().flatten() {
                if let Some(summary) = recording_summary(&skill_dir, s) {
                    s["summary"] = summary;
                }
            }
            v
        })
        .await
        .unwrap_or_default();
        Json(sessions)
    } else {
        // list_local_session_days
        let days = tokio::task::spawn_blocking(move || skill_history::list_local_session_days(&skill_dir, tz))
            .await
            .unwrap_or_default();
        Json(serde_json::to_value(days).unwrap_or_default())
    }
}

/// A finished recording's mean scores (engagement, relaxation, mood) and how
/// many epochs they come from; kept per file (its path, end and size), so a
/// day is read once. `None` while it records, or without EEG.
fn recording_summary(skill_dir: &std::path::Path, s: &serde_json::Value) -> Option<serde_json::Value> {
    type Key = (String, u64, u64);
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<Key, serde_json::Value>>> =
        std::sync::OnceLock::new();
    if s["in_progress"].as_bool() == Some(true) {
        return None;
    }
    let (start, end) = (s["session_start_utc"].as_u64()?, s["session_end_utc"].as_u64()?);
    let key = (
        s["csv_path"].as_str().unwrap_or("").to_string(),
        end,
        s["file_size_bytes"].as_u64().unwrap_or(0),
    );
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().ok().and_then(|c| c.get(&key).cloned()) {
        return (!hit.is_null()).then_some(hit);
    }
    let m = skill_history::get_session_metrics(skill_dir, start, end);
    let summary = if m.n_epochs == 0 {
        serde_json::Value::Null
    } else {
        serde_json::json!({
            "n_epochs": m.n_epochs,
            "engagement": m.engagement,
            "relaxation": m.relaxation,
            "mood": m.mood,
        })
    };
    if let Ok(mut c) = cache.lock() {
        if c.len() > 5000 {
            c.clear();
        }
        c.insert(key, summary.clone());
    }
    (!summary.is_null()).then_some(summary)
}

async fn list_sessions(State(state): State<AppState>) -> Json<Vec<SessionSummary>> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let sessions = tokio::task::spawn_blocking(move || {
        let list = skill_history::list_all_sessions(&skill_dir, None);
        // Each day's recordings' embedded epochs, a store opened per day.
        let mut by_dir: std::collections::BTreeMap<std::path::PathBuf, Vec<usize>> = Default::default();
        for (i, s) in list.iter().enumerate() {
            if let Some(dir) = std::path::Path::new(&s.csv_path).parent() {
                by_dir.entry(dir.to_path_buf()).or_default().push(i);
            }
        }
        let mut embedded = vec![0u64; list.len()];
        for (dir, at) in by_dir {
            let ranges: Vec<(u64, u64)> = at
                .iter()
                .map(|&i| {
                    (
                        list[i].session_start_utc.unwrap_or(0),
                        list[i].session_end_utc.unwrap_or(0),
                    )
                })
                .collect();
            for (&i, n) in at.iter().zip(embedded_counts(&dir, &ranges)) {
                embedded[i] = n;
            }
        }
        (list, embedded)
    })
    .await
    .unwrap_or_default();
    let (sessions, embedded) = sessions;

    // Also load embedding sessions for compare page compatibility
    let skill_dir2 = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let emb_sessions = tokio::task::spawn_blocking(move || skill_history::list_embedding_sessions(&skill_dir2))
        .await
        .unwrap_or_default();

    // Build a lookup from (start_utc) → EmbeddingSession for enrichment
    let emb_map: std::collections::HashMap<u64, _> = emb_sessions.into_iter().map(|e| (e.start_utc, e)).collect();

    Json(
        sessions
            .into_iter()
            .zip(embedded)
            .map(|(s, embedded)| {
                let emb = s.session_start_utc.and_then(|st| emb_map.get(&st));
                SessionSummary {
                    start_utc: s.session_start_utc,
                    end_utc: s.session_end_utc,
                    n_epochs: emb.map(|e| e.n_epochs),
                    day: emb.map(|e| e.day.clone()),
                    csv_path: s.csv_path,
                    session_start_utc: s.session_start_utc,
                    session_end_utc: s.session_end_utc,
                    device_name: s.device_name,
                    total_samples: s.total_samples,
                    embedded,
                }
            })
            .collect(),
    )
}

async fn delete_session(
    State(state): State<AppState>,
    Json(req): Json<DeleteSessionRequest>,
) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let csv_path = req.csv_path.clone();
    let ok = tokio::task::spawn_blocking(move || {
        // Validate the path is within skill_dir to prevent path traversal.
        let canonical = std::path::Path::new(&csv_path).canonicalize().unwrap_or_default();
        if !canonical.starts_with(&skill_dir) {
            return false;
        }
        skill_history::delete_session(&csv_path).is_ok()
    })
    .await
    .unwrap_or(false);
    Json(serde_json::json!({ "ok": ok }))
}

async fn history_stats(State(state): State<AppState>) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let stats = tokio::task::spawn_blocking(move || skill_history::get_history_stats(&skill_dir))
        .await
        .unwrap_or(skill_history::HistoryStats {
            total_sessions: 0,
            total_secs: 0,
            this_week_secs: 0,
            last_week_secs: 0,
        });
    Json(serde_json::to_value(stats).unwrap_or_default())
}

async fn find_session(State(state): State<AppState>, Json(req): Json<FindSessionRequest>) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let found = tokio::task::spawn_blocking(move || {
        skill_history::find_session_csv_for_timestamp(&skill_dir, req.timestamp_unix)
    })
    .await
    .unwrap_or(None);
    Json(serde_json::json!({"csv_path": found}))
}

async fn daily_recording_mins(
    State(state): State<AppState>,
    Json(req): Json<DailyRecordingMinsRequest>,
) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let days = req.days;
    let out = tokio::task::spawn_blocking(move || {
        let n = days.unwrap_or(30).min(365) as i64;
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;

        fn unix_to_ymd(ts: u64) -> (u32, u32, u32) {
            let days = ts / 86400;
            let z = days + 719468;
            let era = z / 146097;
            let doe = z - era * 146097;
            let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
            let y = yoe + era * 400;
            let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
            let mp = (5 * doy + 2) / 153;
            let d = doy - (153 * mp + 2) / 5 + 1;
            let m = if mp < 10 { mp + 3 } else { mp - 9 };
            let y = if m <= 2 { y + 1 } else { y };
            (y as u32, m as u32, d as u32)
        }

        let mut results: Vec<(String, u32)> = (0..n)
            .map(|i| {
                let day_secs = now_secs - i * 86400;
                let (y, mo, d) = unix_to_ymd(day_secs as u64);
                (format!("{y:04}{mo:02}{d:02}"), 0u32)
            })
            .collect();

        for (dir_date, total) in &mut results {
            let dir = skill_dir.join(dir_date.as_str());
            if !dir.is_dir() {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.filter_map(std::result::Result::ok) {
                let p = entry.path();
                let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if !((fname.starts_with("exg_") || fname.starts_with("muse_")) && fname.ends_with(".json")) {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&p) else {
                    continue;
                };
                let Ok(meta) = serde_json::from_str::<serde_json::Value>(&text) else {
                    continue;
                };
                let start = meta["session_start_utc"].as_u64().unwrap_or(0);
                let end = meta["session_end_utc"].as_u64().unwrap_or(start);
                *total += (end.saturating_sub(start) / 60) as u32;
            }
        }

        results.reverse();
        results
            .into_iter()
            .map(|(d, m)| serde_json::json!({"day": format!("{}-{}-{}", &d[0..4], &d[4..6], &d[6..8]), "minutes": m}))
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    Json(serde_json::Value::Array(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[tokio::test]
    async fn list_sessions_empty_dir_returns_empty() {
        let td = TempDir::new().unwrap();
        let state = AppState::new_for_tests("t".into(), td.path().to_path_buf());
        let Json(rows) = list_sessions(State(state)).await;
        assert!(rows.is_empty());
    }

    #[tokio::test]
    async fn daily_recording_mins_respects_days_and_shape() {
        let td = TempDir::new().unwrap();
        let state = AppState::new_for_tests("t".into(), td.path().to_path_buf());

        let Json(v) = daily_recording_mins(State(state), Json(DailyRecordingMinsRequest { days: Some(3) })).await;

        let arr = v.as_array().cloned().unwrap_or_default();
        assert_eq!(arr.len(), 3);
        for row in arr {
            assert!(row.get("day").and_then(|d| d.as_str()).unwrap_or("").len() >= 10);
            assert!(row.get("minutes").and_then(|m| m.as_u64()).is_some());
        }
    }

    /// A recording of 20 s at 256 Hz, from `t0`, under a day folder.
    fn twenty_seconds(dir: &std::path::Path, t0: f64) -> String {
        let day = dir.join("20261026");
        std::fs::create_dir_all(&day).unwrap();
        let eeg = day.join(format!("exg_{}.csv", t0 as u64));
        let mut csv = String::from("timestamp_s,TP9,AF7\n");
        for k in 0..20 * 256 {
            csv.push_str(&format!("{:.6},{k},{}\n", t0 + f64::from(k) / 256.0, -k));
        }
        std::fs::write(&eeg, csv).unwrap();
        let sidecar = serde_json::json!({
            "channel_names": ["TP9", "AF7"],
            "csv_file": eeg.file_name().unwrap().to_str(),
            "device_kind": "muse",
            "device_name": "MuseS-test",
            "sample_rate_hz": 256.0,
            "session_start_utc": t0 as u64,
            "session_end_utc": (t0 + 20.0) as u64,
        });
        std::fs::write(eeg.with_extension("json"), sidecar.to_string()).unwrap();
        eeg.to_string_lossy().into_owned()
    }

    /// A window says when its first and last samples were (`firstUtc`,
    /// `lastUtc`) and the start asked for (`fromUtc`): one asked from before
    /// the recording began has what of it there is, one past its end
    /// nothing.
    #[tokio::test]
    async fn a_raw_window_says_where_its_samples_begin() {
        let td = TempDir::new().unwrap();
        // (the folder as the route checks it: resolved)
        let dir = td.path().canonicalize().unwrap();
        let t0 = 1_793_008_760.0;
        let path = twenty_seconds(&dir, t0);
        let state = AppState::new_for_tests("t".into(), dir.clone());
        let ask = |from: f64| {
            let state = state.clone();
            let path = path.clone();
            async move {
                let req = RawWindowRequest {
                    csv_path: path,
                    from_utc: Some(from),
                    seconds: Some(5.0),
                    all_labels: None,
                };
                raw_window(State(state), Json(req)).await.0
            }
        };
        let inside = ask(t0 + 4.0).await;
        assert_eq!(inside["ok"], true, "{inside}");
        assert_eq!(inside["fromUtc"], t0 + 4.0);
        assert!(
            (inside["firstUtc"].as_f64().unwrap() - (t0 + 4.0)).abs() < 0.01,
            "{}",
            inside["firstUtc"]
        );
        let n = |v: &serde_json::Value| v["data"][0].as_array().map_or(0, Vec::len);
        assert!((5 * 256 - 2..=5 * 256 + 1).contains(&n(&inside)), "{}", n(&inside));
        // (and its last: the samples' pace by the clock)
        let span = inside["lastUtc"].as_f64().unwrap() - inside["firstUtc"].as_f64().unwrap();
        assert!(((n(&inside) - 1) as f64 / span - 256.0).abs() < 1.0, "{span}");

        let before = ask(t0 - 2.0).await;
        assert_eq!(before["fromUtc"], t0 - 2.0, "the start asked for");
        assert!((before["firstUtc"].as_f64().unwrap() - t0).abs() < 0.01);
        assert!(
            (3 * 256 - 2..=3 * 256 + 1).contains(&n(&before)),
            "three seconds of it: {}",
            n(&before)
        );

        assert!(inside["allLabels"].is_array(), "all its labels, by default");
        // (asked without them: a window alone)
        let req = RawWindowRequest {
            csv_path: path.clone(),
            from_utc: Some(t0 + 4.0),
            seconds: Some(5.0),
            all_labels: Some(false),
        };
        let bare = raw_window(State(state.clone()), Json(req)).await.0;
        assert_eq!(bare["ok"], true);
        assert!(bare.get("allLabels").is_none() && bare["data"][0].is_array(), "{bare}");

        let after = ask(t0 + 30.0).await;
        assert_eq!(after["ok"], true);
        assert!(after["firstUtc"].is_null() && after["lastUtc"].is_null());
        assert_eq!(n(&after), 0);
    }
}
