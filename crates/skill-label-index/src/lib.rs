// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, version 3 only.
//! Cross-modal label HNSW indices.
//!
//! Two independent indices are maintained:
//!
//! * **Text index** (`label_text_index.hnsw`): one node per label that has a
//!   `text_embedding` in `labels.sqlite`.  Vectors live in the rlx-embed
//!   embedding space (e.g. 768-dim for nomic-embed-text-v1.5).
//!
//!   Query with: an rlx-embed vector from a free-text search string.
//!
//! * **EEG index** (`label_eeg_index.hnsw`): one node per label whose EEG
//!   time window (`eeg_start … eeg_end`) overlaps with at least one recorded
//!   epoch in the daily `eeg.duckdb` stores.  The vector is the *mean-pooled*
//!   EEG embedding across all epochs in that window (zuna-rs space).
//!
//!   Query with: an EEG embedding from the current session or from history.
//!
//! Both indices store `label_id: i64` as the HNSW payload so results can be
//! joined back to `labels.sqlite` for full hydration.

// Links Apple's Accelerate, which is the only BLAS provider left in the graph.
//
// It was added for turbovec 0.4, which needed a BLAS for its rotation GEMM.
// turbovec 1.1 has no dependencies at all and does its own SIMD, so that
// reason is gone — but `ndarray`'s `blas` feature is switched on by neurorvq-rs
// and a handful of rlx-models crates, and `openblas-src` left the graph with
// turbovec 0.4, so this is now what satisfies `cblas_*` at link time on macOS.
// Dropping it therefore does NOT just shed a dependency: it produces undefined
// cblas symbols when the daemon links — and `cargo check` cannot see that, only
// a real build or `cargo test --no-run` can.
#[cfg(all(target_os = "macos", feature = "turboquant-index"))]
extern crate accelerate_src;

use std::{path::Path, sync::Mutex};

use fast_hnsw::{distance::Cosine, labeled::LabeledIndex, Builder};
use serde::Serialize;
use skill_data::duck::params;

use skill_commands::NeighborMetrics;
use skill_constants::{
    HNSW_EF_CONSTRUCTION, HNSW_M, LABELS_FILE, LABEL_CONTEXT_INDEX_FILE, LABEL_CONTEXT_TURBOVEC_INDEX_FILE,
    LABEL_EEG_INDEX_FILE, LABEL_EEG_TURBOVEC_INDEX_FILE, LABEL_TEXT_INDEX_FILE, LABEL_TEXT_TURBOVEC_INDEX_FILE,
};
use skill_data::util::MutexExt;

// Local aliases for readability.
const TEXT_INDEX_FILE: &str = LABEL_TEXT_INDEX_FILE;
const CONTEXT_INDEX_FILE: &str = LABEL_CONTEXT_INDEX_FILE;
const EEG_INDEX_FILE: &str = LABEL_EEG_INDEX_FILE;
const TEXT_TURBOVEC_INDEX_FILE: &str = LABEL_TEXT_TURBOVEC_INDEX_FILE;
const CONTEXT_TURBOVEC_INDEX_FILE: &str = LABEL_CONTEXT_TURBOVEC_INDEX_FILE;
const EEG_TURBOVEC_INDEX_FILE: &str = LABEL_EEG_TURBOVEC_INDEX_FILE;
const HNSW_EF: usize = HNSW_EF_CONSTRUCTION;
#[cfg(feature = "turboquant-index")]
const TURBOVEC_BIT_WIDTH: usize = 4;

/// Whether to build/load/update TurboVec indices.
///
/// HNSW-only users never touch OpenBLAS. TurboVec is maintained when it is the
/// preferred search backend, or when on-disk TurboVec files already exist (e.g.
/// after switching back from a benchmark or a prior TurboQuant session).
#[cfg(feature = "turboquant-index")]
fn maintain_turbovec_indices(state: &LabelIndexState, skill_dir: &Path) -> bool {
    if state.preferred_backend() == LabelIndexBackend::TurboVec {
        return true;
    }
    [
        TEXT_TURBOVEC_INDEX_FILE,
        CONTEXT_TURBOVEC_INDEX_FILE,
        EEG_TURBOVEC_INDEX_FILE,
    ]
    .iter()
    .any(|name| skill_dir.join(name).exists())
}

fn fresh_index() -> LabeledIndex<Cosine, i64> {
    Builder::new().m(HNSW_M).ef_construction(HNSW_EF).build_labeled(Cosine)
}

fn load_or_fresh(path: &Path) -> LabeledIndex<Cosine, i64> {
    if path.exists() {
        match LabeledIndex::load(path, Cosine) {
            Ok(idx) => {
                eprintln!("[label_idx] loaded {} ({} nodes)", path.display(), idx.len());
                idx
            }
            Err(e) => {
                eprintln!("[label_idx] load failed ({e}), starting fresh");
                fresh_index()
            }
        }
    } else {
        fresh_index()
    }
}

/// Find the most common dimension among a set of embedding lengths.
/// Returns `None` if the iterator is empty.
fn dominant_dim(dims: impl Iterator<Item = usize>) -> Option<usize> {
    let mut counts = std::collections::HashMap::<usize, usize>::new();
    for d in dims {
        if d > 0 {
            *counts.entry(d).or_default() += 1;
        }
    }
    counts.into_iter().max_by_key(|&(_, c)| c).map(|(d, _)| d)
}

/// Insert into an HNSW index only if the dimension matches (or the index is
/// empty).  Returns `true` if inserted, `false` if skipped due to mismatch.
fn safe_insert(
    idx: &mut LabeledIndex<Cosine, i64>,
    emb: Vec<f32>,
    label_id: i64,
    expected_dim: &mut Option<usize>,
) -> bool {
    if emb.is_empty() {
        return false;
    }
    let dim = emb.len();
    match *expected_dim {
        None => {
            *expected_dim = Some(dim);
            idx.insert(emb, label_id);
            true
        }
        Some(d) if d == dim => {
            idx.insert(emb, label_id);
            true
        }
        Some(d) => {
            eprintln!("[label_idx] skipping label {label_id}: dim {dim} != expected {d}");
            false
        }
    }
}

/// Check if a query vector matches the index dimension before searching.
/// Returns empty results on mismatch instead of panicking.
fn safe_search<'a>(
    idx: &'a LabeledIndex<Cosine, i64>,
    query: &[f32],
    k: usize,
    ef: usize,
) -> Vec<fast_hnsw::labeled::LabeledResult<'a, i64>> {
    if idx.is_empty() || query.is_empty() {
        return vec![];
    }
    // Check dimension before searching to avoid a panic inside fast_hnsw.
    if let Some(dim) = idx.inner.dim() {
        if query.len() != dim {
            eprintln!(
                "[label_idx] search skipped: query dim {} != index dim {dim}",
                query.len()
            );
            return vec![];
        }
    }
    idx.search(query, k, ef.max(k))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LabelIndexBackend {
    Hnsw,
    TurboVec,
}

impl LabelIndexBackend {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "hnsw" | "fast-hnsw" | "fast_hnsw" => Some(Self::Hnsw),
            "turboquant" | "turbo-quant" | "turbo_quant" | "turbovec" | "turbo_vec" | "tv" => Some(Self::TurboVec),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hnsw => "hnsw",
            Self::TurboVec => "turboquant",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct BackendCounts {
    pub text_nodes: usize,
    pub context_nodes: usize,
    pub eeg_nodes: usize,
}

/// Per-component on-disk size of a single index backend.
#[derive(Clone, Debug, Default, Serialize)]
pub struct BackendFootprint {
    pub text_bytes: u64,
    pub context_bytes: u64,
    pub eeg_bytes: u64,
}

impl BackendFootprint {
    pub fn total(&self) -> u64 {
        self.text_bytes
            .saturating_add(self.context_bytes)
            .saturating_add(self.eeg_bytes)
    }
}

/// Disk footprint of every label-index file under `skill_dir`.
///
/// Sizes are bytes on disk for the persisted index files; this is also the
/// approximate mmap footprint for the TurboVec backend (which loads via mmap)
/// and an upper bound on the resident heap for HNSW (which fully deserializes).
#[derive(Clone, Debug, Default, Serialize)]
pub struct LabelIndexMemory {
    pub hnsw: BackendFootprint,
    pub turbovec: BackendFootprint,
    pub total_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct LabelSearchBenchmark {
    pub backend: &'static str,
    pub available: bool,
    pub elapsed_us: u128,
    pub results: Vec<LabelNeighbor>,
}

#[derive(Debug, Serialize)]
pub struct LabelSearchBenchmarkComparison {
    pub top_match: bool,
    pub overlap_count: usize,
    pub overlap_ratio: f32,
    pub avg_distance_delta: f32,
    pub max_distance_delta: f32,
    pub close: bool,
    pub min_overlap_ratio: f32,
    pub max_allowed_distance_delta: f32,
}

#[cfg(feature = "turboquant-index")]
type TurboIndex = turbovec::IdMapIndex;

#[cfg(feature = "turboquant-index")]
fn turbovec_supported_dim(dim: usize) -> bool {
    dim >= 8 && dim % 8 == 0
}

#[cfg(feature = "turboquant-index")]
fn load_turbovec(path: &Path, label: &str) -> Option<TurboIndex> {
    if !path.exists() {
        return None;
    }
    match TurboIndex::load(path) {
        Ok(idx) => {
            idx.prepare();
            eprintln!("[label_idx] loaded {label} TurboVec from {}", path.display());
            Some(idx)
        }
        Err(e) => {
            // Expected once per index after the turbovec 0.4 -> 1.1 bump: 0.4
            // wrote format v2 and 1.1 reads only v7/v8, so the error names the
            // version. Harmless — the caller falls back to HNSW for this run
            // and `rebuild` overwrites the file with a v8 one.
            eprintln!("[label_idx] {label} TurboVec load failed ({e}), using HNSW fallback");
            None
        }
    }
}

// ── State ─────────────────────────────────────────────────────────────────────

pub struct LabelIndexState {
    pub text: Mutex<Option<LabeledIndex<Cosine, i64>>>,
    pub context: Mutex<Option<LabeledIndex<Cosine, i64>>>,
    pub eeg: Mutex<Option<LabeledIndex<Cosine, i64>>>,
    preferred_backend: Mutex<LabelIndexBackend>,
    #[cfg(feature = "turboquant-index")]
    text_turbovec: Mutex<Option<TurboIndex>>,
    #[cfg(feature = "turboquant-index")]
    context_turbovec: Mutex<Option<TurboIndex>>,
    #[cfg(feature = "turboquant-index")]
    eeg_turbovec: Mutex<Option<TurboIndex>>,
    turbovec_counts: Mutex<BackendCounts>,
}

impl Default for LabelIndexState {
    fn default() -> Self {
        Self {
            text: Mutex::new(None),
            context: Mutex::new(None),
            eeg: Mutex::new(None),
            preferred_backend: Mutex::new(LabelIndexBackend::Hnsw),
            #[cfg(feature = "turboquant-index")]
            text_turbovec: Mutex::new(None),
            #[cfg(feature = "turboquant-index")]
            context_turbovec: Mutex::new(None),
            #[cfg(feature = "turboquant-index")]
            eeg_turbovec: Mutex::new(None),
            turbovec_counts: Mutex::new(BackendCounts {
                text_nodes: 0,
                context_nodes: 0,
                eeg_nodes: 0,
            }),
        }
    }
}

impl LabelIndexState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_preferred_backend(&self, backend: LabelIndexBackend) {
        *self.preferred_backend.lock_or_recover() = backend;
    }

