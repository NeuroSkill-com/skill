// SPDX-License-Identifier: GPL-3.0-only
//! Everything a search looks in, laid out in 3D: `POST /v1/analysis/umap-all/stream`.
//!
//! In one space: each kind (labels' text, screenshots, the body's signals,
//! the brain's EEG) is brought to the same few dimensions by its own
//! principal components (each at unit spread), then turned onto the EEG's
//! space by the orthogonal map that best carries its points onto the EEG
//! epochs of the same moments ([`skill_commands::align`]); one UMAP lays
//! them all out, so the same moment in different kinds lands together. A
//! kind with too few moments shared with the EEG is left out (said why).
//! Without enough EEG, each kind is laid out on its own instead (the app
//! sets those side by side). Each point says whether the search found it
//! (`hit`) and when it was (`t0`, `t1`).
//!
//! The body has no embedding model: its vectors are each epoch's body
//! readings (heart rate, its variability, breathing, oxygen, stress), each
//! scaled to its spread, those that never change left out.

use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::Json;
use futures::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_stream::StreamExt as _;

use crate::state::AppState;

/// The most points a kind is laid out with (evenly spaced; the hits always):
/// UMAP's time grows with them, and a few thousand show the shape.
const MOST: usize = 1500;

/// Fewer than this and a layout says nothing.
const LEAST: usize = 12;

/// The body readings an epoch's metrics may carry.
const BODY: [&str; 8] = [
    "hr",
    "rmssd",
    "sdnn",
    "pnn50",
    "stress_index",
    "respiratory_rate",
    "spo2_estimate",
    "lf_hf_ratio",
];

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct UmapAllRequest {
    /// The stretch searched (unix seconds): its EEG and body epochs.
    start_utc: u64,
    end_utc: u64,
    /// What the search found: the brain's moments (unix seconds), labels
    /// (ids), screenshots (unix seconds), the body's stretches (start, end).
    eeg_found: Vec<i64>,
    label_hits: Vec<i64>,
    image_hits: Vec<i64>,
    body_hits: Vec<(f64, f64)>,
}

/// One kind's vectors: (vector, found by the search, when: from, to in unix
/// seconds, the same for a moment; a label's its stretch). The time is what
/// lines the kinds up with each other.
type Rows = Vec<(Vec<f64>, bool, (f64, f64), Info)>;

/// What a point is, to say when it is hovered: a label's text, a
/// screenshot's app and window and its file (for its thumbnail).
#[derive(Debug, Clone, Default)]
struct Info {
    label: String,
    file: String,
}

/// The most clusters the EEG is split into.
const MOST_CLUSTERS: usize = 8;

/// What reads one kind's vectors.
type Gather<'a> = Box<dyn Fn() -> Rows + Send + Sync + 'a>;

/// The dimensions every kind is brought to before they are aligned.
const SHARED_DIMS: usize = 12;

/// Fewer moments shared with the EEG than this and a kind is not aligned
/// (twice the dimensions: a rotation from fewer says little).
const LEAST_PAIRS: usize = 2 * SHARED_DIMS;

/// How far (seconds) from a point's time its EEG epoch may be.
const PAIR_SLACK: f64 = 5.0;

