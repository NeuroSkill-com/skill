// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! Search commands — timestamp-range EEG embedding search with label hydration.
//!
//! ## Flow
//!
//! ```text
//! search_embeddings(start_utc, end_utc, k, ef)
//!     │
//!     ├─ scan ~/.skill/YYYYMMDD/ dirs
//!     │       load every eeg_embeddings.hnsw (read-only)
//!     │
//!     ├─ for each day that overlaps [start_utc, end_utc]:
//!     │       query eeg.duckdb → (timestamp, hnsw_id, embedding BLOB)
//!     │
//!     ├─ for each query embedding:
//!     │       search ALL loaded HNSW indices → Vec<(hnsw_id, timestamp, distance)>
//!     │       keep top-k by distance
//!     │
//!     └─ for each neighbor:
//!             lookup device info from the matching day's eeg.duckdb (by hnsw_id)
//!             lookup labels.sqlite WHERE eeg_start ≤ neighbor_unix ≤ eeg_end
//! ```
//!
//! All SQLite connections are opened **read-only** so they can run concurrently
//! with the embed-worker's write transactions.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use fast_hnsw::{distance::Cosine, labeled::LabeledIndex};
use serde::{Deserialize, Serialize};
use skill_data::duck::params;

use skill_constants::{hnsw_index_file_for, HNSW_INDEX_FILE, LABELS_FILE};

pub mod align;
pub mod graph;
pub use graph::{dot_edge_label, dot_esc, dot_node_label, generate_dot, generate_svg, generate_svg_3d, SvgLabels};

// Re-export shared utilities so downstream crates keep compiling.
pub use skill_data::util::{fmt_unix_utc, ts_to_unix, unix_to_ts, DualTimestampRange, MutexExt};

/// Shared, optionally-ready global HNSW index.
///
/// The outer `Option` lets callers pass `None` when no global index is
/// available (e.g. WebSocket path before the startup build finishes).
/// The inner `Option` is `None` while the background build thread is still
/// running and `Some` once the index is ready.
pub type GlobalIndexHandle = Option<Arc<Mutex<Option<LabeledIndex<Cosine, i64>>>>>;

// Timestamp helpers are re-exported from skill_data::util above.

// ── Result types (all Serialize: the daemon returns them as JSON) ────────────────

/// A user label whose EEG window overlaps a found embedding.
#[derive(Debug, Serialize, Clone)]
/// A label with its text, context, and time range from the label store.
pub struct LabelEntry {
    pub id: i64,
    /// Unix-second start of the EEG window captured during labelling.
    pub eeg_start: u64,
    /// Unix-second end of the EEG window.
    pub eeg_end: u64,
    pub label_start: u64,
    pub label_end: u64,
    /// Free-text label entered by the user.
    pub text: String,
}

/// Compact EEG metrics attached to a search neighbor.
#[derive(Debug, Serialize, Deserialize, Default, Clone)]
/// Per-epoch EEG band-power metrics attached to a search neighbor.
pub struct NeighborMetrics {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relaxation: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engagement: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub faa: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tar: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mood: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meditation: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cognitive_load: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drowsiness: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hr: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snr: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rel_alpha: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rel_beta: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rel_theta: Option<f64>,
    // Migraine correlate index
    #[serde(skip_serializing_if = "Option::is_none")]
    pub migraine_index: Option<f64>,
    // Consciousness metrics
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consciousness_lzc: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consciousness_wakefulness: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consciousness_integration: Option<f64>,
}

/// One embedding found by the HNSW nearest-neighbour search.
#[derive(Debug, Serialize, Clone)]
/// A single EEG embedding neighbor found by HNSW search.
pub struct NeighborEntry {
    /// Zero-based insertion id within the day's HNSW index.
    pub hnsw_id: usize,
    /// `YYYYMMDDHHmmss` UTC timestamp stored in the index payload.
    pub timestamp: i64,
    /// Same timestamp converted to Unix seconds (for JS `Date` construction).
    pub timestamp_unix: u64,
    /// Cosine distance from the query embedding (0 = identical).
    pub distance: f32,
    /// Which YYYYMMDD index this neighbor came from.
    pub date: String,
    pub device_id: Option<String>,
    pub device_name: Option<String>,
    /// Labels whose EEG window contains this embedding's timestamp.
    pub labels: Vec<LabelEntry>,
    /// Key EEG metrics for this epoch (if available in SQLite).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metrics: Option<NeighborMetrics>,
}

/// Results for one query embedding.
#[derive(Debug, Serialize, Clone)]
/// One query epoch with its K nearest neighbors from the HNSW search.
pub struct QueryEntry {
    pub timestamp: i64,
    pub timestamp_unix: u64,
    pub neighbors: Vec<NeighborEntry>,
}

/// Top-level result returned by [`search_embeddings_in_range`].
#[derive(Debug, Serialize)]
/// Complete search result: all query epochs, their neighbors, and timing.
pub struct SearchResult {
    pub start_utc: u64,
    pub end_utc: u64,
    pub k: usize,
    pub ef: usize,
    /// Total query embeddings found in the input range.
    pub query_count: usize,
    /// YYYYMMDD strings of every day whose index was searched.
    pub searched_days: Vec<String>,
    pub results: Vec<QueryEntry>,
}

/// Progress event streamed by streaming search.
#[derive(Debug, Serialize, Clone)]
/// Progress update during a streaming EEG search.
pub struct SearchProgress {
    /// Kind: "started" | "result" | "done" | "error"
    pub kind: String,
    /// Filled for "started"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub searched_days: Option<Vec<String>>,
    /// Filled for "result": one QueryEntry's worth of data
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<QueryEntry>,
    /// Filled for "done"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
    /// Filled for "error"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// How many results have been emitted so far (for progress bar)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done_count: Option<usize>,
}

// ── Internal helpers ──────────────────────────────────────────────────────────

/// A day's index with its date and folder.
pub struct DayIndex {
    pub date: String,
    pub dir: PathBuf,
    pub index: DayAnn,
}

/// A day's nearest neighbours: its HNSW index (loaded, or built from its
/// store and kept), or (while that is built, in the background) its
/// embeddings searched one by one: exact, and no wait for a build.
#[derive(Clone)]
pub enum DayAnn {
    Hnsw(std::sync::Arc<LabeledIndex<Cosine, i64>>),
    Flat(std::sync::Arc<Flat>),
}

/// A day's embeddings, unit length, row by row, with their timestamps.
pub struct Flat {
    ts: Vec<i64>,
    vecs: Vec<f32>,
    dim: usize,
}

impl Flat {
    /// Of `vectors` (timestamp, embedding), those of the first one's size,
    /// made unit length.
    fn new(vectors: impl IntoIterator<Item = (i64, Vec<f32>)>) -> Flat {
        let (mut ts, mut vecs, mut dim) = (vec![], vec![], 0);
        for (t, v) in vectors {
            if v.is_empty() || (dim != 0 && v.len() != dim) {
                continue;
            }
            dim = v.len();
            let n = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(f32::MIN_POSITIVE);
            ts.push(t);
            vecs.extend(v.iter().map(|x| x / n));
        }
        Flat { ts, vecs, dim }
    }

    fn len(&self) -> usize {
        self.ts.len()
    }

    /// The `n` nearest to `q` by cosine distance: (row, timestamp, distance).
    fn search(&self, q: &[f32], n: usize) -> Vec<(usize, i64, f32)> {
        if q.len() != self.dim || self.dim == 0 || n == 0 {
            return vec![];
        }
        let qn = q.iter().map(|x| x * x).sum::<f32>().sqrt().max(f32::MIN_POSITIVE);
        let mut all: Vec<(f32, usize)> = self
            .vecs
            .chunks_exact(self.dim)
            .enumerate()
            .map(|(i, v)| (1.0 - v.iter().zip(q).map(|(a, b)| a * b).sum::<f32>() / qn, i))
            .collect();
        let n = n.min(all.len());
        if n < all.len() {
            all.select_nth_unstable_by(n - 1, |a, b| a.0.total_cmp(&b.0));
            all.truncate(n);
        }
        all.sort_by(|a, b| a.0.total_cmp(&b.0));
        all.into_iter().map(|(d, i)| (i, self.ts[i], d)).collect()
    }
}

impl DayAnn {
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn len(&self) -> usize {
        match self {
            DayAnn::Hnsw(i) => i.len(),
            DayAnn::Flat(f) => f.len(),
        }
    }

    /// The `n` nearest to `q`: (id, timestamp, distance), nearest first;
    /// `ef` how wide HNSW looks (the flat search looks at every one).
    pub fn search(&self, q: &[f32], n: usize, ef: usize) -> Vec<(usize, i64, f32)> {
        match self {
            DayAnn::Hnsw(i) => i
                .search(q, n, ef)
                .into_iter()
                .map(|h| (h.id, *h.payload, h.distance))
                .collect(),
            DayAnn::Flat(f) => f.search(q, n),
        }
    }
}