    pub fn preferred_backend(&self) -> LabelIndexBackend {
        *self.preferred_backend.lock_or_recover()
    }

    pub fn hnsw_counts(&self) -> BackendCounts {
        BackendCounts {
            text_nodes: self.text.lock_or_recover().as_ref().map_or(0, |i| i.len()),
            context_nodes: self.context.lock_or_recover().as_ref().map_or(0, |i| i.len()),
            eeg_nodes: self.eeg.lock_or_recover().as_ref().map_or(0, |i| i.len()),
        }
    }

    pub fn turbovec_counts(&self) -> BackendCounts {
        self.turbovec_counts.lock_or_recover().clone()
    }

    /// Inspect on-disk footprint of every label-index file under `skill_dir`.
    /// Cheap (three stat calls per backend); safe to call from request paths.
    pub fn memory_footprint(&self, skill_dir: &Path) -> LabelIndexMemory {
        let file_size = |p: &Path| -> u64 { std::fs::metadata(p).map(|m| m.len()).unwrap_or(0) };
        let hnsw = BackendFootprint {
            text_bytes: file_size(&skill_dir.join(TEXT_INDEX_FILE)),
            context_bytes: file_size(&skill_dir.join(CONTEXT_INDEX_FILE)),
            eeg_bytes: file_size(&skill_dir.join(EEG_INDEX_FILE)),
        };
        let turbovec = BackendFootprint {
            text_bytes: file_size(&skill_dir.join(TEXT_TURBOVEC_INDEX_FILE)),
            context_bytes: file_size(&skill_dir.join(CONTEXT_TURBOVEC_INDEX_FILE)),
            eeg_bytes: file_size(&skill_dir.join(EEG_TURBOVEC_INDEX_FILE)),
        };
        let total_bytes = hnsw.total().saturating_add(turbovec.total());
        LabelIndexMemory {
            hnsw,
            turbovec,
            total_bytes,
        }
    }