pub(crate) async fn umap_all_stream(
    State(state): State<AppState>,
    Json(req): Json<UmapAllRequest>,
) -> Sse<impl Stream<Item = Result<Event, std::convert::Infallible>>> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let (tx, rx) = tokio::sync::mpsc::channel::<Event>(8);
    tokio::task::spawn_blocking(move || {
        let req = &req;
        let skill_dir = &skill_dir;
        // Every kind's vectors, read at once (each on a thread of its own).
        let kinds: [(&'static str, Gather); 4] = [
            ("text", Box::new(|| text_rows(skill_dir, &req.label_hits))),
            ("images", Box::new(|| image_rows(skill_dir, &req.image_hits))),
            ("body", Box::new(|| body_rows(skill_dir, req))),
            ("eeg", Box::new(|| eeg_rows(skill_dir, req))),
        ];
        let read: Vec<(&'static str, Rows)> = std::thread::scope(|scope| {
            let handles: Vec<_> = kinds
                .iter()
                .map(|(kind, rows)| (*kind, scope.spawn(|| thin(rows()))))
                .collect();
            handles
                .into_iter()
                .map(|(k, h)| (k, h.join().unwrap_or_default()))
                .collect()
        });
        if tx.is_closed() {
            return;
        }
        let send = |event: Value| {
            let data = serde_json::to_string(&event).unwrap_or_default();
            // (gone: the app left Find, or searched again)
            let _ = tx.blocking_send(Event::default().data(data));
        };
        let eeg_n = read.iter().find(|(k, _)| *k == "eeg").map_or(0, |(_, r)| r.len());
        if eeg_n >= LEAST {
            for event in aligned(skill_dir, read) {
                send(event);
            }
            return;
        }
        // Too little EEG to align to: each kind on its own, side by side.
        std::thread::scope(|scope| {
            for (kind, rows) in read {
                let send = &send;
                scope.spawn(move || send(layout(skill_dir, kind, rows)));
            }
        });
    });
    let stream = tokio_stream::wrappers::ReceiverStream::new(rx).map(Ok);
    Sse::new(stream).keep_alive(axum::response::sse::KeepAlive::new().interval(std::time::Duration::from_secs(15)))
}