/// List all valid `YYYYMMDD` sub-directories under `skill_dir`.
///
/// Delegates to [`skill_data::util::date_dirs`].
#[inline]
pub fn list_date_dirs(skill_dir: &Path) -> Vec<(String, PathBuf)> {
    skill_data::util::date_dirs(skill_dir)
}

/// Load a `LabeledIndex<Cosine, i64>` from a date directory (read-only mmap).
///
/// Uses the default HNSW file (`eeg_embeddings.hnsw` for ZUNA).
pub fn load_day_index(date: String, dir: PathBuf) -> Option<DayIndex> {
    load_day_index_for(date, dir, "zuna")
}

/// Load the model-specific HNSW index for a date directory.
pub fn load_day_index_for(date: String, dir: PathBuf, model_backend: &str) -> Option<DayIndex> {
    let filename = hnsw_index_file_for(model_backend);
    let path = dir.join(&filename);
    // Fall back to legacy filename for old data.
    let path = if !path.exists() && model_backend == "zuna" {
        dir.join(HNSW_INDEX_FILE)
    } else {
        path
    };
    if !path.exists() {
        // No index written for the day (the engine saves its own as it goes,
        // and may not have): one from the day's stored embeddings, in memory.
        return index_from_store(date, dir, &path);
    }
    match LabeledIndex::load_mmap(&path, Cosine) {
        Ok(idx) => {
            eprintln!(
                "[search] loaded HNSW {} ({} vecs, model={})",
                date,
                idx.len(),
                model_backend
            );
            Some(DayIndex {
                date,
                dir,
                index: DayAnn::Hnsw(std::sync::Arc::new(idx)),
            })
        }
        Err(e) => {
            eprintln!("[search] HNSW load {}: {e}", path.display());
            None
        }
    }
}

/// A day's index from the embeddings its store holds (`None` with none).
/// Its HNSW index, once built from them, is kept between searches (made
/// again once the day has more embeddings), and a past day's is saved as its
/// index file at `path` (today's is the engine's to write, as it records).
/// Until it is built (seconds: in the background, once), the embeddings are
/// searched one by one, so results stream at once.
fn index_from_store(date: String, dir: PathBuf, path: &Path) -> Option<DayIndex> {
    type Key = (PathBuf, i64, i64);
    type Built = (i64, i64, std::sync::Arc<LabeledIndex<Cosine, i64>>);
    static BUILT: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<PathBuf, Built>>> =
        std::sync::OnceLock::new();
    static BUILDING: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<Key>>> = std::sync::OnceLock::new();
    let conn = skill_data::eeg_store::open_existing(&dir)?;
    // (how many there are and the newest: changed, the kept one is stale)
    let (count, newest): (i64, i64) = conn
        .query_row(
            "SELECT count(*), coalesce(max(timestamp), 0) FROM embeddings \
             WHERE eeg_embedding IS NOT NULL AND octet_length(eeg_embedding) >= 4",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok()?;
    if count == 0 {
        return None;
    }
    let built = BUILT.get_or_init(Default::default);
    if let Some((_, _, index)) = built
        .lock()
        .ok()
        .and_then(|b| b.get(&dir).filter(|(c, n, _)| (*c, *n) == (count, newest)).cloned())
    {
        return Some(DayIndex {
            date,
            dir,
            index: DayAnn::Hnsw(index),
        });
    }
    let mut stmt = conn
        .prepare(
            "SELECT timestamp, eeg_embedding FROM embeddings \
             WHERE eeg_embedding IS NOT NULL AND octet_length(eeg_embedding) >= 4 \
             ORDER BY timestamp",
        )
        .ok()?;
    let rows = stmt
        .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?)))
        .ok()?;
    let flat = std::sync::Arc::new(Flat::new(
        rows.flatten()
            .filter(|(_, blob)| blob.len() % 4 == 0)
            .map(|(ts, blob)| (ts, skill_data::util::blob_to_f32(&blob))),
    ));
    if flat.len() == 0 {
        return None;
    }
    // Its HNSW index, built once in the background (for the next search).
    let key = (dir.clone(), count, newest);
    let first = BUILDING
        .get_or_init(Default::default)
        .lock()
        .is_ok_and(|mut b| b.insert(key.clone()));
    if first {
        let (from, date2, path) = (flat.clone(), date.clone(), path.to_path_buf());
        let spawned = std::thread::Builder::new().name("hnsw-build".into()).spawn(move || {
            let cfg = fast_hnsw::hnsw::Config {
                m: skill_constants::HNSW_M,
                ef_construction: skill_constants::HNSW_EF_CONSTRUCTION,
                ..Default::default()
            };
            let mut index = LabeledIndex::new(cfg, Cosine);
            for (i, &ts) in from.ts.iter().enumerate() {
                index.insert(from.vecs[i * from.dim..(i + 1) * from.dim].to_vec(), ts);
            }
            eprintln!("[search] built HNSW {date2} from its store ({} vecs)", index.len());
            if date2 != skill_data::util::yyyymmdd_utc() && !path.exists() {
                match index.save(&path) {
                    Ok(()) => eprintln!("[search] saved HNSW {}", path.display()),
                    Err(e) => eprintln!("[search] saving HNSW {}: {e}", path.display()),
                }
            }
            if let Ok(mut b) = BUILT.get_or_init(Default::default).lock() {
                b.insert(key.0.clone(), (key.1, key.2, std::sync::Arc::new(index)));
            }
            if let Ok(mut b) = BUILDING.get_or_init(Default::default).lock() {
                b.remove(&key);
            }
        });
        if spawned.is_err() {
            eprintln!("[search] could not start building HNSW {date}");
        }
    }
    eprintln!(
        "[search] searching {date} one by one while its HNSW builds ({} vecs)",
        flat.len()
    );
    Some(DayIndex {
        date,
        dir,
        index: DayAnn::Flat(flat),
    })
}

/// The most query epochs a search makes (evenly spaced over the stretch): an
/// epoch is a quarter second, so hours of them would be tens of thousands
/// of searches, and as many results to show.
pub const MOST_QUERIES: usize = 600;

/// How many more neighbours than `k` are asked for, to have `k` left once
/// the ones in the stretch searched are set aside.
const OVER_ASK: usize = 16;

/// How wide the index search looks (HNSW's `ef`), at the least: wider
/// finds the true nearest more often, at a little more time a query.
const MIN_EF: usize = 256;

/// Neighbours closer together than this (ms) are one moment: the closest
/// kept, so `k` neighbours are `k` moments, not one moment's epochs.
const SAME_MOMENT_MS: i64 = 2_000;

/// Of `found` (timestamp ms, best first), whether `ts` is another moment.
fn another_moment(found: &[i64], ts: i64) -> bool {
    found.iter().all(|t| (t - ts).abs() >= SAME_MOMENT_MS)
}

#[allow(dead_code)]
struct RawEmb {
    hnsw_id: i64,
    timestamp: i64,
    embedding: Vec<f32>,
}

/// Read every embedding in [start_utc, end_utc] from a single day's SQLite.
///
/// Uses [`DualTimestampRange`] so it matches all three timestamp formats that
/// may appear in the `embeddings` table:
/// - Unix milliseconds (13 digits)
/// - `YYYYMMDDHHmmss` (14 digits, pre-Apr 2026)
/// - `YYYYMMDDHHmmss × 1000` (17 digits, Apr 2026+)
fn read_embeddings_in_range(db_path: &Path, start_utc: u64, end_utc: u64) -> Vec<RawEmb> {
    read_embeddings_in_range_filtered(db_path, start_utc, end_utc, None)
}

/// Connection to the day store whose file is `db_path` (`YYYYMMDD/eeg.duckdb`).
fn open_day(db_path: &Path) -> Option<skill_data::duck::Conn> {
    skill_data::eeg_store::open_existing(db_path.parent()?)
}

/// Connection to the label store whose file is `labels_db`.
fn open_labels(labels_db: &Path) -> Option<skill_data::duck::Conn> {
    skill_data::label_store::LabelStore::connect(labels_db.parent()?)
}