    /// Load (or create) all three indices from `skill_dir`.  Called on startup.
    pub fn load(&self, skill_dir: &Path) {
        let text_path = skill_dir.join(TEXT_INDEX_FILE);
        let context_path = skill_dir.join(CONTEXT_INDEX_FILE);
        let eeg_path = skill_dir.join(EEG_INDEX_FILE);
        *self.text.lock_or_recover() = Some(load_or_fresh(&text_path));
        *self.context.lock_or_recover() = Some(load_or_fresh(&context_path));
        *self.eeg.lock_or_recover() = Some(load_or_fresh(&eeg_path));

        #[cfg(feature = "turboquant-index")]
        if maintain_turbovec_indices(self, skill_dir) {
            *self.text_turbovec.lock_or_recover() = load_turbovec(&skill_dir.join(TEXT_TURBOVEC_INDEX_FILE), "text");
            *self.context_turbovec.lock_or_recover() =
                load_turbovec(&skill_dir.join(CONTEXT_TURBOVEC_INDEX_FILE), "context");
            *self.eeg_turbovec.lock_or_recover() = load_turbovec(&skill_dir.join(EEG_TURBOVEC_INDEX_FILE), "eeg");
            refresh_turbovec_counts_from_db(skill_dir, self);
        }
    }
}

// ── Result types ──────────────────────────────────────────────────────────────

/// One label returned by either index search, fully hydrated.
#[derive(Debug, Serialize, Clone)]
pub struct LabelNeighbor {
    pub label_id: i64,
    pub text: String,
    pub context: String,
    pub eeg_start: u64,
    pub eeg_end: u64,
    pub created_at: u64,
    /// Embedding model code that produced `text_embedding` / `context_embedding`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embedding_model: Option<String>,
    /// Cosine distance in the queried space (0 = identical, 2 = opposite).
    pub distance: f32,
    /// Mean EEG metrics averaged across the label's EEG time window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eeg_metrics: Option<NeighborMetrics>,
}

/// Statistics returned after a (re-)build.
#[derive(Debug, Serialize)]
pub struct RebuildStats {
    pub text_nodes: usize,
    pub eeg_nodes: usize,
    /// Labels that had no EEG data in their time window.
    pub eeg_skipped: usize,
}

// ── Low-level helpers ─────────────────────────────────────────────────────────

// Shared blob→f32 helper from skill-data; also removes the date_dirs wrapper.
use skill_data::util::blob_to_f32;

/// Fetch EEG embeddings from every day store whose date overlaps
/// `[eeg_start, eeg_end]` (unix seconds) and return their component-wise mean.
/// Returns `None` if no epochs exist in that window.
pub fn mean_eeg_for_window(skill_dir: &Path, eeg_start: u64, eeg_end: u64) -> Option<Vec<f32>> {
    // Epoch timestamps in the DB use two formats:
    // - Unix milliseconds (e.g. 1775512050594)
    // - YYYYMMDDHHmmss × 1000 (e.g. 20260413234815000)
    // Labels store eeg_start/eeg_end as Unix seconds.
    // Query both ranges to match both formats.
    // Widen window by ±30s to catch nearby epochs.
    // EEG epochs are typically 5s apart so ±30s ensures we catch nearby data
    // even for labels with narrow time windows.
    let pad: u64 = 30;
    let r = skill_data::util::DualTimestampRange::from_unix_secs(eeg_start.saturating_sub(pad), eeg_end + pad);

    let mut sum: Vec<f32> = Vec::new();
    let mut count = 0usize;

    for (_date, dir) in skill_data::util::date_dirs(skill_dir) {
        // ── 1. Try the day store's embeddings first ──────────────────────
        {
            if let Some(conn) = skill_data::eeg_store::open_existing(&dir) {
                if let Ok(mut stmt) = conn.prepare(&format!(
                    "SELECT eeg_embedding FROM embeddings \
                         WHERE eeg_embedding IS NOT NULL AND octet_length(eeg_embedding) >= 4 \
                           AND ({})",
                    skill_data::util::DualTimestampRange::WHERE_CLAUSE
                )) {
                    if let Ok(mapped) = stmt.query_map(
                        params![
                            r.unix_ms_start,
                            r.unix_ms_end,
                            r.dt14_start,
                            r.dt14_end,
                            r.dt17_start,
                            r.dt17_end
                        ],
                        |row| row.get::<_, Vec<u8>>(0),
                    ) {
                        for blob in mapped.filter_map(std::result::Result::ok) {
                            let v = blob_to_f32(&blob);
                            if v.is_empty() {
                                continue;
                            }
                            if sum.is_empty() {
                                sum.resize(v.len(), 0.0);
                            }
                            if v.len() != sum.len() {
                                continue;
                            }
                            for (s, &x) in sum.iter_mut().zip(v.iter()) {
                                *s += x;
                            }
                            count += 1;
                        }
                    }
                }
            }
            // If SQLite found results for this day, skip HNSW fallback.
            if count > 0 {
                continue;
            }
        }

        // ── 2. Fallback: scan per-day HNSW file ─────────────────────────
        // Old data may have embeddings only in eeg_embeddings.hnsw with
        // timestamp payloads but no eeg_embedding column in SQLite.
        let hnsw_path = dir.join(skill_constants::HNSW_INDEX_FILE);
        if !hnsw_path.exists() {
            continue;
        }
        let Ok(idx) = LabeledIndex::<Cosine, i64>::load_mmap(&hnsw_path, Cosine) else {
            continue;
        };
        for i in 0..idx.len() {
            let ts = *idx.get_payload(i);
            // Payload timestamps can be Unix ms, YYYYMMDDHHmmss, or YYYYMMDDHHmmss×1000.
            let in_unix = ts >= r.unix_ms_start && ts <= r.unix_ms_end;
            let in_dt14 = ts >= r.dt14_start && ts <= r.dt14_end;
            let in_dt17 = ts >= r.dt17_start && ts <= r.dt17_end;
            if !in_unix && !in_dt14 && !in_dt17 {
                continue;
            }
            let emb = idx.get_embedding(i);
            if emb.is_empty() {
                continue;
            }
            if sum.is_empty() {
                sum.resize(emb.len(), 0.0);
            }
            if emb.len() != sum.len() {
                continue;
            }
            for (s, &x) in sum.iter_mut().zip(emb.iter()) {
                *s += x;
            }
            count += 1;
        }
    }

    if count == 0 {
        return None;
    }
    let scale = 1.0 / count as f32;
    Some(sum.iter().map(|&s| s * scale).collect())
}

/// Fetch EEG metrics averaged over `[eeg_start, eeg_end]` for label hydration.
fn mean_metrics_for_window(skill_dir: &Path, eeg_start: u64, eeg_end: u64) -> Option<NeighborMetrics> {
    let r = skill_data::util::DualTimestampRange::from_unix_secs(eeg_start, eeg_end);

    // Accumulators
    let mut relax = 0f64;
    let mut engage = 0f64;
    let mut faa = 0f64;
    let mut tar = 0f64;
    let mut mood = 0f64;
    let mut meditation = 0f64;
    let mut cog_load = 0f64;
    let mut drowsy = 0f64;
    let mut hr = 0f64;
    let mut snr = 0f64;
    let mut rel_alpha = 0f64;
    let mut rel_beta = 0f64;
    let mut rel_theta = 0f64;
    let mut count = 0u64;

    for (_date, dir) in skill_data::util::date_dirs(skill_dir) {
        let Some(conn) = skill_data::eeg_store::open_existing(&dir) else {
            continue;
        };

        let Ok(mut stmt) = conn.prepare(&format!(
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
                    TRY_CAST(json_extract_string(metrics_json, '$.rel_theta') AS DOUBLE)
             FROM embeddings WHERE {}",
            skill_data::util::DualTimestampRange::WHERE_CLAUSE
        )) else {
            continue;
        };

        let _ = stmt
            .query_map(
                params![
                    r.unix_ms_start,
                    r.unix_ms_end,
                    r.dt14_start,
                    r.dt14_end,
                    r.dt17_start,
                    r.dt17_end
                ],
                |row| {
                    let g = |i: usize| row.get::<_, Option<f64>>(i).unwrap_or(None).unwrap_or(0.0);
                    relax += g(0);
                    engage += g(1);
                    faa += g(2);
                    tar += g(3);
                    mood += g(4);
                    meditation += g(5);
                    cog_load += g(6);
                    drowsy += g(7);
                    hr += g(8);
                    snr += g(9);
                    rel_alpha += g(10);
                    rel_beta += g(11);
                    rel_theta += g(12);
                    count += 1;
                    Ok(())
                },
            )
            .map(|rows| rows.for_each(drop));
    }

    if count == 0 {
        return None;
    }
    let n = count as f64;
    Some(NeighborMetrics {
        relaxation: Some(relax / n),
        engagement: Some(engage / n),
        faa: Some(faa / n),
        tar: Some(tar / n),
        mood: Some(mood / n),
        meditation: Some(meditation / n),
        cognitive_load: Some(cog_load / n),
        drowsiness: Some(drowsy / n),
        hr: if hr > 0.0 { Some(hr / n) } else { None },
        snr: if snr > 0.0 { Some(snr / n) } else { None },
        rel_alpha: Some(rel_alpha / n),
        rel_beta: Some(rel_beta / n),
        rel_theta: Some(rel_theta / n),
        // indices and consciousness metrics are not aggregated
        // in the label-context query (they require per-epoch data from the
        // embeddings table, not the label store). Set to None here.
        migraine_index: None,
        consciousness_lzc: None,
        consciousness_wakefulness: None,
        consciousness_integration: None,
    })
}

// ── Row type for labels.sqlite ────────────────────────────────────────────────

struct LabelRow {
    id: i64,
    text: String,
    context: String,
    eeg_start: u64,
    eeg_end: u64,
    created_at: u64,
    embedding_model: Option<String>,
    text_embedding: Option<Vec<f32>>,
    context_embedding: Option<Vec<f32>>,
}

/// Connection to the label database that `labels_db` names.
fn open_labels(labels_db: &Path) -> Option<skill_data::duck::Conn> {
    skill_data::label_store::LabelStore::connect(labels_db.parent()?)
}

/// Whether the label database `labels_db` names exists (current or legacy).
fn labels_exist(labels_db: &Path) -> bool {
    labels_db
        .parent()
        .is_some_and(skill_data::label_store::LabelStore::exists)
}

fn read_label_rows(labels_db: &Path) -> Vec<LabelRow> {
    let Some(conn) = open_labels(labels_db) else {
        return vec![];
    };

    let mut stmt = match conn.prepare(
        "SELECT id, text, context, eeg_start, eeg_end, created_at,
                embedding_model, text_embedding, context_embedding
         FROM labels",
    ) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[label_idx] prepare: {e}");
            return vec![];
        }
    };

    stmt.query_map([], |row| {
        Ok(LabelRow {
            id: row.get(0)?,
            text: row.get(1)?,
            context: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
            eeg_start: row.get::<_, i64>(3)? as u64,
            eeg_end: row.get::<_, i64>(4)? as u64,
            created_at: row.get::<_, i64>(5)? as u64,
            embedding_model: row.get(6)?,
            text_embedding: row.get::<_, Option<Vec<u8>>>(7)?.map(|b| blob_to_f32(&b)),
            context_embedding: row.get::<_, Option<Vec<u8>>>(8)?.map(|b| blob_to_f32(&b)),
        })
    })
    .map(|rows| rows.filter_map(std::result::Result::ok).collect())
    .unwrap_or_default()
}

fn fetch_label_by_id(labels_db: &Path, label_id: i64) -> Option<LabelRow> {
    let conn = open_labels(labels_db)?;
    conn.query_row(
        "SELECT id, text, context, eeg_start, eeg_end, created_at,
                embedding_model, text_embedding, context_embedding
         FROM labels WHERE id = ?1",
        params![label_id],
        |row| {
            Ok(LabelRow {
                id: row.get(0)?,
                text: row.get(1)?,
                context: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                eeg_start: row.get::<_, i64>(3)? as u64,
                eeg_end: row.get::<_, i64>(4)? as u64,
                created_at: row.get::<_, i64>(5)? as u64,
                embedding_model: row.get(6)?,
                text_embedding: row.get::<_, Option<Vec<u8>>>(7)?.map(|b| blob_to_f32(&b)),
                context_embedding: row.get::<_, Option<Vec<u8>>>(8)?.map(|b| blob_to_f32(&b)),
            })
        },
    )
    .ok()
}

fn hydrate(row: LabelRow, distance: f32, skill_dir: &Path) -> LabelNeighbor {
    let eeg_metrics = mean_metrics_for_window(skill_dir, row.eeg_start, row.eeg_end);
    LabelNeighbor {
        label_id: row.id,
        text: row.text,
        context: row.context,
        eeg_start: row.eeg_start,
        eeg_end: row.eeg_end,
        created_at: row.created_at,
        embedding_model: row.embedding_model,
        distance,
        eeg_metrics,
    }
}

fn hydrate_hits(hits: Vec<(i64, f32)>, labels_db: &Path, skill_dir: &Path) -> Vec<LabelNeighbor> {
    hits.into_iter()
        .filter_map(|(label_id, distance)| {
            let row = fetch_label_by_id(labels_db, label_id)?;
            Some(hydrate(row, distance, skill_dir))
        })
        .collect()
}

fn hnsw_search_hits(idx: &LabeledIndex<Cosine, i64>, query: &[f32], k: usize, ef: usize) -> Vec<(i64, f32)> {
    safe_search(idx, query, k, ef)
        .into_iter()
        .map(|hit| (*hit.payload, hit.distance))
        .collect()
}

#[cfg(feature = "turboquant-index")]
fn turbovec_score_to_distance(score: f32) -> f32 {
    (1.0 - score).clamp(0.0, 2.0)
}

#[cfg(feature = "turboquant-index")]
fn turbovec_search_hits(idx: &TurboIndex, query: &[f32], k: usize) -> Option<Vec<(i64, f32)>> {
    if query.is_empty() || k == 0 {
        return Some(vec![]);
    }
    // `dim()` is deprecated in turbovec 1.1 — it answers 0 for a lazy index,
    // which is the wrong number to do arithmetic or print — and `dim_opt` was
    // already being called on the line above, so reuse it.
    let index_dim = idx.dim_opt()?;
    if index_dim != query.len() {
        eprintln!(
            "[label_idx] TurboVec search skipped: query dim {} != index dim {index_dim}",
            query.len(),
        );
        return Some(vec![]);
    }
    let (scores, ids) = idx.search(query, k);
    Some(
        ids.into_iter()
            .zip(scores)
            .map(|(id, score)| (id as i64, turbovec_score_to_distance(score)))
            .collect(),
    )
}