/// Every kind in one space (see the module's head), laid out by one UMAP:
/// an event a kind, its points marked `shared`, or why it has none.
fn aligned(skill_dir: &std::path::Path, read: Vec<(&'static str, Rows)>) -> Vec<Value> {
    use skill_commands::align::{apply, procrustes, Pca};
    let started = std::time::Instant::now();
    let Some((_, eeg)) = read.iter().find(|(k, _)| *k == "eeg") else {
        return vec![];
    };
    let eeg_vecs: Vec<Vec<f64>> = eeg.iter().map(|r| r.0.clone()).collect();
    let Some(eeg_pca) = Pca::fit(&eeg_vecs, SHARED_DIMS) else {
        return vec![];
    };
    let mut near = EegNear::new(skill_dir);
    let mut out = vec![];
    // Each kind's points in the shared space: (kind, coords, hit, time).
    type Placed = (&'static str, Vec<f64>, bool, (f64, f64), Info);
    let mut placed: Vec<Placed> = vec![];
    let mut pairs_of: std::collections::HashMap<&str, usize> = Default::default();
    for (kind, rows) in &read {
        if rows.len() < LEAST {
            out.push(json!({ "kind": kind, "points": [], "n": rows.len(), "reason": "too_few" }));
            continue;
        }
        if *kind == "eeg" {
            for r in rows {
                placed.push((kind, eeg_pca.project(&r.0), r.1, r.2, r.3.clone()));
            }
            continue;
        }
        let vecs: Vec<Vec<f64>> = rows.iter().map(|r| r.0.clone()).collect();
        let Some(pca) = Pca::fit(&vecs, SHARED_DIMS) else {
            out.push(json!({ "kind": kind, "points": [], "reason": "too_few" }));
            continue;
        };
        // Its points beside the EEG epochs of the same moments.
        let (mut x, mut y) = (vec![], vec![]);
        for r in rows {
            if let Some(e) = near.at(r.2) {
                x.push(pca.project(&r.0));
                y.push(eeg_pca.project(&e));
            }
        }
        pairs_of.insert(kind, x.len());
        let turn = (x.len() >= LEAST_PAIRS).then(|| procrustes(&x, &y)).flatten();
        let Some(turn) = turn else {
            out.push(json!({ "kind": kind, "points": [], "reason": format!("unaligned: {}", x.len()) }));
            continue;
        };
        for r in rows {
            placed.push((kind, apply(&turn, &pca.project(&r.0)), r.1, r.2, r.3.clone()));
        }
    }
    let data: Vec<Vec<f64>> = placed.iter().map(|p| p.1.clone()).collect();
    // The EEG's clusters (in the shared space), and every point's: the
    // cluster of the EEG centre it is nearest.
    let eeg_points: Vec<Vec<f64>> = placed.iter().filter(|p| p.0 == "eeg").map(|p| p.1.clone()).collect();
    let (_, centres) = skill_commands::align::clusters(&eeg_points, MOST_CLUSTERS);
    let cluster: Vec<Option<usize>> = data
        .iter()
        .map(|v| (!centres.is_empty()).then(|| skill_commands::align::nearest(&centres, v)))
        .collect();
    match skill_router::umap_fit(skill_dir, data, None) {
        Ok((xyz, backend)) => {
            let ms = started.elapsed().as_millis() as u64;
            for (kind, _) in &read {
                let points: Vec<Value> = placed
                    .iter()
                    .zip(&xyz)
                    .zip(&cluster)
                    .filter(|((p, _), _)| p.0 == *kind)
                    .map(|((p, q), c)| {
                        json!({
                            "x": q[0], "y": q[1], "z": q[2], "hit": p.2, "t0": p.3 .0, "t1": p.3 .1,
                            "label": p.4.label, "file": p.4.file, "cluster": c,
                        })
                    })
                    .collect();
                if points.is_empty() {
                    continue;
                }
                let hits = points.iter().filter(|p| p["hit"] == true).count();
                out.push(json!({
                    "kind": kind, "points": points, "n": points.len(), "hits": hits, "shared": true,
                    "pairs": pairs_of.get(kind).copied(), "backend": backend, "elapsed_ms": ms,
                }));
            }
        }
        Err(e) => out.push(json!({ "kind": "eeg", "points": [], "reason": e.to_string() })),
    }
    out
}

/// The EEG embedding nearest a time (within its stretch, or [`PAIR_SLACK`]
/// of it), from the day stores (each opened once).
struct EegNear<'a> {
    skill_dir: &'a std::path::Path,
    stores: std::collections::HashMap<std::path::PathBuf, Option<skill_data::duck::Conn>>,
}

impl<'a> EegNear<'a> {
    fn new(skill_dir: &'a std::path::Path) -> Self {
        Self {
            skill_dir,
            stores: Default::default(),
        }
    }

    fn at(&mut self, (t0, t1): (f64, f64)) -> Option<Vec<f64>> {
        if !t0.is_finite() || t0 <= 0.0 {
            return None;
        }
        let mid = (t0 + t1.max(t0)) / 2.0;
        let dir = day_dirs(self.skill_dir, mid as u64, mid as u64).pop()?;
        let conn = self
            .stores
            .entry(dir.clone())
            .or_insert_with(|| skill_data::eeg_store::open_existing(&dir))
            .as_ref()?;
        let (from, to) = (
            ((t0 - PAIR_SLACK) * 1000.0) as i64,
            ((t1.max(t0) + PAIR_SLACK) * 1000.0) as i64,
        );
        conn.query_row(
            "SELECT eeg_embedding FROM embeddings \
             WHERE unix_ms BETWEEN ?1 AND ?2 AND octet_length(eeg_embedding) >= 4 \
             ORDER BY abs(unix_ms - ?3) LIMIT 1",
            skill_data::duck::params![from, to, (mid * 1000.0) as i64],
            |row| row.get::<_, Vec<u8>>(0),
        )
        .ok()
        .map(|b| f64s(&b))
    }
}

/// A kind laid out: its points (x, y, z, hit), or why there are none.
fn layout(skill_dir: &std::path::Path, kind: &str, rows: Rows) -> Value {
    let rows = thin(rows);
    let hits = rows.iter().filter(|r| r.1).count();
    if rows.len() < LEAST {
        return json!({ "kind": kind, "points": [], "n": rows.len(), "reason": "too_few" });
    }
    let started = std::time::Instant::now();
    // (each row's found and time, apart from its vector)
    type Meta = (bool, (f64, f64), Info);
    let (meta, data): (Vec<Meta>, Vec<Vec<f64>>) = rows.into_iter().map(|(v, h, t, i)| ((h, t, i), v)).unzip();
    match skill_router::umap_fit(skill_dir, data, None) {
        Ok((xyz, backend)) => {
            let points: Vec<Value> = xyz
                .iter()
                .zip(&meta)
                .map(|(p, (h, (t0, t1), i))| {
                    json!({ "x": p[0], "y": p[1], "z": p[2], "hit": h, "t0": t0, "t1": t1, "label": i.label, "file": i.file })
                })
                .collect();
            json!({
                "kind": kind, "points": points, "n": points.len(), "hits": hits,
                "backend": backend, "elapsed_ms": started.elapsed().as_millis() as u64,
            })
        }
        Err(e) => json!({ "kind": kind, "points": [], "reason": e.to_string() }),
    }
}

/// At most [`MOST`] rows: every hit, the rest evenly spaced; only rows of
/// the commonest length (one model's vectors).
fn thin(rows: Rows) -> Rows {
    let mut lengths: std::collections::HashMap<usize, usize> = Default::default();
    for r in &rows {
        *lengths.entry(r.0.len()).or_default() += 1;
    }
    let Some((&dim, _)) = lengths.iter().filter(|(d, _)| **d > 0).max_by_key(|(_, n)| **n) else {
        return vec![];
    };
    let (hits, rest): (Rows, Rows) = rows.into_iter().filter(|r| r.0.len() == dim).partition(|r| r.1);
    let room = MOST.saturating_sub(hits.len()).max(1);
    let step = rest.len().div_ceil(room).max(1);
    hits.into_iter().chain(rest.into_iter().step_by(step)).collect()
}

fn f64s(blob: &[u8]) -> Vec<f64> {
    skill_data::util::blob_to_f32(blob).into_iter().map(f64::from).collect()
}

/// The labels' text embeddings, the newest first; found if the search found them.
fn text_rows(skill_dir: &std::path::Path, hits: &[i64]) -> Rows {
    let Some(conn) = skill_data::label_store::LabelStore::connect(skill_dir) else {
        return vec![];
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT id, eeg_start, eeg_end, text_embedding, text FROM labels \
         WHERE text_embedding IS NOT NULL AND octet_length(text_embedding) >= 4 \
         ORDER BY id DESC LIMIT 20000",
    ) else {
        return vec![];
    };
    stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, Vec<u8>>(3)?,
            row.get::<_, Option<String>>(4)?.unwrap_or_default(),
        ))
    })
    .map(|rows| {
        rows.flatten()
            .map(|(id, a, b, v, text)| {
                let info = Info {
                    label: text,
                    file: String::new(),
                };
                (f64s(&v), hits.contains(&id), (a as f64, b.max(a) as f64), info)
            })
            .collect()
    })
    .unwrap_or_default()
}