fn read_embeddings_in_range_filtered(
    db_path: &Path,
    start_utc: u64,
    end_utc: u64,
    device_filter: Option<&str>,
) -> Vec<RawEmb> {
    let Some(conn) = open_day(db_path) else {
        return vec![];
    };

    let r = skill_data::util::DualTimestampRange::from_unix_secs(start_utc, end_utc);
    let ts_where = skill_data::util::DualTimestampRange::WHERE_CLAUSE;

    let (sql, params): (String, Vec<Box<dyn skill_data::duck::ToSql>>) = if let Some(dev) = device_filter {
        (
            format!(
                "SELECT hnsw_id, timestamp, eeg_embedding \
                 FROM embeddings \
                 WHERE ({ts_where}) \
                   AND octet_length(eeg_embedding) >= 4 \
                   AND device_name = ?7 \
                 ORDER BY timestamp"
            ),
            vec![
                Box::new(r.unix_ms_start) as Box<dyn skill_data::duck::ToSql>,
                Box::new(r.unix_ms_end),
                Box::new(r.dt14_start),
                Box::new(r.dt14_end),
                Box::new(r.dt17_start),
                Box::new(r.dt17_end),
                Box::new(dev.to_string()),
            ],
        )
    } else {
        (
            format!(
                "SELECT hnsw_id, timestamp, eeg_embedding \
                 FROM embeddings \
                 WHERE ({ts_where}) \
                   AND octet_length(eeg_embedding) >= 4 \
                 ORDER BY timestamp"
            ),
            vec![
                Box::new(r.unix_ms_start) as Box<dyn skill_data::duck::ToSql>,
                Box::new(r.unix_ms_end),
                Box::new(r.dt14_start),
                Box::new(r.dt14_end),
                Box::new(r.dt17_start),
                Box::new(r.dt17_end),
            ],
        )
    };

    let mut stmt = match conn.prepare(&sql) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[search] prepare: {e}");
            return vec![];
        }
    };

    let param_refs: Vec<&dyn skill_data::duck::ToSql> = params.iter().map(|p| p.as_ref()).collect();
    stmt.query_map(param_refs.as_slice(), |row| {
        let hnsw_id: i64 = row.get(0)?;
        let timestamp: i64 = row.get(1)?;
        let blob: Vec<u8> = row.get(2)?;
        let embedding = skill_data::util::blob_to_f32(&blob);
        Ok(RawEmb {
            hnsw_id,
            timestamp,
            embedding,
        })
    })
    .map(|rows| rows.flatten().filter(|e| !e.embedding.is_empty()).collect())
    .unwrap_or_default()
}

/// Derive the `YYYYMMDD` date string from a `YYYYMMDDHHmmss` timestamp integer.
/// Extract a `YYYYMMDD` directory name from any embeddings-table timestamp.
///
/// Handles all three historical formats:
/// - 17-digit `YYYYMMDDHHmmss × 1000` (e.g. `20260427034308000`) → divide by 10^9
/// - 14-digit `YYYYMMDDHHmmss`        (e.g. `20260427034308`)    → divide by 10^6
/// - 13-digit Unix milliseconds        (e.g. `1777362376000`)     → convert via calendar
fn date_from_ts(ts: i64) -> String {
    let digits = if ts > 0 { (ts as f64).log10() as u32 + 1 } else { 0 };
    match digits {
        17 => format!("{}", ts / 1_000_000_000), // YYYYMMDDHHmmss×1000 → YYYYMMDD
        14 => format!("{}", ts / 1_000_000),     // YYYYMMDDHHmmss → YYYYMMDD
        _ => {
            // Unix milliseconds: convert to Unix secs, then to YYYYMMDDHHmmss, take date part.
            let secs = (ts.max(0) / 1000) as u64;
            let dt14 = skill_data::util::unix_to_ts(secs);
            format!("{}", dt14 / 1_000_000)
        }
    }
}

/// Convert a database timestamp (ms) to Unix seconds.
///
/// Convert any embeddings-table timestamp to Unix seconds.
/// Delegates to `skill_data::util::epoch_ts_to_unix` which handles
/// all three historical timestamp formats.
fn ts_ms_to_unix(ts: i64) -> u64 {
    skill_data::util::epoch_ts_to_unix(ts)
}

/// Look up a row in `db_path` by its `YYYYMMDDHHmmss` timestamp.
/// Returns `(hnsw_id, device_id, device_name)`.
/// The row at `timestamp`: its HNSW id, device id and name; `None` when
/// there is no such row (its recording was deleted) — and `Some` of nothing
/// when the store cannot be read, so a hit is not dropped for that.
fn get_embedding_by_ts(db_path: &Path, timestamp: i64) -> Option<(i64, Option<String>, Option<String>)> {
    let Some(conn) = open_day(db_path) else {
        return Some((0, None, None));
    };
    embedding_by_ts(&conn, timestamp)
}

/// [`get_embedding_by_ts`] on a day store already open.
fn embedding_by_ts(conn: &skill_data::duck::Conn, timestamp: i64) -> Option<(i64, Option<String>, Option<String>)> {
    conn.query_row(
        "SELECT hnsw_id, device_id, device_name \
         FROM embeddings WHERE timestamp = ?1 LIMIT 1",
        params![timestamp],
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        },
    )
    .ok()
}

/// Fetch key EEG metrics for a row identified by its `YYYYMMDDHHmmss` timestamp.
fn get_embedding_metrics_by_ts(db_path: &Path, timestamp: i64) -> Option<NeighborMetrics> {
    let conn = open_day(db_path)?;
    embedding_metrics_by_ts(&conn, timestamp)
}

/// A neighbour's HNSW id, device id and name, and metrics.
type NeighborRow = (i64, Option<String>, Option<String>, Option<NeighborMetrics>);

/// A neighbour's row on a day store already open, in one query: its HNSW id,
/// device, and metrics (the metrics' JSON read raw and parsed once here:
/// `json_extract` in SQL parsed it again for each of 17 fields, most of a
/// search's time). `None`: no such row (its recording deleted).
fn neighbor_row(conn: &skill_data::duck::Conn, timestamp: i64) -> Option<NeighborRow> {
    let (hid, did, dn, json): (i64, Option<String>, Option<String>, Option<String>) = conn
        .query_row(
            "SELECT hnsw_id, device_id, device_name, metrics_json \
             FROM embeddings WHERE timestamp = ?1 LIMIT 1",
            params![timestamp],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .ok()?;
    let metrics = json.as_deref().and_then(metrics_of_json);
    Some((hid, did, dn, metrics))
}

/// The neighbour metrics in a row's `metrics_json` (as
/// [`get_embedding_metrics_by_ts`] reads them: numbers, or numbers as text;
/// `relaxation`/`engagement` also under their `_score` names).
fn metrics_of_json(json: &str) -> Option<NeighborMetrics> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let num = |k: &str| match &v[k] {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().parse().ok(),
        _ => None,
    };
    Some(NeighborMetrics {
        relaxation: num("relaxation").or_else(|| num("relaxation_score")),
        engagement: num("engagement").or_else(|| num("engagement_score")),
        faa: num("faa"),
        tar: num("tar"),
        mood: num("mood"),
        meditation: num("meditation"),
        cognitive_load: num("cognitive_load"),
        drowsiness: num("drowsiness"),
        hr: num("hr"),
        snr: num("snr"),
        rel_alpha: num("rel_alpha"),
        rel_beta: num("rel_beta"),
        rel_theta: num("rel_theta"),
        migraine_index: num("migraine_index"),
        consciousness_lzc: num("consciousness_lzc"),
        consciousness_wakefulness: num("consciousness_wakefulness"),
        consciousness_integration: num("consciousness_integration"),
    })
}

/// [`get_embedding_metrics_by_ts`] on a day store already open.
fn embedding_metrics_by_ts(conn: &skill_data::duck::Conn, timestamp: i64) -> Option<NeighborMetrics> {
    conn.query_row(
        "SELECT TRY_CAST(COALESCE(json_extract_string(metrics_json, '$.relaxation'), json_extract_string(metrics_json, '$.relaxation_score')) AS DOUBLE),
                TRY_CAST(COALESCE(json_extract_string(metrics_json, '$.engagement'), json_extract_string(metrics_json, '$.engagement_score')) AS DOUBLE),
                TRY_CAST(json_extract_string(metrics_json, '$.faa') AS DOUBLE),
                TRY_CAST(json_extract_string(metrics_json, '$.tar') AS DOUBLE),
                TRY_CAST(json_extract_string(metrics_json, '$.mood') AS DOUBLE),
                TRY_CAST(json_extract_string(metrics_json, '$.meditation') AS DOUBLE),
                TRY_CAST(json_extract_string(metrics_json, '$.cognitive_load') AS DOUBLE),
                TRY_CAST(json_extract_string(metrics_json, '$.drowsiness') AS DOUBLE),
                TRY_CAST(json_extract_string(metrics_json, '$.hr') AS DOUBLE),
                TRY_CAST(json_extract_string(metrics_json, '$.snr') AS DOUBLE),
                TRY_CAST(json_extract_string(metrics_json, '$.rel_alpha') AS DOUBLE),
                TRY_CAST(json_extract_string(metrics_json, '$.rel_beta') AS DOUBLE),
                TRY_CAST(json_extract_string(metrics_json, '$.rel_theta') AS DOUBLE),
                TRY_CAST(json_extract_string(metrics_json, '$.migraine_index') AS DOUBLE),
                TRY_CAST(json_extract_string(metrics_json, '$.consciousness_lzc') AS DOUBLE),
                TRY_CAST(json_extract_string(metrics_json, '$.consciousness_wakefulness') AS DOUBLE),
                TRY_CAST(json_extract_string(metrics_json, '$.consciousness_integration') AS DOUBLE)
         FROM embeddings WHERE timestamp = ?1 LIMIT 1",
        params![timestamp],
        |row| {
            let g = |i: usize| -> Option<f64> { row.get::<_, Option<f64>>(i).unwrap_or(None) };
            Ok(NeighborMetrics {
                relaxation: g(0),
                engagement: g(1),
                faa: g(2),
                tar: g(3),
                mood: g(4),
                meditation: g(5),
                cognitive_load: g(6),
                drowsiness: g(7),
                hr: g(8),
                snr: g(9),
                rel_alpha: g(10),
                rel_beta: g(11),
                rel_theta: g(12),
                migraine_index: g(13),
                consciousness_lzc: g(14),
                consciousness_wakefulness: g(15),
                consciousness_integration: g(16),
            })
        },
    )
    .ok()
}