#[cfg(feature = "turboquant-index")]
fn build_turbovec_from_embeddings(
    rows: impl Iterator<Item = (i64, Vec<f32>)>,
    expected_dim: Option<usize>,
    tag: &str,
) -> (Option<TurboIndex>, usize) {
    let Some(dim) = expected_dim else { return (None, 0) };
    if !turbovec_supported_dim(dim) {
        eprintln!("[label_idx] {tag} TurboVec disabled: dim {dim} must be >= 8 and a multiple of 8");
        return (None, 0);
    }

    let mut flat = Vec::new();
    let mut ids = Vec::new();
    for (label_id, emb) in rows {
        if label_id < 0 || emb.len() != dim {
            continue;
        }
        flat.extend_from_slice(&emb);
        ids.push(label_id as u64);
    }
    if ids.is_empty() {
        return (None, 0);
    }

    // Fallible since turbovec 1.1: `new` rejects a bit width outside 2..=4 or
    // a dim that is not a positive multiple of 8 (both already screened above,
    // so this is belt-and-braces), and `add` rejects a dim mismatch.
    let mut idx = match TurboIndex::new(dim, TURBOVEC_BIT_WIDTH) {
        Ok(idx) => idx,
        Err(e) => {
            eprintln!("[label_idx] {tag} TurboVec disabled: {e}");
            return (None, 0);
        }
    };
    if let Err(e) = idx.add_with_ids(&flat, &ids) {
        eprintln!("[label_idx] {tag} TurboVec disabled: add failed ({e})");
        return (None, 0);
    }
    idx.prepare();
    let len = ids.len();
    (Some(idx), len)
}

#[cfg(feature = "turboquant-index")]
fn save_turbovec(idx: &TurboIndex, path: &Path, tag: &str) {
    if let Err(e) = idx.write(path) {
        eprintln!("[label_idx] {tag} TurboVec save: {e}");
    }
}

#[cfg(feature = "turboquant-index")]
fn refresh_turbovec_counts_from_db(skill_dir: &Path, state: &LabelIndexState) {
    let labels_db = skill_dir.join(LABELS_FILE);
    if !labels_exist(&labels_db) {
        *state.turbovec_counts.lock_or_recover() = BackendCounts {
            text_nodes: 0,
            context_nodes: 0,
            eeg_nodes: 0,
        };
        return;
    }

    let rows = read_label_rows(&labels_db);
    let text_dim = state
        .text_turbovec
        .lock_or_recover()
        .as_ref()
        .and_then(|idx| idx.dim_opt());
    let context_dim = state
        .context_turbovec
        .lock_or_recover()
        .as_ref()
        .and_then(|idx| idx.dim_opt());
    let eeg_dim = state
        .eeg_turbovec
        .lock_or_recover()
        .as_ref()
        .and_then(|idx| idx.dim_opt());

    let text_nodes = text_dim.map_or(0, |dim| {
        rows.iter()
            .filter(|r| r.id >= 0 && r.text_embedding.as_ref().is_some_and(|e| e.len() == dim))
            .count()
    });
    let context_nodes = context_dim.map_or(0, |dim| {
        rows.iter()
            .filter(|r| r.id >= 0 && r.context_embedding.as_ref().is_some_and(|e| e.len() == dim))
            .count()
    });
    let eeg_nodes = eeg_dim.map_or(0, |_| 0);
    *state.turbovec_counts.lock_or_recover() = BackendCounts {
        text_nodes,
        context_nodes,
        eeg_nodes,
    };
}

#[cfg(feature = "turboquant-index")]
fn try_insert_turbovec(
    slot: &Mutex<Option<TurboIndex>>,
    len_slot: &mut usize,
    emb: &[f32],
    label_id: i64,
    save_path: &Path,
    tag: &str,
) -> bool {
    if emb.is_empty() {
        return true;
    }
    if label_id < 0 || !turbovec_supported_dim(emb.len()) {
        return false;
    }

    let mut guard = slot.lock_or_recover();
    if guard.is_none() {
        match TurboIndex::new(emb.len(), TURBOVEC_BIT_WIDTH) {
            Ok(idx) => *guard = Some(idx),
            Err(e) => {
                eprintln!("[label_idx] {tag} TurboVec unavailable for label {label_id}: {e}");
                return false;
            }
        }
    }

    let Some(idx) = guard.as_mut() else { return false };
    if let Some(dim) = idx.dim_opt() {
        if dim != emb.len() {
            eprintln!(
                "[label_idx] {tag} TurboVec dim mismatch for label {label_id}: {} != index {dim}",
                emb.len()
            );
            return false;
        }
    }
    let id = label_id as u64;
    let is_new = !idx.contains(id);
    if !is_new {
        idx.remove(id);
    }
    if let Err(e) = idx.add_with_ids(emb, &[id]) {
        eprintln!("[label_idx] {tag} TurboVec add failed for label {label_id}: {e}");
        return false;
    }
    // Counted only once the add landed: incrementing before it (as this did)
    // left the reported node count one ahead of the index on any failure.
    if is_new {
        *len_slot += 1;
    }
    idx.prepare();
    save_turbovec(idx, save_path, tag);
    true
}

// ── Public API ────────────────────────────────────────────────────────────────

/// (Re-)build both HNSW indices from the current state of `labels.sqlite`.
///
/// The text index is always fully rebuilt.  
/// The EEG index is rebuilt only for labels whose time window has EEG data.
pub fn rebuild(skill_dir: &Path, state: &LabelIndexState) -> RebuildStats {
    let labels_db = skill_dir.join(LABELS_FILE);
    if !labels_exist(&labels_db) {
        return RebuildStats {
            text_nodes: 0,
            eeg_nodes: 0,
            eeg_skipped: 0,
        };
    }

    let rows = read_label_rows(&labels_db);

    // Determine the most common text embedding dimension so we index
    // the majority and skip outliers from a previous model.
    let dominant_text_dim = dominant_dim(rows.iter().filter_map(|r| r.text_embedding.as_ref().map(|e| e.len())));
    let dominant_ctx_dim = dominant_dim(
        rows.iter()
            .filter_map(|r| r.context_embedding.as_ref().map(|e| e.len())),
    );

    let mut text_idx = fresh_index();
    let mut context_idx = fresh_index();
    let mut eeg_idx = fresh_index();
    let mut eeg_skipped = 0usize;
    let mut text_dim: Option<usize> = dominant_text_dim;
    let mut ctx_dim: Option<usize> = dominant_ctx_dim;
    let mut eeg_dim: Option<usize> = None;
    #[cfg(feature = "turboquant-index")]
    let mut eeg_turbovec_rows: Vec<(i64, Vec<f32>)> = Vec::new();

    #[cfg(feature = "turboquant-index")]
    let build_turbo = maintain_turbovec_indices(state, skill_dir);
    #[cfg(feature = "turboquant-index")]
    let (text_turbovec, text_turbovec_nodes) = if build_turbo {
        build_turbovec_from_embeddings(
            rows.iter()
                .filter_map(|r| r.text_embedding.as_ref().map(|emb| (r.id, emb.clone()))),
            dominant_text_dim,
            "text",
        )
    } else {
        (None, 0)
    };
    #[cfg(feature = "turboquant-index")]
    let (context_turbovec, context_turbovec_nodes) = if build_turbo {
        build_turbovec_from_embeddings(
            rows.iter()
                .filter_map(|r| r.context_embedding.as_ref().map(|emb| (r.id, emb.clone()))),
            dominant_ctx_dim,
            "context",
        )
    } else {
        (None, 0)
    };

    for row in rows {
        // ── text HNSW ─────────────────────────────────────────────────────────
        if let Some(emb) = row.text_embedding {
            safe_insert(&mut text_idx, emb, row.id, &mut text_dim);
        }

        // ── context HNSW ──────────────────────────────────────────────────────
        if let Some(emb) = row.context_embedding {
            safe_insert(&mut context_idx, emb, row.id, &mut ctx_dim);
        }

        // ── EEG HNSW ──────────────────────────────────────────────────────────
        if let Some(mean_emb) = mean_eeg_for_window(skill_dir, row.eeg_start, row.eeg_end) {
            #[cfg(feature = "turboquant-index")]
            if build_turbo {
                eeg_turbovec_rows.push((row.id, mean_emb.clone()));
            }
            if !safe_insert(&mut eeg_idx, mean_emb, row.id, &mut eeg_dim) {
                eeg_skipped += 1;
            }
        } else {
            if eeg_skipped < 3 {
                eprintln!(
                    "[label_idx] eeg skip: label {} eeg_start={} eeg_end={}",
                    row.id, row.eeg_start, row.eeg_end
                );
            }
            eeg_skipped += 1;
        }
    }

    let text_nodes = text_idx.len();
    let context_nodes = context_idx.len();
    let eeg_nodes = eeg_idx.len();

    // Persist to disk.
    let text_path = skill_dir.join(TEXT_INDEX_FILE);
    let context_path = skill_dir.join(CONTEXT_INDEX_FILE);
    let eeg_path = skill_dir.join(EEG_INDEX_FILE);
    if let Err(e) = text_idx.save(&text_path) {
        eprintln!("[label_idx] text save: {e}");
    }
    if let Err(e) = context_idx.save(&context_path) {
        eprintln!("[label_idx] context save: {e}");
    }
    if let Err(e) = eeg_idx.save(&eeg_path) {
        eprintln!("[label_idx] eeg save: {e}");
    }

    #[cfg(feature = "turboquant-index")]
    let (eeg_turbovec, eeg_turbovec_nodes) = if build_turbo {
        build_turbovec_from_embeddings(eeg_turbovec_rows.into_iter(), eeg_dim, "eeg")
    } else {
        (None, 0)
    };
    #[cfg(feature = "turboquant-index")]
    if build_turbo {
        if let Some(ref idx) = text_turbovec {
            save_turbovec(idx, &skill_dir.join(TEXT_TURBOVEC_INDEX_FILE), "text");
        }
        if let Some(ref idx) = context_turbovec {
            save_turbovec(idx, &skill_dir.join(CONTEXT_TURBOVEC_INDEX_FILE), "context");
        }
        if let Some(ref idx) = eeg_turbovec {
            save_turbovec(idx, &skill_dir.join(EEG_TURBOVEC_INDEX_FILE), "eeg");
        }
    }

    // Update in-memory state.
    *state.text.lock_or_recover() = Some(text_idx);
    *state.context.lock_or_recover() = Some(context_idx);
    *state.eeg.lock_or_recover() = Some(eeg_idx);
    #[cfg(feature = "turboquant-index")]
    {
        *state.text_turbovec.lock_or_recover() = text_turbovec;
        *state.context_turbovec.lock_or_recover() = context_turbovec;
        *state.eeg_turbovec.lock_or_recover() = eeg_turbovec;
        *state.turbovec_counts.lock_or_recover() = BackendCounts {
            text_nodes: text_turbovec_nodes,
            context_nodes: context_turbovec_nodes,
            eeg_nodes: eeg_turbovec_nodes,
        };
    }

    eprintln!(
        "[label_idx] rebuilt: {text_nodes} text, {context_nodes} context, {eeg_nodes} eeg ({eeg_skipped} skipped)"
    );
    RebuildStats {
        text_nodes,
        eeg_nodes,
        eeg_skipped,
    }
}