/// The screenshots' embeddings; found if the search found them (by time).
fn image_rows(skill_dir: &std::path::Path, hits: &[i64]) -> Rows {
    let Some(store) = skill_data::screenshot_store::ScreenshotStore::open(skill_dir) else {
        return vec![];
    };
    store
        .all_embeddings()
        .into_iter()
        .map(|(id, v)| {
            let ts = store.get_timestamp(id);
            let at = ts.map(|ts| skill_data::util::epoch_ts_to_unix(ts).cast_signed());
            let found = at.is_some_and(|t| hits.contains(&t));
            let t = at.unwrap_or(0) as f64;
            // (its app and window, and its file for a thumbnail)
            let info = ts
                .and_then(|ts| store.find_by_timestamp(ts))
                .map_or_else(Info::default, |r| Info {
                    label: [r.app_name, r.window_title]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" — "),
                    file: r.filename,
                });
            (v.into_iter().map(f64::from).collect(), found, (t, t), info)
        })
        .collect()
}

/// The day folders a stretch (unix seconds) touches.
fn day_dirs(skill_dir: &std::path::Path, start: u64, end: u64) -> Vec<std::path::PathBuf> {
    // (the UTC day, `YYYYMMDD`, a folder is named by: civil from days)
    let day = |t: u64| {
        let z = (t / 86_400) as i64 + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = yoe + era * 400 + i64::from(m <= 2);
        format!("{y:04}{m:02}{d:02}")
    };
    let mut out = vec![];
    let mut t = start - start % 86_400;
    while t <= end {
        out.push(skill_dir.join(day(t)));
        t += 86_400;
    }
    out
}