/// Fetch all labels from the label store whose EEG window contains `ts_unix`.
pub fn get_labels_for(labels_db: &Path, ts_unix: u64) -> Vec<LabelEntry> {
    let Some(conn) = open_labels(labels_db) else {
        return vec![];
    };
    labels_for(&conn, ts_unix)
}

/// [`get_labels_for`] on the label store already open.
fn labels_for(conn: &skill_data::duck::Conn, ts_unix: u64) -> Vec<LabelEntry> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT id, eeg_start, eeg_end, label_start, label_end, text
         FROM labels
         WHERE eeg_start <= ?1 AND eeg_end >= ?1
         ORDER BY eeg_start",
    ) else {
        return vec![];
    };

    stmt.query_map(params![ts_unix as i64], |row| {
        Ok(LabelEntry {
            id: row.get(0)?,
            eeg_start: row.get::<_, i64>(1)? as u64,
            eeg_end: row.get::<_, i64>(2)? as u64,
            label_start: row.get::<_, i64>(3)? as u64,
            label_end: row.get::<_, i64>(4)? as u64,
            text: row.get(5)?,
        })
    })
    .map(|rows| rows.flatten().collect())
    .unwrap_or_default()
}

// ── Core search ───────────────────────────────────────────────────────────────

/// Search for the `k` nearest EEG embeddings to every embedding recorded
/// between `start_utc` and `end_utc`, then hydrate each hit with any
/// overlapping user labels.
///
/// When `global_index` is `Some`, a single cross-day HNSW search is performed
/// against the persistent global index (better recall, lower latency).  When
/// `None`, all available per-day HNSW files are loaded and searched (fallback
/// used while the global index is still being built on startup).
#[allow(clippy::needless_pass_by_value)] // GlobalIndexHandle is Option<Arc<…>> — cheap clone, shared with callers
pub fn search_embeddings_in_range(
    skill_dir: &Path,
    start_utc: u64,
    end_utc: u64,
    k: usize,
    ef: usize,
    global_index: GlobalIndexHandle,
) -> SearchResult {
    search_embeddings_in_range_for(skill_dir, start_utc, end_utc, k, ef, global_index, "zuna")
}

/// Model-aware variant of [`search_embeddings_in_range`].
#[allow(clippy::needless_pass_by_value)]
pub fn search_embeddings_in_range_for(
    skill_dir: &Path,
    start_utc: u64,
    end_utc: u64,
    k: usize,
    ef: usize,
    global_index: GlobalIndexHandle,
    model_backend: &str,
) -> SearchResult {
    let labels_db = skill_dir.join(LABELS_FILE);
    let date_dirs = list_date_dirs(skill_dir);

    // ── Collect query embeddings from days that overlap [start_utc, end_utc] ────
    // Store index into `date_dirs` to avoid cloning String/PathBuf per embedding.
    let mut query_embs: Vec<(usize, RawEmb)> = Vec::new();
    for (dd_idx, (date, dir)) in date_dirs.iter().enumerate() {
        let db_path = skill_data::eeg_store::db_path(dir);
        if !skill_data::eeg_store::exists(dir) {
            continue;
        }
        let embs = read_embeddings_in_range(&db_path, start_utc, end_utc);
        if !embs.is_empty() {
            eprintln!("[search] {} query embs from {}", embs.len(), date);
        }
        for emb in embs {
            query_embs.push((dd_idx, emb));
        }
    }
    let query_count = query_embs.len();

    // ── Decide search backend ─────────────────────────────────────────────
    let global_guard = global_index.as_ref().map(|arc| arc.lock_or_recover());
    let global_idx: Option<&LabeledIndex<Cosine, i64>> = global_guard.as_deref().and_then(|opt| opt.as_ref());
    let global_ready = global_idx.map(|idx| !idx.is_empty()).unwrap_or(false);

    // Per-day indices — only loaded when the global index is not ready.
    let day_indices: Vec<DayIndex> = if global_ready {
        Vec::new()
    } else {
        eprintln!(
            "[search] global index not ready — loading per-day HNSW files (model={})",
            model_backend
        );
        date_dirs
            .iter()
            .filter_map(|(date, dir)| load_day_index_for(date.clone(), dir.clone(), model_backend))
            .collect()
    };

    let searched_days: Vec<String> = if global_ready {
        date_dirs.iter().map(|(d, _)| d.clone()).collect()
    } else {
        day_indices.iter().map(|d| d.date.clone()).collect()
    };

    // ── For each query embedding, search and hydrate ───────────────────────
    let mut results: Vec<QueryEntry> = Vec::with_capacity(query_count);

    for (_dd_idx, qemb) in &query_embs {
        let ts_unix = skill_data::util::epoch_ts_to_unix(qemb.timestamp);

        // Candidates: (date, dir, hnsw_id, timestamp, distance).
        // For the per-day branch we build lightweight tuples referencing
        // `day_indices` by index to avoid cloning String/PathBuf per hit.
        let mut candidates: Vec<(String, PathBuf, usize, i64, f32)> = Vec::new();

        if let Some(gidx) = global_idx {
            let hits = gidx.search(&qemb.embedding, k, ef.max(k));
            for hit in hits {
                let neighbor_ts = *hit.payload;
                let date = date_from_ts(neighbor_ts);
                let dir = skill_dir.join(&date);
                candidates.push((date, dir, hit.id, neighbor_ts, hit.distance));
            }
        } else {
            // Collect with day-index reference; only materialize owned
            // Strings for the top-k candidates that survive truncation.
            let mut raw_candidates: Vec<(usize, usize, i64, f32)> = Vec::new();
            for (di, day) in day_indices.iter().enumerate() {
                if day.index.is_empty() {
                    continue;
                }
                for (id, ts, distance) in day.index.search(&qemb.embedding, k, ef.max(k)) {
                    raw_candidates.push((di, id, ts, distance));
                }
            }
            raw_candidates.sort_by(|a, b| a.3.partial_cmp(&b.3).unwrap_or(std::cmp::Ordering::Equal));
            raw_candidates.truncate(k);
            candidates.reserve(raw_candidates.len());
            for (di, hid, ts, dist) in raw_candidates {
                candidates.push((day_indices[di].date.clone(), day_indices[di].dir.clone(), hid, ts, dist));
            }
        }

        // ── Hydrate each candidate ────────────────────────────────────────
        let mut neighbors: Vec<NeighborEntry> = Vec::with_capacity(candidates.len());
        for (date, dir, candidate_hnsw_id, neighbor_ts, distance) in candidates {
            let neighbor_unix = ts_ms_to_unix(neighbor_ts);
            let db_path = skill_data::eeg_store::db_path(&dir);

            let (hnsw_id, device_id, device_name, metrics) = if skill_data::eeg_store::exists(&dir) {
                // Always hydrate by timestamp to stay robust when a day index was
                // rebuilt (internal HNSW ids can diverge from day-store ids).
                // (gone from the store: its recording was deleted)
                let Some((hid, did, dn)) = get_embedding_by_ts(&db_path, neighbor_ts) else {
                    continue;
                };
                let m = get_embedding_metrics_by_ts(&db_path, neighbor_ts);
                let resolved_hid = if hid > 0 { hid as usize } else { candidate_hnsw_id };
                (resolved_hid, did, dn, m)
            } else {
                (candidate_hnsw_id, None, None, None)
            };

            let labels = if skill_data::label_store::LabelStore::exists(skill_dir) {
                get_labels_for(&labels_db, neighbor_unix)
            } else {
                vec![]
            };

            neighbors.push(NeighborEntry {
                hnsw_id,
                timestamp: neighbor_ts,
                timestamp_unix: neighbor_unix,
                distance,
                date,
                device_id,
                device_name,
                labels,
                metrics,
            });
        }

        results.push(QueryEntry {
            timestamp: qemb.timestamp,
            timestamp_unix: ts_unix,
            neighbors,
        });
    }

    SearchResult {
        start_utc,
        end_utc,
        k,
        ef,
        query_count,
        searched_days,
        results,
    }
}