/// Result of inserting a label into the indices.
#[derive(Debug, Default)]
pub struct InsertResult {
    /// `true` if any index was rebuilt due to a dimension change.
    pub rebuilt: bool,
}

/// Insert a single label into all indices after it has been embedded.
///
/// If the new embedding's dimension differs from the current index, the index
/// is automatically rebuilt from SQLite so the new label is immediately
/// searchable.  The caller can check `InsertResult::rebuilt` to notify the
/// user that old labels with a different model are no longer indexed.
pub fn insert_label(
    skill_dir: &Path,
    label_id: i64,
    text_embedding: &[f32],
    context_embedding: &[f32],
    eeg_start: u64,
    eeg_end: u64,
    state: &LabelIndexState,
) -> InsertResult {
    let skill_dir_buf = skill_dir.to_path_buf();
    let mut needs_rebuild = false;

    /// Try to insert; returns `false` on dimension mismatch.
    fn try_insert(
        idx: &mut LabeledIndex<Cosine, i64>,
        emb: &[f32],
        label_id: i64,
        save_path: &Path,
        tag: &str,
    ) -> bool {
        if emb.is_empty() {
            return true; // nothing to do
        }
        if let Some(d) = idx.inner.dim() {
            if emb.len() != d {
                eprintln!(
                    "[label_idx] {tag} dim mismatch for label {label_id}: {} != index {d}",
                    emb.len()
                );
                return false;
            }
        }
        idx.insert(emb.to_vec(), label_id);
        if let Err(e) = idx.save(save_path) {
            eprintln!("[label_idx] {tag} save: {e}");
        }
        true
    }

    // ── Text HNSW ─────────────────────────────────────────────────────────────
    if !text_embedding.is_empty() {
        let mut guard = state.text.lock_or_recover();
        if let Some(ref mut idx) = *guard {
            if !try_insert(idx, text_embedding, label_id, &skill_dir.join(TEXT_INDEX_FILE), "text") {
                needs_rebuild = true;
            }
        }
        #[cfg(feature = "turboquant-index")]
        if maintain_turbovec_indices(state, skill_dir) && turbovec_supported_dim(text_embedding.len()) {
            let mut counts = state.turbovec_counts.lock_or_recover();
            if !try_insert_turbovec(
                &state.text_turbovec,
                &mut counts.text_nodes,
                text_embedding,
                label_id,
                &skill_dir.join(TEXT_TURBOVEC_INDEX_FILE),
                "text",
            ) {
                needs_rebuild = true;
            }
        }
    }

    // ── Context HNSW ──────────────────────────────────────────────────────────
    if !context_embedding.is_empty() {
        let mut guard = state.context.lock_or_recover();
        if let Some(ref mut idx) = *guard {
            if !try_insert(
                idx,
                context_embedding,
                label_id,
                &skill_dir.join(CONTEXT_INDEX_FILE),
                "context",
            ) {
                needs_rebuild = true;
            }
        }
        #[cfg(feature = "turboquant-index")]
        if maintain_turbovec_indices(state, skill_dir) && turbovec_supported_dim(context_embedding.len()) {
            let mut counts = state.turbovec_counts.lock_or_recover();
            if !try_insert_turbovec(
                &state.context_turbovec,
                &mut counts.context_nodes,
                context_embedding,
                label_id,
                &skill_dir.join(CONTEXT_TURBOVEC_INDEX_FILE),
                "context",
            ) {
                needs_rebuild = true;
            }
        }
    }

    // ── EEG HNSW ──────────────────────────────────────────────────────────────
    if let Some(mean_emb) = mean_eeg_for_window(&skill_dir_buf, eeg_start, eeg_end) {
        let mut guard = state.eeg.lock_or_recover();
        if let Some(ref mut idx) = *guard {
            if !try_insert(idx, &mean_emb, label_id, &skill_dir.join(EEG_INDEX_FILE), "eeg") {
                needs_rebuild = true;
            }
        }
        #[cfg(feature = "turboquant-index")]
        if maintain_turbovec_indices(state, skill_dir) && turbovec_supported_dim(mean_emb.len()) {
            let mut counts = state.turbovec_counts.lock_or_recover();
            if !try_insert_turbovec(
                &state.eeg_turbovec,
                &mut counts.eeg_nodes,
                &mean_emb,
                label_id,
                &skill_dir.join(EEG_TURBOVEC_INDEX_FILE),
                "eeg",
            ) {
                needs_rebuild = true;
            }
        }
    }

    // On dimension mismatch, rebuild all indices from SQLite.
    // This picks the dominant dimension (which now includes the new label),
    // so the new label is immediately searchable.
    if needs_rebuild {
        eprintln!("[label_idx] dimension changed — rebuilding all indices from SQLite");
        rebuild(skill_dir, state);
    }

    InsertResult { rebuilt: needs_rebuild }
}

/// Search the **text** HNSW with a pre-computed text embedding vector.
/// Returns up to `k` nearest labels, hydrated with EEG metrics.
pub fn search_by_text_vec(
    query: &[f32],
    k: usize,
    ef: usize,
    skill_dir: &Path,
    state: &LabelIndexState,
) -> Vec<LabelNeighbor> {
    match state.preferred_backend() {
        LabelIndexBackend::TurboVec => {
            #[cfg(feature = "turboquant-index")]
            {
                let labels_db = skill_dir.join(LABELS_FILE);
                if let Some(hits) = state
                    .text_turbovec
                    .lock_or_recover()
                    .as_ref()
                    .and_then(|idx| turbovec_search_hits(idx, query, k))
                {
                    return hydrate_hits(hits, &labels_db, skill_dir);
                }
            }
            search_text_hnsw(query, k, ef, skill_dir, state)
        }
        LabelIndexBackend::Hnsw => search_text_hnsw(query, k, ef, skill_dir, state),
    }
}

/// Search the **context** HNSW with a pre-computed text embedding vector.
/// Falls back to an empty result if no labels have context embeddings yet.
pub fn search_by_context_vec(
    query: &[f32],
    k: usize,
    ef: usize,
    skill_dir: &Path,
    state: &LabelIndexState,
) -> Vec<LabelNeighbor> {
    match state.preferred_backend() {
        LabelIndexBackend::TurboVec => {
            #[cfg(feature = "turboquant-index")]
            {
                let labels_db = skill_dir.join(LABELS_FILE);
                if let Some(hits) = state
                    .context_turbovec
                    .lock_or_recover()
                    .as_ref()
                    .and_then(|idx| turbovec_search_hits(idx, query, k))
                {
                    return hydrate_hits(hits, &labels_db, skill_dir);
                }
            }
            search_context_hnsw(query, k, ef, skill_dir, state)
        }
        LabelIndexBackend::Hnsw => search_context_hnsw(query, k, ef, skill_dir, state),
    }
}

/// Search the **EEG** HNSW with an EEG embedding vector.
/// Returns up to `k` nearest labels, hydrated with EEG metrics.
pub fn search_by_eeg_vec(
    query: &[f32],
    k: usize,
    ef: usize,
    skill_dir: &Path,
    state: &LabelIndexState,
) -> Vec<LabelNeighbor> {
    match state.preferred_backend() {
        LabelIndexBackend::TurboVec => {
            #[cfg(feature = "turboquant-index")]
            {
                let labels_db = skill_dir.join(LABELS_FILE);
                if let Some(hits) = state
                    .eeg_turbovec
                    .lock_or_recover()
                    .as_ref()
                    .and_then(|idx| turbovec_search_hits(idx, query, k))
                {
                    return hydrate_hits(hits, &labels_db, skill_dir);
                }
            }
            search_eeg_hnsw(query, k, ef, skill_dir, state)
        }
        LabelIndexBackend::Hnsw => search_eeg_hnsw(query, k, ef, skill_dir, state),
    }
}