/// The stretch's EEG embeddings, and the moments the search found in it
/// or elsewhere.
fn eeg_rows(skill_dir: &std::path::Path, req: &UmapAllRequest) -> Rows {
    let mut out = vec![];
    for dir in day_dirs(skill_dir, req.start_utc, req.end_utc) {
        let Some(conn) = skill_data::eeg_store::open_existing(&dir) else {
            continue;
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT unix_ms, eeg_embedding FROM embeddings \
             WHERE unix_ms BETWEEN ?1 AND ?2 AND octet_length(eeg_embedding) >= 4 ORDER BY unix_ms",
        ) else {
            continue;
        };
        let rows = stmt.query_map(
            skill_data::duck::params![req.start_utc as i64 * 1000, req.end_utc as i64 * 1000 + 999],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?)),
        );
        out.extend(rows.into_iter().flatten().flatten().map(|(ms, b)| {
            let t = ms as f64 / 1000.0;
            (f64s(&b), false, (t, t), Info::default())
        }));
    }
    // The moments found, each in its day's store.
    let mut by_dir: std::collections::BTreeMap<std::path::PathBuf, Vec<i64>> = Default::default();
    for &t in &req.eeg_found {
        if let Some(dir) = day_dirs(skill_dir, t.max(0) as u64, t.max(0) as u64).pop() {
            by_dir.entry(dir).or_default().push(t);
        }
    }
    for (dir, times) in by_dir {
        let Some(conn) = skill_data::eeg_store::open_existing(&dir) else {
            continue;
        };
        for t in times {
            let found = conn.query_row(
                "SELECT eeg_embedding FROM embeddings \
                 WHERE unix_ms BETWEEN ?1 AND ?2 AND octet_length(eeg_embedding) >= 4 LIMIT 1",
                skill_data::duck::params![t * 1000, t * 1000 + 999],
                |row| row.get::<_, Vec<u8>>(0),
            );
            if let Ok(b) = found {
                out.push((f64s(&b), true, (t as f64, t as f64), Info::default()));
            }
        }
    }
    out
}

/// Each epoch of the stretch's body readings, scaled to their spread (those
/// that never change left out); found if inside a stretch the search found.
fn body_rows(skill_dir: &std::path::Path, req: &UmapAllRequest) -> Rows {
    let mut epochs: Vec<(f64, [f64; BODY.len()])> = vec![];
    for dir in day_dirs(skill_dir, req.start_utc, req.end_utc) {
        let Some(conn) = skill_data::eeg_store::open_existing(&dir) else {
            continue;
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT unix_ms, metrics_json FROM embeddings \
             WHERE unix_ms BETWEEN ?1 AND ?2 AND metrics_json IS NOT NULL ORDER BY unix_ms",
        ) else {
            continue;
        };
        let rows = stmt.query_map(
            skill_data::duck::params![req.start_utc as i64 * 1000, req.end_utc as i64 * 1000 + 999],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        );
        for (ms, js) in rows.into_iter().flatten().flatten() {
            let Ok(v) = serde_json::from_str::<Value>(&js) else {
                continue;
            };
            let r: [f64; BODY.len()] = std::array::from_fn(|i| v[BODY[i]].as_f64().unwrap_or(0.0));
            epochs.push((ms as f64 / 1000.0, r));
        }
    }
    body_vectors(&epochs, &req.body_hits)
}