/// Execute the streaming search logic, calling `emit` for each progress event.
///
/// This is the pure-logic core that both the daemon route and the WebSocket
/// handler delegate to.  The caller is responsible for running this on a
/// blocking thread if needed.
#[allow(clippy::too_many_arguments, clippy::needless_pass_by_value)]
pub fn stream_search_inner(
    skill_dir: &Path,
    start_utc: u64,
    end_utc: u64,
    k: usize,
    ef: usize,
    global_index: GlobalIndexHandle,
    device_filter: Option<&str>,
    emit: &dyn Fn(SearchProgress),
) {
    stream_search_inner_for(
        skill_dir,
        start_utc,
        end_utc,
        k,
        ef,
        global_index,
        device_filter,
        emit,
        "zuna",
    );
}

/// Model-aware variant of [`stream_search_inner`].
#[allow(clippy::too_many_arguments, clippy::needless_pass_by_value)]
pub fn stream_search_inner_for(
    skill_dir: &Path,
    start_utc: u64,
    end_utc: u64,
    k: usize,
    ef: usize,
    global_index: GlobalIndexHandle,
    device_filter: Option<&str>,
    emit: &dyn Fn(SearchProgress),
    model_backend: &str,
) {
    let labels_db = skill_dir.join(LABELS_FILE);
    let date_dirs = list_date_dirs(skill_dir);

    // ── Collect query embeddings ─────────────────────────────────────────
    // Store index into `date_dirs` to avoid cloning String/PathBuf per embedding.
    let mut query_embs: Vec<(usize, RawEmb)> = Vec::new();
    for (dd_idx, (date, dir)) in date_dirs.iter().enumerate() {
        let db_path = skill_data::eeg_store::db_path(dir);
        if !skill_data::eeg_store::exists(dir) {
            continue;
        }
        let embs = read_embeddings_in_range_filtered(&db_path, start_utc, end_utc, device_filter);
        let _ = date; // used only for db_path
        for emb in embs {
            query_embs.push((dd_idx, emb));
        }
    }
    // (evenly spaced, at most MOST_QUERIES)
    let stride = query_embs.len().div_ceil(MOST_QUERIES).max(1);
    if stride > 1 {
        query_embs = query_embs.into_iter().step_by(stride).collect();
    }
    // ── Decide backend ───────────────────────────────────────────────────
    let global_guard = global_index.as_ref().map(|arc| arc.lock_or_recover());
    let global_idx: Option<&LabeledIndex<Cosine, i64>> = global_guard.as_deref().and_then(|opt| opt.as_ref());
    let global_ready = global_idx.map(|i| !i.is_empty()).unwrap_or(false);

    // (no moments to search, no indexes to make: they take seconds)
    let day_indices: Vec<DayIndex> = if global_ready || query_embs.is_empty() {
        Vec::new()
    } else {
        date_dirs
            .iter()
            .filter_map(|(date, dir)| load_day_index_for(date.clone(), dir.clone(), model_backend))
            .collect()
    };

    let searched_days: Vec<String> = if global_ready {
        date_dirs.iter().map(|(d, _)| d.clone()).collect()
    } else {
        day_indices.iter().map(|d| d.date.clone()).collect()
    };

    let query_count = query_embs.len();
    // A moment is like others elsewhere, not like itself and its neighbours
    // in the stretch searched.
    let outside = |ts: i64| {
        let u = ts_ms_to_unix(ts);
        u < start_utc || u > end_utc
    };

    emit(SearchProgress {
        kind: "started".into(),
        query_count: Some(query_count),
        searched_days: Some(searched_days),
        entry: None,
        total: None,
        error: None,
        done_count: None,
    });

    // Opened once for the search (not for each neighbour: an open is costly),
    // and each neighbour read once (near moments find the same ones).
    type Hydrated = (
        usize,
        Option<String>,
        Option<String>,
        Option<NeighborMetrics>,
        Vec<LabelEntry>,
    );
    let mut stores: std::collections::HashMap<PathBuf, Option<skill_data::duck::Conn>> = Default::default();
    let labels_conn = if skill_data::label_store::LabelStore::exists(skill_dir) {
        open_labels(&labels_db)
    } else {
        None
    };
    let mut hydrated: std::collections::HashMap<i64, Option<Hydrated>> = Default::default();
    let ef = ef.max(MIN_EF).max(k * OVER_ASK);

    for (idx, (_dd_idx, qemb)) in query_embs.iter().enumerate() {
        let ts_unix = skill_data::util::epoch_ts_to_unix(qemb.timestamp);

        let mut candidates: Vec<(String, PathBuf, usize, i64, f32)> = Vec::new();

        if let Some(gidx) = global_idx {
            let hits = gidx.search(&qemb.embedding, k * OVER_ASK, ef);
            let mut kept: Vec<i64> = Vec::with_capacity(k);
            for hit in hits {
                let neighbor_ts = *hit.payload;
                if kept.len() >= k || !outside(neighbor_ts) || !another_moment(&kept, neighbor_ts) {
                    continue;
                }
                kept.push(neighbor_ts);
                let date = date_from_ts(neighbor_ts);
                let dir = skill_dir.join(&date);
                candidates.push((date, dir, hit.id, neighbor_ts, hit.distance));
            }
        } else {
            // Collect with day-index reference; only materialize owned
            // Strings for the top-k candidates that survive.
            let mut raw_candidates: Vec<(usize, usize, i64, f32)> = Vec::new();
            for (di, day) in day_indices.iter().enumerate() {
                if day.index.is_empty() {
                    continue;
                }
                let hits = day.index.search(&qemb.embedding, k * OVER_ASK, ef);
                for (id, ts, distance) in hits.into_iter().filter(|h| outside(h.1)) {
                    raw_candidates.push((di, id, ts, distance));
                }
            }
            raw_candidates.sort_by(|a, b| a.3.partial_cmp(&b.3).unwrap_or(std::cmp::Ordering::Equal));
            // (one moment, one neighbour: the closest of its epochs)
            let mut kept: Vec<i64> = Vec::with_capacity(k);
            for (di, hid, ts, dist) in raw_candidates {
                if kept.len() >= k {
                    break;
                }
                if another_moment(&kept, ts) {
                    kept.push(ts);
                    candidates.push((day_indices[di].date.clone(), day_indices[di].dir.clone(), hid, ts, dist));
                }
            }
        }

        let mut neighbors: Vec<NeighborEntry> = Vec::with_capacity(candidates.len());
        for (date, dir, candidate_hnsw_id, neighbor_ts, distance) in candidates {
            let neighbor_unix = ts_ms_to_unix(neighbor_ts);
            let found = hydrated
                .entry(neighbor_ts)
                .or_insert_with(|| {
                    let store = stores
                        .entry(dir.clone())
                        .or_insert_with(|| skill_data::eeg_store::open_existing(&dir));
                    let (hnsw_id, device_id, device_name, metrics) = match store.as_ref() {
                        // Always hydrate by timestamp to stay robust when a day
                        // index was rebuilt (internal HNSW ids can diverge from
                        // day-store ids). (gone from the store: its recording
                        // was deleted)
                        Some(conn) => {
                            let (hid, did, dn, m) = neighbor_row(conn, neighbor_ts)?;
                            (if hid > 0 { hid as usize } else { candidate_hnsw_id }, did, dn, m)
                        }
                        None => (candidate_hnsw_id, None, None, None),
                    };
                    let labels = labels_conn
                        .as_ref()
                        .map(|c| labels_for(c, neighbor_unix))
                        .unwrap_or_default();
                    Some((hnsw_id, device_id, device_name, metrics, labels))
                })
                .clone();
            let Some((hnsw_id, device_id, device_name, metrics, labels)) = found else {
                continue;
            };
            neighbors.push(NeighborEntry {
                hnsw_id,
                timestamp: neighbor_ts,
                timestamp_unix: neighbor_unix,
                distance,
                date,
                device_id,
                device_name,
                labels,
                metrics,
            });
        }

        let entry = QueryEntry {
            timestamp: qemb.timestamp,
            timestamp_unix: ts_unix,
            neighbors,
        };
        emit(SearchProgress {
            kind: "result".into(),
            entry: Some(entry),
            done_count: Some(idx + 1),
            query_count: None,
            searched_days: None,
            total: None,
            error: None,
        });
    }

    emit(SearchProgress {
        kind: "done".into(),
        total: Some(query_count),
        query_count: None,
        searched_days: None,
        entry: None,
        error: None,
        done_count: None,
    });
}