fn search_text_hnsw(
    query: &[f32],
    k: usize,
    ef: usize,
    skill_dir: &Path,
    state: &LabelIndexState,
) -> Vec<LabelNeighbor> {
    let labels_db = skill_dir.join(LABELS_FILE);
    let guard = state.text.lock_or_recover();
    let Some(ref idx) = *guard else { return vec![] };
    hydrate_hits(hnsw_search_hits(idx, query, k, ef), &labels_db, skill_dir)
}

fn search_context_hnsw(
    query: &[f32],
    k: usize,
    ef: usize,
    skill_dir: &Path,
    state: &LabelIndexState,
) -> Vec<LabelNeighbor> {
    let labels_db = skill_dir.join(LABELS_FILE);
    let guard = state.context.lock_or_recover();
    let Some(ref idx) = *guard else { return vec![] };
    hydrate_hits(hnsw_search_hits(idx, query, k, ef), &labels_db, skill_dir)
}

fn search_eeg_hnsw(
    query: &[f32],
    k: usize,
    ef: usize,
    skill_dir: &Path,
    state: &LabelIndexState,
) -> Vec<LabelNeighbor> {
    let labels_db = skill_dir.join(LABELS_FILE);
    let guard = state.eeg.lock_or_recover();
    let Some(ref idx) = *guard else { return vec![] };
    hydrate_hits(hnsw_search_hits(idx, query, k, ef), &labels_db, skill_dir)
}

pub fn benchmark_text_vec(
    query: &[f32],
    k: usize,
    ef: usize,
    skill_dir: &Path,
    state: &LabelIndexState,
) -> Vec<LabelSearchBenchmark> {
    benchmark_vec(query, k, ef, skill_dir, state, "text")
}

pub fn benchmark_context_vec(
    query: &[f32],
    k: usize,
    ef: usize,
    skill_dir: &Path,
    state: &LabelIndexState,
) -> Vec<LabelSearchBenchmark> {
    benchmark_vec(query, k, ef, skill_dir, state, "context")
}

pub fn benchmark_eeg_vec(
    query: &[f32],
    k: usize,
    ef: usize,
    skill_dir: &Path,
    state: &LabelIndexState,
) -> Vec<LabelSearchBenchmark> {
    benchmark_vec(query, k, ef, skill_dir, state, "eeg")
}

pub fn compare_benchmarks(benchmarks: &[LabelSearchBenchmark]) -> Option<LabelSearchBenchmarkComparison> {
    const MIN_OVERLAP_RATIO: f32 = 0.60;
    const MAX_DISTANCE_DELTA: f32 = 0.05;

    let hnsw = benchmarks.iter().find(|b| b.backend == "hnsw" && b.available)?;
    let turbo = benchmarks.iter().find(|b| b.backend == "turboquant" && b.available)?;
    if hnsw.results.is_empty() || turbo.results.is_empty() {
        return Some(LabelSearchBenchmarkComparison {
            top_match: false,
            overlap_count: 0,
            overlap_ratio: 0.0,
            avg_distance_delta: 0.0,
            max_distance_delta: 0.0,
            close: false,
            min_overlap_ratio: MIN_OVERLAP_RATIO,
            max_allowed_distance_delta: MAX_DISTANCE_DELTA,
        });
    }

    let top_match = hnsw.results[0].label_id == turbo.results[0].label_id;
    let hnsw_by_id: std::collections::HashMap<i64, f32> =
        hnsw.results.iter().map(|r| (r.label_id, r.distance)).collect();

    let mut overlap_count = 0usize;
    let mut delta_sum = 0.0f32;
    let mut max_distance_delta = 0.0f32;
    for result in &turbo.results {
        let Some(hnsw_distance) = hnsw_by_id.get(&result.label_id) else {
            continue;
        };
        overlap_count += 1;
        let delta = (hnsw_distance - result.distance).abs();
        delta_sum += delta;
        max_distance_delta = max_distance_delta.max(delta);
    }

    let denom = hnsw.results.len().max(turbo.results.len()).max(1) as f32;
    let overlap_ratio = overlap_count as f32 / denom;
    let avg_distance_delta = if overlap_count == 0 {
        0.0
    } else {
        delta_sum / overlap_count as f32
    };
    let close = top_match && overlap_ratio >= MIN_OVERLAP_RATIO && max_distance_delta <= MAX_DISTANCE_DELTA;

    Some(LabelSearchBenchmarkComparison {
        top_match,
        overlap_count,
        overlap_ratio,
        avg_distance_delta,
        max_distance_delta,
        close,
        min_overlap_ratio: MIN_OVERLAP_RATIO,
        max_allowed_distance_delta: MAX_DISTANCE_DELTA,
    })
}