/// [`body_rows`]' scaling: each reading less its mean, over its spread;
/// those with none (never changing, or never read) left out.
fn body_vectors(epochs: &[(f64, [f64; BODY.len()])], hits: &[(f64, f64)]) -> Rows {
    let n = epochs.len() as f64;
    if n < 2.0 {
        return vec![];
    }
    let mean: [f64; BODY.len()] = std::array::from_fn(|i| epochs.iter().map(|e| e.1[i]).sum::<f64>() / n);
    let sd: [f64; BODY.len()] =
        std::array::from_fn(|i| (epochs.iter().map(|e| (e.1[i] - mean[i]).powi(2)).sum::<f64>() / n).sqrt());
    let used: Vec<usize> = (0..BODY.len()).filter(|&i| sd[i] > 1e-9).collect();
    if used.is_empty() {
        return vec![];
    }
    epochs
        .iter()
        .map(|(t, r)| {
            let v = used.iter().map(|&i| (r[i] - mean[i]) / sd[i]).collect();
            (
                v,
                hits.iter().any(|(a, b)| (*a..=*b).contains(t)),
                (*t, *t),
                Info::default(),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stretch_touches_its_utc_days() {
        let dirs = day_dirs(std::path::Path::new("/s"), 1_798_070_400 - 10, 1_798_070_400 + 10);
        let names: Vec<_> = dirs
            .iter()
            .map(|d| d.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["20261223", "20261224"]);
    }

    #[test]
    fn thinning_keeps_every_hit_and_one_size() {
        let mut rows: Rows = (0..5000)
            .map(|i| (vec![i as f64, 0.0], i % 1000 == 0, (0.0, 0.0), Info::default()))
            .collect();
        rows.push((vec![1.0, 2.0, 3.0], true, (0.0, 0.0), Info::default())); // another model's: left out
        let out = thin(rows);
        assert!(out.len() <= MOST + 5, "{}", out.len());
        assert_eq!(out.iter().filter(|r| r.1).count(), 5, "every hit");
        assert!(out.iter().all(|r| r.0.len() == 2));
    }

    #[test]
    fn body_readings_that_never_change_are_left_out() {
        let e = |t: f64, hr: f64| {
            let mut r = [0.0; BODY.len()];
            r[0] = hr;
            r[1] = 40.0; // never changes
            (t, r)
        };
        let rows = body_vectors(&[e(1.0, 60.0), e(2.0, 70.0), e(3.0, 80.0)], &[(1.5, 2.5)]);
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| r.0.len() == 1), "only the heart rate changes");
        assert_eq!(rows.iter().map(|r| r.1).collect::<Vec<_>>(), vec![false, true, false]);
        assert!(
            body_vectors(&[e(1.0, 60.0), e(2.0, 60.0)], &[]).is_empty(),
            "nothing changes"
        );
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct ThumbRequest {
    file: String,
}

/// `POST /v1/analysis/map-thumb`: a screenshot's thumbnail (160 px a side
/// at most), as base64 PNG, for the map's hover card.
pub(crate) async fn map_thumb(State(state): State<AppState>, Json(req): Json<ThumbRequest>) -> Json<Value> {
    use base64::Engine as _;
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let png =
        tokio::task::spawn_blocking(move || skill_screenshots::capture::thumbnail_png(&skill_dir, &req.file, 160))
            .await
            .ok()
            .flatten();
    Json(match png {
        Some(b) => json!({ "png": base64::engine::general_purpose::STANDARD.encode(b) }),
        None => json!({ "error": "no such screenshot" }),
    })
}