/// Find which recording session (csv_path) a given timestamp belongs to.
/// Returns session metadata if found.
#[derive(Debug, Serialize)]
pub struct SessionRef {
    pub csv_path: String,
    pub session_start_utc: Option<u64>,
    pub session_end_utc: Option<u64>,
    pub device_name: Option<String>,
}

pub fn find_session_for_timestamp_in(skill_dir: &Path, timestamp_unix: u64, date: &str) -> Option<SessionRef> {
    let day_dir = skill_dir.join(date);
    if !day_dir.exists() {
        return None;
    }

    let rd = std::fs::read_dir(&day_dir).ok()?;
    let mut best: Option<SessionRef> = None;
    let mut best_dist: u64 = u64::MAX;

    for entry in rd.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.ends_with(".json") || !(name.starts_with("exg_") || name.starts_with("muse_")) {
            continue;
        }
        if name.contains("_ppg") || name.contains("_metrics") {
            continue;
        }

        let json_path = entry.path();
        let Ok(text) = std::fs::read_to_string(&json_path) else {
            continue;
        };
        let Ok(meta) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };

        let start = meta.get("session_start_utc").and_then(serde_json::Value::as_u64);
        let end = meta.get("session_end_utc").and_then(serde_json::Value::as_u64);

        if let (Some(s), Some(e)) = (start, end) {
            // Resolve data file: try .parquet first, fall back to .csv.
            let resolve_data_path = |json_name: &str| -> std::path::PathBuf {
                let pq = day_dir.join(json_name.replace(".json", ".parquet"));
                if pq.exists() {
                    pq
                } else {
                    day_dir.join(json_name.replace(".json", ".csv"))
                }
            };

            if timestamp_unix >= s && timestamp_unix <= e {
                let data_path = resolve_data_path(&name);
                return Some(SessionRef {
                    csv_path: data_path.to_string_lossy().to_string(),
                    session_start_utc: start,
                    session_end_utc: end,
                    device_name: meta
                        .get("device_name")
                        .and_then(|v| v.as_str())
                        .map(std::string::ToString::to_string),
                });
            }
            let dist = if timestamp_unix < s {
                s - timestamp_unix
            } else {
                timestamp_unix - e
            };
            if dist < best_dist {
                best_dist = dist;
                let data_path = resolve_data_path(&name);
                best = Some(SessionRef {
                    csv_path: data_path.to_string_lossy().to_string(),
                    session_start_utc: start,
                    session_end_utc: end,
                    device_name: meta
                        .get("device_name")
                        .and_then(|v| v.as_str())
                        .map(std::string::ToString::to_string),
                });
            }
        }
    }

    if best_dist <= 300 {
        best
    } else {
        None
    }
}

// ── Interactive Cross-Modal Search ────────────────────────────────────────────

/// A single node in the interactive search graph.
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct InteractiveGraphNode {
    /// Stable identifier used for edge references.
    pub id: String,
    /// Node layer: "query" | "text_label" | "eeg_point" | "found_label" | "screenshot" | "file_activity" | "meeting"
    pub kind: String,
    /// Human-readable label text (query string / label annotation).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Unix-second timestamp (for EEG points and found labels).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp_unix: Option<u64>,
    /// Cosine distance from the parent node (0 = identical, higher = farther).
    pub distance: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eeg_metrics: Option<NeighborMetrics>,
    /// ID of the parent node that this node was discovered from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    /// 2-D / 3-D PCA projection of the node's text embedding.
    /// All axes are normalised to [-1, 1].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proj_x: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proj_y: Option<f32>,
    /// Third PCA axis for 3-D projection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proj_z: Option<f32>,

    // ── Screenshot-specific fields ────────────────────────────────────────
    /// Relative path to the screenshot image file (screenshot nodes only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    /// Application name at capture time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    /// Window title at capture time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_title: Option<String>,
    /// OCR-extracted text from the screenshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ocr_text: Option<String>,
    /// Cosine similarity between the query text and the OCR text embedding.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ocr_similarity: Option<f32>,

    // ── Session context fields ──────────────────────────────────────────
    /// Session identifier (date + session index) for grouping.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Device name that recorded this epoch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    /// Composite relevance score (0 = best). Combines text similarity, temporal distance, EEG quality.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relevance_score: Option<f32>,

    // ── File activity fields ─────────────────────────────────────────────
    /// File path (file_activity nodes only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    /// Project name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Programming language.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Whether the file was modified during this interaction.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub was_modified: Option<bool>,
    /// Lines added during this interaction.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lines_added: Option<u64>,
    /// Lines removed during this interaction.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lines_removed: Option<u64>,
}

/// A directed edge in the interactive search graph.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct InteractiveGraphEdge {
    pub from_id: String,
    pub to_id: String,
    /// Strength of connection — same scale as the corresponding distance.
    pub distance: f32,
    /// Edge kind: "text_sim" | "eeg_bridge" | "eeg_sim" | "label_prox" | "screenshot_prox" | "ocr_sim" | "file_activity_prox" | "meeting_prox"
    pub kind: String,
}

/// Complete result returned by interactive search.
#[derive(Debug, Serialize)]
pub struct InteractiveSearchResult {
    pub nodes: Vec<InteractiveGraphNode>,
    pub edges: Vec<InteractiveGraphEdge>,
    /// Graphviz DOT source for the same graph.
    pub dot: String,
    /// Pre-rendered SVG – PCA-scatter layout for found_labels (when available).
    pub svg: String,
    /// Pre-rendered SVG – traditional column-per-EEG-parent layout (always present).
    pub svg_col: String,
    /// Pre-rendered SVG – 3-D perspective projection of all nodes including screenshots.
    pub svg_3d: String,
}

pub fn get_labels_near(labels_db: &Path, ts_unix: u64, window_secs: u64) -> Vec<LabelEntry> {
    let Some(conn) = open_labels(labels_db) else {
        return vec![];
    };

    let ts = ts_unix as i64;
    let lo = ts_unix.saturating_sub(window_secs) as i64;
    let hi = (ts_unix.saturating_add(window_secs)) as i64;

    let Ok(mut stmt) = conn.prepare(
        "SELECT id, eeg_start, eeg_end, label_start, label_end, text
         FROM labels
         WHERE (eeg_start <= ?1 AND eeg_end >= ?1)
            OR (eeg_start BETWEEN ?2 AND ?3)
         ORDER BY ABS(CAST(eeg_start AS INTEGER) - ?4)
         LIMIT 5",
    ) else {
        return vec![];
    };

    stmt.query_map(params![ts, lo, hi, ts], |row| {
        Ok(LabelEntry {
            id: row.get(0)?,
            eeg_start: row.get::<_, i64>(1)? as u64,
            eeg_end: row.get::<_, i64>(2)? as u64,
            label_start: row.get::<_, i64>(3)? as u64,
            label_end: row.get::<_, i64>(4)? as u64,
            text: row.get(5)?,
        })
    })
    .map(|rows| rows.flatten().collect())
    .unwrap_or_default()
}