fn benchmark_vec(
    query: &[f32],
    k: usize,
    ef: usize,
    skill_dir: &Path,
    state: &LabelIndexState,
    mode: &str,
) -> Vec<LabelSearchBenchmark> {
    let labels_db = skill_dir.join(LABELS_FILE);
    let mut out = Vec::with_capacity(2);

    let hnsw_start = std::time::Instant::now();
    let hnsw_hits = match mode {
        "context" => state
            .context
            .lock_or_recover()
            .as_ref()
            .map(|idx| hnsw_search_hits(idx, query, k, ef)),
        "eeg" => state
            .eeg
            .lock_or_recover()
            .as_ref()
            .map(|idx| hnsw_search_hits(idx, query, k, ef)),
        _ => state
            .text
            .lock_or_recover()
            .as_ref()
            .map(|idx| hnsw_search_hits(idx, query, k, ef)),
    };
    let hnsw_elapsed = hnsw_start.elapsed().as_micros();
    out.push(LabelSearchBenchmark {
        backend: "hnsw",
        available: hnsw_hits.is_some(),
        elapsed_us: hnsw_elapsed,
        results: hnsw_hits.map_or_else(Vec::new, |hits| hydrate_hits(hits, &labels_db, skill_dir)),
    });

    let turbo_start = std::time::Instant::now();
    #[cfg(feature = "turboquant-index")]
    let turbo_hits = match mode {
        "context" => state
            .context_turbovec
            .lock_or_recover()
            .as_ref()
            .and_then(|idx| turbovec_search_hits(idx, query, k)),
        "eeg" => state
            .eeg_turbovec
            .lock_or_recover()
            .as_ref()
            .and_then(|idx| turbovec_search_hits(idx, query, k)),
        _ => state
            .text_turbovec
            .lock_or_recover()
            .as_ref()
            .and_then(|idx| turbovec_search_hits(idx, query, k)),
    };
    #[cfg(not(feature = "turboquant-index"))]
    let turbo_hits: Option<Vec<(i64, f32)>> = None;
    let turbo_elapsed = turbo_start.elapsed().as_micros();
    out.push(LabelSearchBenchmark {
        backend: "turboquant",
        available: turbo_hits.is_some(),
        elapsed_us: turbo_elapsed,
        results: turbo_hits.map_or_else(Vec::new, |hits| hydrate_hits(hits, &labels_db, skill_dir)),
    });

    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn label_index_state_new_is_empty() {
        let s = LabelIndexState::new();
        assert!(s.text.lock().unwrap().is_none());
        assert!(s.context.lock().unwrap().is_none());
        assert!(s.eeg.lock().unwrap().is_none());
    }

    #[test]
    fn fresh_index_is_empty() {
        let idx = fresh_index();
        let results = idx.search(&vec![0.0f32; 10], 5, HNSW_EF);
        assert!(results.is_empty());
    }

    #[test]
    fn load_from_empty_dir() {
        let dir = tempdir().unwrap();
        let state = LabelIndexState::new();
        state.load(dir.path());
        // load_or_fresh always creates a fresh index even without files
        assert!(state.text.lock().unwrap().is_some());
        assert!(state.context.lock().unwrap().is_some());
        assert!(state.eeg.lock().unwrap().is_some());
    }

    #[test]
    fn memory_footprint_empty_dir_is_zero() {
        let dir = tempdir().unwrap();
        let state = LabelIndexState::new();
        let mem = state.memory_footprint(dir.path());
        assert_eq!(mem.total_bytes, 0);
        assert_eq!(mem.hnsw.total(), 0);
        assert_eq!(mem.turbovec.total(), 0);
    }

    #[test]
    fn memory_footprint_reports_existing_file_sizes() {
        let dir = tempdir().unwrap();
        // Write fake index files of known sizes (memory_footprint only stats — the
        // contents don't have to be valid index payloads).
        std::fs::write(dir.path().join(TEXT_INDEX_FILE), vec![0u8; 1024]).unwrap();
        std::fs::write(dir.path().join(CONTEXT_INDEX_FILE), vec![0u8; 2048]).unwrap();
        std::fs::write(dir.path().join(EEG_INDEX_FILE), vec![0u8; 4096]).unwrap();
        std::fs::write(dir.path().join(TEXT_TURBOVEC_INDEX_FILE), vec![0u8; 512]).unwrap();
        // Leave context_turbovec / eeg_turbovec absent — they should report 0.

        let state = LabelIndexState::new();
        let mem = state.memory_footprint(dir.path());
        assert_eq!(mem.hnsw.text_bytes, 1024);
        assert_eq!(mem.hnsw.context_bytes, 2048);
        assert_eq!(mem.hnsw.eeg_bytes, 4096);
        assert_eq!(mem.hnsw.total(), 7168);
        assert_eq!(mem.turbovec.text_bytes, 512);
        assert_eq!(mem.turbovec.context_bytes, 0);
        assert_eq!(mem.turbovec.eeg_bytes, 0);
        assert_eq!(mem.turbovec.total(), 512);
        assert_eq!(mem.total_bytes, 7680);
    }

    fn create_labels_db(dir: &std::path::Path) -> skill_data::duck::Conn {
        skill_data::label_store::LabelStore::connect(dir).unwrap()
    }

    #[test]
    fn rebuild_empty_dir() {
        let dir = tempdir().unwrap();
        create_labels_db(dir.path());

        let state = LabelIndexState::new();
        let stats = rebuild(dir.path(), &state);
        assert_eq!(stats.text_nodes, 0);
        assert_eq!(stats.eeg_nodes, 0);
    }

    #[test]
    fn insert_and_search_text() {
        let dir = tempdir().unwrap();
        let state = LabelIndexState::new();

        // Initialize with a fresh index
        *state.text.lock().unwrap() = Some(fresh_index());

        // Create labels.sqlite for hydration
        let conn = create_labels_db(dir.path());
        conn.execute(
            "INSERT INTO labels (id, eeg_start, eeg_end, label_start, label_end, text, context, created_at)
             VALUES (42, 100, 200, 100, 200, 'test label', '', 1000)",
            [],
        )
        .unwrap();

        let dim = 8;
        let embedding = vec![1.0f32; dim];
        insert_label(dir.path(), 42, &embedding, &[], 100, 200, &state);

        // Search
        let results = search_by_text_vec(&embedding, 5, HNSW_EF, dir.path(), &state);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].label_id, 42);
        assert_eq!(results[0].text, "test label");
        assert!(results[0].distance < 0.01);
    }

    #[test]
    fn search_empty_index_returns_empty() {
        let dir = tempdir().unwrap();
        let state = LabelIndexState::new();
        *state.text.lock().unwrap() = Some(fresh_index());

        let query = vec![1.0f32; 8];
        let results = search_by_text_vec(&query, 5, HNSW_EF, dir.path(), &state);
        assert!(results.is_empty());
    }

    #[test]
    fn mean_eeg_for_window_empty_dir() {
        let dir = tempdir().unwrap();
        let result = mean_eeg_for_window(dir.path(), 0, 100);
        assert!(result.is_none());
    }

    #[test]
    fn multiple_inserts_and_knn() {
        let dir = tempdir().unwrap();
        let state = LabelIndexState::new();
        *state.text.lock().unwrap() = Some(fresh_index());

        // Create labels DB
        let conn = create_labels_db(dir.path());
        conn.execute_batch(
            "INSERT INTO labels (id, eeg_start, eeg_end, label_start, label_end, text, context, created_at) VALUES
             (1, 100, 200, 100, 200, 'alpha', '', 1000),
             (2, 200, 300, 200, 300, 'beta', '', 2000),
             (3, 300, 400, 300, 400, 'gamma', '', 3000);",
        )
        .unwrap();

        // Insert 3 labels with different embeddings
        insert_label(dir.path(), 1, &[1.0, 0.0, 0.0, 0.0], &[], 100, 200, &state);
        insert_label(dir.path(), 2, &[0.9, 0.1, 0.0, 0.0], &[], 200, 300, &state);
        insert_label(dir.path(), 3, &[0.0, 0.0, 1.0, 0.0], &[], 300, 400, &state);

        // Query close to label 1 and 2
        let results = search_by_text_vec(&[1.0, 0.0, 0.0, 0.0], 3, HNSW_EF, dir.path(), &state);
        assert_eq!(results.len(), 3);
        // Closest should be label 1 (exact match)
        assert_eq!(results[0].label_id, 1);
        assert!(results[0].distance < 0.01);
        // Label 2 should be next (cosine-close)
        assert_eq!(results[1].label_id, 2);
    }

    // ── Dimension mismatch edge cases ────────────────────────────────────────

    #[test]
    fn insert_dimension_mismatch_is_skipped() {
        let dir = tempdir().unwrap();
        let state = LabelIndexState::new();
        *state.text.lock().unwrap() = Some(fresh_index());

        let conn = create_labels_db(dir.path());
        conn.execute_batch(
            "INSERT INTO labels (id, eeg_start, eeg_end, label_start, label_end, text, context, created_at) VALUES
             (1, 0, 0, 0, 0, 'a', '', 1),
             (2, 0, 0, 0, 0, 'b', '', 2);",
        )
        .unwrap();

        let to_blob = |v: &[f32]| -> Vec<u8> { v.iter().flat_map(|f| f.to_le_bytes()).collect() };

        // Store 4-dim embedding in DB and insert into index
        conn.execute(
            "UPDATE labels SET text_embedding = ?1, embedding_model = 'a' WHERE id = 1",
            skill_data::duck::params![to_blob(&[1.0, 0.0, 0.0, 0.0])],
        )
        .unwrap();
        let r1 = insert_label(dir.path(), 1, &[1.0, 0.0, 0.0, 0.0], &[], 0, 0, &state);
        assert!(!r1.rebuilt);

        // Store 8-dim embedding in DB and try to insert — triggers rebuild
        conn.execute(
            "UPDATE labels SET text_embedding = ?1, embedding_model = 'b' WHERE id = 2",
            skill_data::duck::params![to_blob(&[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0])],
        )
        .unwrap();
        let r2 = insert_label(
            dir.path(),
            2,
            &[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            &[],
            0,
            0,
            &state,
        );
        assert!(r2.rebuilt);

        // After rebuild with mixed dims, each dim has 1 label so either could be dominant.
        // The important thing: no panic, and the index has exactly 1 node (dominant dim).
        let guard = state.text.lock().unwrap();
        let idx = guard.as_ref().unwrap();
        assert_eq!(idx.len(), 1);
    }

    #[test]
    fn search_dimension_mismatch_returns_empty() {
        let dir = tempdir().unwrap();
        let state = LabelIndexState::new();
        *state.text.lock().unwrap() = Some(fresh_index());

        let conn = create_labels_db(dir.path());
        conn.execute(
            "INSERT INTO labels (id, eeg_start, eeg_end, label_start, label_end, text, context, created_at)
             VALUES (1, 0, 0, 0, 0, 'test', '', 1)",
            [],
        )
        .unwrap();

        // Insert 4-dim embedding
        insert_label(dir.path(), 1, &[1.0, 0.0, 0.0, 0.0], &[], 0, 0, &state);

        // Search with 8-dim query — should return empty, not panic
        let results = search_by_text_vec(
            &[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            5,
            HNSW_EF,
            dir.path(),
            &state,
        );
        assert!(results.is_empty());

        // Search with correct dim should still work
        let results = search_by_text_vec(&[1.0, 0.0, 0.0, 0.0], 5, HNSW_EF, dir.path(), &state);
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn search_empty_query_returns_empty() {
        let dir = tempdir().unwrap();
        let state = LabelIndexState::new();
        *state.text.lock().unwrap() = Some(fresh_index());

        insert_label(dir.path(), 1, &[1.0, 0.0, 0.0, 0.0], &[], 0, 0, &state);

        let results = search_by_text_vec(&[], 5, HNSW_EF, dir.path(), &state);
        assert!(results.is_empty());
    }

    #[test]
    fn rebuild_mixed_dimensions_uses_dominant() {
        let dir = tempdir().unwrap();
        let conn = create_labels_db(dir.path());

        // Helper to create embedding blobs
        let to_blob = |v: &[f32]| -> Vec<u8> { v.iter().flat_map(|f| f.to_le_bytes()).collect() };

        // Insert 3 labels: 2 with 4-dim, 1 with 8-dim embeddings
        conn.execute(
            "INSERT INTO labels (id, eeg_start, eeg_end, label_start, label_end, text, context, created_at, text_embedding, embedding_model)
             VALUES (1, 0, 0, 0, 0, 'a', '', 1, ?1, 'model-a')",
            skill_data::duck::params![to_blob(&[1.0, 0.0, 0.0, 0.0])],
        ).unwrap();
        conn.execute(
            "INSERT INTO labels (id, eeg_start, eeg_end, label_start, label_end, text, context, created_at, text_embedding, embedding_model)
             VALUES (2, 0, 0, 0, 0, 'b', '', 2, ?1, 'model-a')",
            skill_data::duck::params![to_blob(&[0.0, 1.0, 0.0, 0.0])],
        ).unwrap();
        conn.execute(
            "INSERT INTO labels (id, eeg_start, eeg_end, label_start, label_end, text, context, created_at, text_embedding, embedding_model)
             VALUES (3, 0, 0, 0, 0, 'c', '', 3, ?1, 'model-b')",
            skill_data::duck::params![to_blob(&[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0])],
        ).unwrap();

        let state = LabelIndexState::new();
        let stats = rebuild(dir.path(), &state);

        // Only the 2 labels with the dominant dimension (4) should be indexed
        assert_eq!(stats.text_nodes, 2);

        // Search with 4-dim should find both
        let results = search_by_text_vec(&[1.0, 0.0, 0.0, 0.0], 5, HNSW_EF, dir.path(), &state);
        assert_eq!(results.len(), 2);

        // Search with 8-dim should return empty (dimension mismatch)
        let results = search_by_text_vec(
            &[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            5,
            HNSW_EF,
            dir.path(),
            &state,
        );
        assert!(results.is_empty());
    }

    #[test]
    fn rebuild_after_reembed_picks_up_new_dimension() {
        let dir = tempdir().unwrap();
        let conn = create_labels_db(dir.path());
        let to_blob = |v: &[f32]| -> Vec<u8> { v.iter().flat_map(|f| f.to_le_bytes()).collect() };

        // All labels start with 4-dim
        conn.execute(
            "INSERT INTO labels (id, eeg_start, eeg_end, label_start, label_end, text, context, created_at, text_embedding, embedding_model)
             VALUES (1, 0, 0, 0, 0, 'x', '', 1, ?1, 'old')",
            skill_data::duck::params![to_blob(&[1.0, 0.0, 0.0, 0.0])],
        ).unwrap();
        conn.execute(
            "INSERT INTO labels (id, eeg_start, eeg_end, label_start, label_end, text, context, created_at, text_embedding, embedding_model)
             VALUES (2, 0, 0, 0, 0, 'y', '', 2, ?1, 'old')",
            skill_data::duck::params![to_blob(&[0.0, 1.0, 0.0, 0.0])],
        ).unwrap();

        let state = LabelIndexState::new();
        let stats = rebuild(dir.path(), &state);
        assert_eq!(stats.text_nodes, 2);

        // Simulate reembed: update all labels to 8-dim
        conn.execute(
            "UPDATE labels SET text_embedding = ?1, embedding_model = 'new' WHERE id = 1",
            skill_data::duck::params![to_blob(&[1.0, 0.0, 0.0, 0.0, 0.5, 0.5, 0.0, 0.0])],
        )
        .unwrap();
        conn.execute(
            "UPDATE labels SET text_embedding = ?1, embedding_model = 'new' WHERE id = 2",
            skill_data::duck::params![to_blob(&[0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.5, 0.5])],
        )
        .unwrap();

        // Rebuild should now use 8-dim
        let stats = rebuild(dir.path(), &state);
        assert_eq!(stats.text_nodes, 2);

        // 4-dim search should now return empty
        let results = search_by_text_vec(&[1.0, 0.0, 0.0, 0.0], 5, HNSW_EF, dir.path(), &state);
        assert!(results.is_empty());

        // 8-dim search should find both
        let results = search_by_text_vec(
            &[1.0, 0.0, 0.0, 0.0, 0.5, 0.5, 0.0, 0.0],
            5,
            HNSW_EF,
            dir.path(),
            &state,
        );
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].label_id, 1); // exact match
    }

    #[test]
    fn safe_insert_tracks_dimension() {
        let mut idx = fresh_index();
        let mut dim: Option<usize> = None;

        // First insert sets dimension
        assert!(safe_insert(&mut idx, vec![1.0, 2.0, 3.0], 1, &mut dim));
        assert_eq!(dim, Some(3));

        // Same dimension succeeds
        assert!(safe_insert(&mut idx, vec![4.0, 5.0, 6.0], 2, &mut dim));
        assert_eq!(idx.len(), 2);

        // Different dimension is rejected
        assert!(!safe_insert(&mut idx, vec![1.0, 2.0], 3, &mut dim));
        assert_eq!(idx.len(), 2); // unchanged

        // Empty is rejected
        assert!(!safe_insert(&mut idx, vec![], 4, &mut dim));
        assert_eq!(idx.len(), 2);
    }

    #[test]
    fn dominant_dim_picks_majority() {
        assert_eq!(dominant_dim([4, 4, 8].into_iter()), Some(4));
        assert_eq!(dominant_dim([8, 8, 4].into_iter()), Some(8));
        assert_eq!(dominant_dim([384, 768, 768, 768].into_iter()), Some(768));
        assert_eq!(dominant_dim(std::iter::empty::<usize>()), None);
        assert_eq!(dominant_dim([0, 0].into_iter()), None); // zeros filtered
    }

    #[test]
    fn context_and_eeg_search_dimension_safety() {
        let dir = tempdir().unwrap();
        let state = LabelIndexState::new();
        *state.context.lock().unwrap() = Some(fresh_index());
        *state.eeg.lock().unwrap() = Some(fresh_index());

        let conn = create_labels_db(dir.path());
        conn.execute(
            "INSERT INTO labels (id, eeg_start, eeg_end, label_start, label_end, text, context, created_at)
             VALUES (1, 0, 0, 0, 0, 't', 'c', 1)",
            [],
        )
        .unwrap();

        // Insert 4-dim context embedding
        insert_label(dir.path(), 1, &[], &[1.0, 0.0, 0.0, 0.0], 0, 0, &state);

        // Search with wrong dim returns empty
        let r = search_by_context_vec(&[1.0, 0.0], 5, HNSW_EF, dir.path(), &state);
        assert!(r.is_empty());

        // Search with correct dim works
        let r = search_by_context_vec(&[1.0, 0.0, 0.0, 0.0], 5, HNSW_EF, dir.path(), &state);
        assert_eq!(r.len(), 1);

        // EEG search on empty index returns empty
        let r = search_by_eeg_vec(&[1.0, 0.0], 5, HNSW_EF, dir.path(), &state);
        assert!(r.is_empty());
    }

    #[test]
    fn insert_into_none_state_does_not_panic() {
        let dir = tempdir().unwrap();
        let state = LabelIndexState::new();
        // State indices are None (not loaded) — should not panic
        insert_label(dir.path(), 1, &[1.0, 2.0], &[3.0, 4.0], 0, 0, &state);
    }

    #[test]
    fn rebuild_no_db_returns_zeros() {
        let dir = tempdir().unwrap();
        // No labels.sqlite exists
        let state = LabelIndexState::new();
        let stats = rebuild(dir.path(), &state);
        assert_eq!(stats.text_nodes, 0);
        assert_eq!(stats.eeg_nodes, 0);
        assert_eq!(stats.eeg_skipped, 0);
    }

    #[test]
    fn rebuild_labels_without_embeddings() {
        let dir = tempdir().unwrap();
        let conn = create_labels_db(dir.path());
        conn.execute(
            "INSERT INTO labels (id, eeg_start, eeg_end, label_start, label_end, text, context, created_at)
             VALUES (1, 0, 0, 0, 0, 'no embedding', '', 1)",
            [],
        )
        .unwrap();

        let state = LabelIndexState::new();
        let stats = rebuild(dir.path(), &state);
        assert_eq!(stats.text_nodes, 0); // no text_embedding column filled
    }

    #[cfg(feature = "turboquant-index")]
    #[test]
    fn turbovec_rebuild_reload_and_benchmark() {
        let dir = tempdir().unwrap();
        let conn = create_labels_db(dir.path());
        let to_blob = |v: &[f32]| -> Vec<u8> { v.iter().flat_map(|f| f.to_le_bytes()).collect() };
        let emb_a = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let emb_b = [0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let ctx_a = [0.5, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let ctx_b = [0.0, 0.5, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0];

        conn.execute(
            "INSERT INTO labels (id, eeg_start, eeg_end, label_start, label_end, text, context, created_at, text_embedding, context_embedding, embedding_model)
             VALUES (1, 0, 0, 0, 0, 'alpha', 'ctx alpha', 1, ?1, ?2, 'model')",
            skill_data::duck::params![to_blob(&emb_a), to_blob(&ctx_a)],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO labels (id, eeg_start, eeg_end, label_start, label_end, text, context, created_at, text_embedding, context_embedding, embedding_model)
             VALUES (2, 0, 0, 0, 0, 'beta', 'ctx beta', 2, ?1, ?2, 'model')",
            skill_data::duck::params![to_blob(&emb_b), to_blob(&ctx_b)],
        )
        .unwrap();

        let state = LabelIndexState::new();
        state.set_preferred_backend(LabelIndexBackend::TurboVec);
        let stats = rebuild(dir.path(), &state);
        assert_eq!(stats.text_nodes, 2);
        assert_eq!(state.turbovec_counts().text_nodes, 2);
        assert_eq!(state.turbovec_counts().context_nodes, 2);
        assert!(dir.path().join(TEXT_TURBOVEC_INDEX_FILE).exists());
        assert!(dir.path().join(CONTEXT_TURBOVEC_INDEX_FILE).exists());

        let results = search_by_text_vec(&emb_a, 2, HNSW_EF, dir.path(), &state);
        assert_eq!(results[0].label_id, 1);

        let bench = benchmark_text_vec(&emb_a, 2, HNSW_EF, dir.path(), &state);
        assert_eq!(bench.len(), 2);
        assert!(bench.iter().any(|b| b.backend == "hnsw" && b.available));
        assert!(bench.iter().any(|b| b.backend == "turboquant" && b.available));

        let reloaded = LabelIndexState::new();
        reloaded.load(dir.path());
        reloaded.set_preferred_backend(LabelIndexBackend::TurboVec);
        let reloaded_results = search_by_context_vec(&ctx_b, 2, HNSW_EF, dir.path(), &reloaded);
        assert_eq!(reloaded_results[0].label_id, 2);
    }
}