/// Batch fetch labels near any of the given timestamps within `window_secs`.
/// Returns deduplicated labels sorted by distance to the nearest query timestamp.
/// Much more efficient than calling `get_labels_near` per-epoch when you have
/// multiple epochs to check (avoids N separate DB connection opens).
pub fn get_labels_near_batch(labels_db: &Path, timestamps: &[u64], window_secs: u64) -> Vec<LabelEntry> {
    if timestamps.is_empty() {
        return vec![];
    }
    let Some(conn) = open_labels(labels_db) else {
        return vec![];
    };
    let lo = timestamps
        .iter()
        .copied()
        .min()
        .unwrap_or(0)
        .saturating_sub(window_secs) as i64;
    let hi = (timestamps
        .iter()
        .copied()
        .max()
        .unwrap_or(0)
        .saturating_add(window_secs)) as i64;

    let Ok(mut stmt) = conn.prepare(
        "SELECT id, eeg_start, eeg_end, label_start, label_end, text
         FROM labels
         WHERE eeg_start BETWEEN ?1 AND ?2
            OR (eeg_start <= ?2 AND eeg_end >= ?1)
         ORDER BY eeg_start",
    ) else {
        return vec![];
    };

    let mut labels: Vec<LabelEntry> = stmt
        .query_map(params![lo, hi], |row| {
            Ok(LabelEntry {
                id: row.get(0)?,
                eeg_start: row.get::<_, i64>(1)? as u64,
                eeg_end: row.get::<_, i64>(2)? as u64,
                label_start: row.get::<_, i64>(3)? as u64,
                label_end: row.get::<_, i64>(4)? as u64,
                text: row.get(5)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default();

    // Deduplicate by id.
    labels.sort_by_key(|l| l.id);
    labels.dedup_by_key(|l| l.id);
    labels
}

// ── PCA helpers ────────────────────────────────────────────────────────────

/// Fetch the `text_embedding` BLOB for one label (read-only, no metrics).
pub fn get_found_label_embedding(labels_db: &Path, label_id: i64) -> Option<Vec<f32>> {
    let conn = open_labels(labels_db)?;
    let blob: Option<Vec<u8>> = conn
        .query_row(
            "SELECT text_embedding FROM labels WHERE id = ?1",
            params![label_id],
            |row| row.get(0),
        )
        .ok()?;
    let blob = blob?;
    if blob.len() < 4 {
        return None;
    }
    Some(skill_data::util::blob_to_f32(&blob))
}

/// 2-component PCA via covariance-free power iteration.
///
/// Returns one `(x, y)` per input, normalised so every axis spans [-1, 1].
pub fn pca_2d(embeddings: &[Vec<f32>]) -> Vec<(f32, f32)> {
    let n = embeddings.len();
    if n == 0 {
        return vec![];
    }
    if n == 1 {
        return vec![(0.0, 0.0)];
    }
    let d = embeddings[0].len();
    if d < 2 {
        return vec![(0.0, 0.0); n];
    }

    let inv_n = 1.0 / n as f32;
    let mut mean = vec![0f32; d];
    for emb in embeddings {
        for (j, &v) in emb.iter().enumerate() {
            mean[j] += v * inv_n;
        }
    }
    let centered: Vec<Vec<f32>> = embeddings
        .iter()
        .map(|emb| emb.iter().zip(&mean).map(|(&v, &m)| v - m).collect())
        .collect();

    fn dot(a: &[f32], b: &[f32]) -> f32 {
        a.iter().zip(b).map(|(&x, &y)| x * y).sum()
    }

    fn cov_mul(c: &[Vec<f32>], v: &[f32]) -> Vec<f32> {
        let xv: Vec<f32> = c.iter().map(|row| dot(row, v)).collect();
        let mut res = vec![0f32; v.len()];
        for (row, &coeff) in c.iter().zip(&xv) {
            for (r, &x) in res.iter_mut().zip(row) {
                *r += x * coeff;
            }
        }
        let inv = 1.0 / c.len() as f32;
        res.iter_mut().for_each(|x| *x *= inv);
        res
    }

    fn power_iter(c: &[Vec<f32>], mut v: Vec<f32>) -> Vec<f32> {
        for _ in 0..25 {
            v = cov_mul(c, &v);
            let norm = dot(&v, &v).sqrt().max(1e-12);
            v.iter_mut().for_each(|x| *x /= norm);
        }
        v
    }

    let norm0 = dot(&centered[0], &centered[0]).sqrt().max(1e-12);
    let init1: Vec<f32> = centered[0].iter().map(|&v| v / norm0).collect();
    let pc1 = power_iter(&centered, init1);

    let centered2: Vec<Vec<f32>> = centered
        .iter()
        .map(|v| {
            let p = dot(v, &pc1);
            v.iter().zip(&pc1).map(|(&vi, &pi)| vi - p * pi).collect()
        })
        .collect();
    let norm2 = dot(&centered2[0], &centered2[0]).sqrt();
    let init2 = if norm2 > 1e-12 {
        centered2[0].iter().map(|&v| v / norm2).collect::<Vec<_>>()
    } else {
        let mut perp = vec![0f32; d];
        if d > 1 {
            perp[1] = 1.0;
        }
        perp
    };
    let pc2 = power_iter(&centered2, init2);

    let coords: Vec<(f32, f32)> = centered.iter().map(|v| (dot(v, &pc1), dot(v, &pc2))).collect();
    let x_min = coords.iter().map(|&(x, _)| x).fold(f32::MAX, f32::min);
    let x_max = coords.iter().map(|&(x, _)| x).fold(f32::MIN, f32::max);
    let y_min = coords.iter().map(|&(_, y)| y).fold(f32::MAX, f32::min);
    let y_max = coords.iter().map(|&(_, y)| y).fold(f32::MIN, f32::max);
    let xr = (x_max - x_min).max(1e-6);
    let yr = (y_max - y_min).max(1e-6);
    coords
        .iter()
        .map(|&(x, y)| ((x - x_min) / xr * 2.0 - 1.0, (y - y_min) / yr * 2.0 - 1.0))
        .collect()
}

/// 3-component PCA via covariance-free power iteration.
///
/// Returns one `(x, y, z)` per input, normalised so every axis spans [-1, 1].
pub fn pca_3d(embeddings: &[Vec<f32>]) -> Vec<(f32, f32, f32)> {
    let n = embeddings.len();
    if n == 0 {
        return vec![];
    }
    if n == 1 {
        return vec![(0.0, 0.0, 0.0)];
    }
    let d = embeddings[0].len();
    if d < 3 {
        return vec![(0.0, 0.0, 0.0); n];
    }

    let inv_n = 1.0 / n as f32;
    let mut mean = vec![0f32; d];
    for emb in embeddings {
        for (j, &v) in emb.iter().enumerate() {
            mean[j] += v * inv_n;
        }
    }
    let centered: Vec<Vec<f32>> = embeddings
        .iter()
        .map(|emb| emb.iter().zip(&mean).map(|(&v, &m)| v - m).collect())
        .collect();

    fn dot(a: &[f32], b: &[f32]) -> f32 {
        a.iter().zip(b).map(|(&x, &y)| x * y).sum()
    }

    fn cov_mul(c: &[Vec<f32>], v: &[f32]) -> Vec<f32> {
        let xv: Vec<f32> = c.iter().map(|row| dot(row, v)).collect();
        let mut res = vec![0f32; v.len()];
        for (row, &coeff) in c.iter().zip(&xv) {
            for (r, &x) in res.iter_mut().zip(row) {
                *r += x * coeff;
            }
        }
        let inv = 1.0 / c.len() as f32;
        res.iter_mut().for_each(|x| *x *= inv);
        res
    }

    fn power_iter(c: &[Vec<f32>], mut v: Vec<f32>) -> Vec<f32> {
        for _ in 0..25 {
            v = cov_mul(c, &v);
            let norm = dot(&v, &v).sqrt().max(1e-12);
            v.iter_mut().for_each(|x| *x /= norm);
        }
        v
    }

    fn deflate(centered: &[Vec<f32>], pc: &[f32]) -> Vec<Vec<f32>> {
        centered
            .iter()
            .map(|v| {
                let p = dot(v, pc);
                v.iter().zip(pc).map(|(&vi, &pi)| vi - p * pi).collect()
            })
            .collect()
    }

    fn init_vec(centered: &[Vec<f32>], d: usize) -> Vec<f32> {
        let norm = dot(&centered[0], &centered[0]).sqrt().max(1e-12);
        centered[0]
            .iter()
            .map(|&v| v / norm)
            .collect::<Vec<_>>()
            .into_iter()
            .chain(std::iter::repeat(0.0))
            .take(d)
            .collect()
    }

    let pc1 = power_iter(&centered, init_vec(&centered, d));
    let deflated1 = deflate(&centered, &pc1);

    let norm2 = dot(&deflated1[0], &deflated1[0]).sqrt();
    let init2 = if norm2 > 1e-12 {
        deflated1[0].iter().map(|&v| v / norm2).collect::<Vec<_>>()
    } else {
        let mut perp = vec![0f32; d];
        perp[1] = 1.0;
        perp
    };
    let pc2 = power_iter(&deflated1, init2);
    let deflated2 = deflate(&deflated1, &pc2);

    let norm3 = dot(&deflated2[0], &deflated2[0]).sqrt();
    let init3 = if norm3 > 1e-12 {
        deflated2[0].iter().map(|&v| v / norm3).collect::<Vec<_>>()
    } else {
        let mut perp = vec![0f32; d];
        perp[2] = 1.0;
        perp
    };
    let pc3 = power_iter(&deflated2, init3);

    let coords: Vec<(f32, f32, f32)> = centered
        .iter()
        .map(|v| (dot(v, &pc1), dot(v, &pc2), dot(v, &pc3)))
        .collect();

    let x_min = coords.iter().map(|c| c.0).fold(f32::MAX, f32::min);
    let x_max = coords.iter().map(|c| c.0).fold(f32::MIN, f32::max);
    let y_min = coords.iter().map(|c| c.1).fold(f32::MAX, f32::min);
    let y_max = coords.iter().map(|c| c.1).fold(f32::MIN, f32::max);
    let z_min = coords.iter().map(|c| c.2).fold(f32::MAX, f32::min);
    let z_max = coords.iter().map(|c| c.2).fold(f32::MIN, f32::max);
    let xr = (x_max - x_min).max(1e-6);
    let yr = (y_max - y_min).max(1e-6);
    let zr = (z_max - z_min).max(1e-6);

    coords
        .iter()
        .map(|&(x, y, z)| {
            (
                (x - x_min) / xr * 2.0 - 1.0,
                (y - y_min) / yr * 2.0 - 1.0,
                (z - z_min) / zr * 2.0 - 1.0,
            )
        })
        .collect()
}

// ── File save helpers ─────────────────────────────────────────────────────────

/// Sanitise a query string for use as part of a filename.
pub fn query_slug(query: &str, max: usize) -> String {
    query
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .take(max)
        .collect::<String>()
        .trim()
        .replace(' ', "_")
        .to_lowercase()
}

/// `YYYYMMDD_HHMMSS` timestamp from a Unix second value (UTC).
pub fn file_ts(secs: u64) -> String {
    let tod = secs % 86400;
    let h = tod / 3600;
    let m = (tod % 3600) / 60;
    let s = tod % 60;
    let z = (secs / 86400) as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = if mo <= 2 { y + 1 } else { y };
    format!("{yr:04}{mo:02}{d:02}_{h:02}{m:02}{s:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── query_slug ────────────────────────────────────────────────────────

    #[test]
    fn query_slug_basic() {
        assert_eq!(query_slug("Hello World", 50), "hello_world");
    }

    #[test]
    fn query_slug_special_chars_stripped() {
        assert_eq!(query_slug("focus!@#$%^&*()", 50), "focus");
    }

    #[test]
    fn query_slug_max_length() {
        // Takes first 10 chars "this is a ", trims, then replaces spaces → "this_is_a"
        assert_eq!(query_slug("this is a very long query", 10), "this_is_a");
    }

    #[test]
    fn query_slug_preserves_hyphens_underscores() {
        assert_eq!(query_slug("my-cool_query", 50), "my-cool_query");
    }

    #[test]
    fn query_slug_empty() {
        assert_eq!(query_slug("", 50), "");
    }

    // ── file_ts ───────────────────────────────────────────────────────────

    #[test]
    fn file_ts_epoch() {
        // 1970-01-01 00:00:00 UTC
        assert_eq!(file_ts(0), "19700101_000000");
    }

    #[test]
    fn file_ts_known_date() {
        // 2024-01-15 13:30:45 UTC = 1705325445
        assert_eq!(file_ts(1705325445), "20240115_133045");
    }

    #[test]
    fn file_ts_recent() {
        // 2026-03-24 12:00:00 UTC = 1774267200
        let ts = file_ts(1774267200);
        assert!(ts.starts_with("2026"), "expected 2026, got {ts}");
    }

    // ── pca_2d ────────────────────────────────────────────────────────────

    #[test]
    fn pca_2d_empty() {
        assert!(pca_2d(&[]).is_empty());
    }

    #[test]
    fn pca_2d_single_point() {
        let result = pca_2d(&[vec![1.0, 2.0, 3.0]]);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], (0.0, 0.0));
    }

    #[test]
    fn pca_2d_output_length_matches_input() {
        let data = vec![vec![1.0, 0.0, 0.0], vec![0.0, 1.0, 0.0], vec![0.0, 0.0, 1.0]];
        assert_eq!(pca_2d(&data).len(), 3);
    }

    #[test]
    fn pca_2d_points_are_separated() {
        let data = vec![vec![1.0, 0.0, 0.0], vec![0.0, 1.0, 0.0], vec![0.0, 0.0, 1.0]];
        let pts = pca_2d(&data);
        // Not all identical
        assert!(pts.iter().any(|p| *p != pts[0]));
    }

    // ── pca_3d ────────────────────────────────────────────────────────────

    #[test]
    fn pca_3d_output_length_matches_input() {
        let data = vec![
            vec![1.0, 0.0, 0.0],
            vec![0.0, 1.0, 0.0],
            vec![0.0, 0.0, 1.0],
            vec![1.0, 1.0, 1.0],
        ];
        assert_eq!(pca_3d(&data).len(), 4);
    }

    #[test]
    fn pca_3d_empty() {
        assert!(pca_3d(&[]).is_empty());
    }

    #[test]
    fn pca_3d_single_point() {
        let result = pca_3d(&[vec![1.0, 2.0, 3.0]]);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], (0.0, 0.0, 0.0));
    }

    // ── date_from_ts ─────────────────────────────────────────────────────

    #[test]
    fn date_from_ts_extracts_date_prefix() {
        // 14-digit YYYYMMDDHHmmss → divide by 10^6
        assert_eq!(date_from_ts(20260414143000), "20260414");
    }

    #[test]
    fn date_from_ts_epoch() {
        assert_eq!(date_from_ts(19700101000000), "19700101");
    }

    #[test]
    fn date_from_ts_17digit() {
        // 17-digit YYYYMMDDHHmmss×1000 (current stored format) → divide by 10^9
        assert_eq!(date_from_ts(20260427034308000), "20260427");
    }

    #[test]
    fn date_from_ts_unix_ms() {
        // Unix milliseconds (13 digits) → calendar conversion
        // 1777362376000 ms = 2026-04-26 ... UTC
        let result = date_from_ts(1777362376000);
        assert!(result.starts_with("2026"), "expected 2026 date, got {result}");
        assert_eq!(result.len(), 8, "YYYYMMDD must be 8 chars, got {result}");
    }

    // ── ts_ms_to_unix ────────────────────────────────────────────────────

    /// The metrics read in Rust are those SQL read: numbers or numbers as
    /// text, the `_score` names as a fallback, nothing for the rest.
    #[test]
    fn neighbour_metrics_parse_as_sql_read_them() {
        let m =
            metrics_of_json(r#"{"relaxation_score": 61.5, "engagement": "40", "faa": 0.1, "hr": null, "snr": "x"}"#)
                .unwrap();
        assert_eq!((m.relaxation, m.engagement, m.faa), (Some(61.5), Some(40.0), Some(0.1)));
        assert_eq!((m.hr, m.snr, m.mood), (None, None, None));
        assert!(metrics_of_json("not json").is_none());
    }

    #[test]
    fn the_flat_search_finds_the_nearest_exactly() {
        let flat = Flat::new([
            (1, vec![1.0, 0.0]),
            (2, vec![0.0, 1.0]),
            (3, vec![1.0, 1.0]),
            (4, vec![1.0, 0.0, 0.0]), // another size: left out
            (5, vec![-1.0, 0.1]),
        ]);
        assert_eq!(flat.len(), 4);
        let got = flat.search(&[2.0, 0.1], 2);
        assert_eq!(got.iter().map(|h| h.1).collect::<Vec<_>>(), vec![1, 3]);
        assert!(got[0].2 < got[1].2 && got[0].2 >= 0.0);
        assert!(flat.search(&[1.0, 0.0, 0.0], 2).is_empty(), "another size");
        assert_eq!(flat.search(&[1.0, 0.0], 10).len(), 4);
    }

    #[test]
    fn neighbours_within_two_seconds_are_one_moment() {
        let kept = [10_000, 20_000];
        assert!(!another_moment(&kept, 10_000), "the same epoch");
        assert!(!another_moment(&kept, 11_999), "a second later");
        assert!(another_moment(&kept, 12_000));
        assert!(another_moment(&kept, 15_000));
        assert!(another_moment(&[], 1));
    }

    #[test]
    fn ts_ms_to_unix_unix_milliseconds() {
        // 1773576000000 ms = 1773576000 unix seconds (2026-03-15 12:00 UTC)
        assert_eq!(ts_ms_to_unix(1773576000000), 1773576000);
    }

    #[test]
    fn ts_ms_to_unix_yyyymmddhhmmss_format() {
        // 20260315120000000 → YYYYMMDDHHmmss × 1000 → should convert to unix seconds
        let result = ts_ms_to_unix(20260315120000000);
        assert!(result > 1700000000, "expected valid unix ts, got {result}");
    }

    // ── pca_2d additional ────────────────────────────────────────────────

    #[test]
    fn pca_2d_two_points() {
        let data = vec![vec![0.0, 0.0], vec![1.0, 1.0]];
        let pts = pca_2d(&data);
        assert_eq!(pts.len(), 2);
        // Two points should be symmetric around origin
        assert!((pts[0].0 + pts[1].0).abs() < 1e-5);
    }

    #[test]
    fn pca_2d_identical_points() {
        let data = vec![vec![1.0, 2.0, 3.0]; 5];
        let pts = pca_2d(&data);
        assert_eq!(pts.len(), 5);
        // All identical → all projected to same point (may not be exactly 0 due to float)
        for p in &pts {
            assert!((p.0 - pts[0].0).abs() < 1e-5 && (p.1 - pts[0].1).abs() < 1e-5);
        }
    }
}
