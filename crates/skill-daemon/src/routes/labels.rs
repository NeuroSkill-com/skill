// SPDX-License-Identifier: GPL-3.0-only
//! Daemon label routes — create/read/update/delete + HNSW search & rebuild.
//!
//! The daemon owns the label HNSW indices.  The app (and the CLI) call these
//! endpoints rather than managing indices themselves.

use axum::{
    extract::State,
    http::StatusCode,
    routing::{get, post, put},
    Json, Router,
};
use serde::Deserialize;
use skill_daemon_common::ApiError;
// Wire types shared with the clients (skill-daemon-common), so they can't drift.
pub use skill_daemon_common::{LabelEntry, SearchLabelsRequest, UpdateLabelRequest};

use crate::routes::settings_io::patch_user_settings_sync;
use crate::state::AppState;

// ── Types ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateLabelRequest {
    pub text: String,
    pub context: Option<String>,
    pub label_start_utc: Option<f64>,
    /// Optional EEG window boundaries (unix seconds).
    pub eeg_start: Option<u64>,
    pub eeg_end: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchByEegRequest {
    pub start_utc: u64,
    pub end_utc: u64,
    pub k: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct SetLabelIndexBackendRequest {
    pub backend: String,
}

// ── Router ────────────────────────────────────────────────────────────────────

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/labels", get(list_labels).post(create_label))
        .route("/labels/{id}", put(update_label).delete(delete_label))
        .route("/labels/search", post(search_labels))
        .route("/labels/search-by-eeg", post(search_labels_by_eeg))
        .route("/labels/index/rebuild", post(rebuild_label_index))
        .route(
            "/labels/index/backend",
            get(get_label_index_backend).post(set_label_index_backend),
        )
        .route("/labels/index/benchmark", post(benchmark_label_index))
        .route("/labels/index/stats", get(label_index_stats))
        .route("/labels/embedding-status", get(label_embedding_status))
        .route("/labels/reembed", post(reembed_all_labels))
}

// ── Helpers ───────────────────────────────────────────────────────────────────

fn now_unix() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Open (or create) the canonical label store (`labels.duckdb`) — schema
/// and the one-time `labels.sqlite` import live in `skill_data::label_store`.
fn open_labels_db(skill_dir: &std::path::Path) -> anyhow::Result<skill_data::duck::Conn> {
    skill_data::label_store::LabelStore::connect(skill_dir).ok_or_else(|| anyhow::anyhow!("open labels DB"))
}

fn f32_to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

pub(crate) const EMBED_MODEL_NAME: &str = "nomic-embed-text-v1.5";

#[cfg(test)]
mod tests {
    #[test]
    fn distinct_keeps_the_nearest_of_each_text_and_counts() {
        let hits = vec![
            serde_json::json!({ "text": "file saved", "distance": 0.1, "created_at": 10 }),
            serde_json::json!({ "text": "editing rust", "distance": 0.2, "created_at": 5 }),
            serde_json::json!({ "text": "File saved ", "distance": 0.3, "created_at": 30 }),
            serde_json::json!({ "text": "opened x", "distance": 0.4, "created_at": 1 }),
        ];
        let out = super::distinct_by_text(hits, 2);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["text"], "file saved");
        assert_eq!(out[0]["distance"], 0.1);
        assert_eq!(out[0]["count"], 2);
        assert_eq!(out[0]["last_at"], 30);
        assert_eq!(out[1]["text"], "editing rust");
        assert_eq!(out[1]["count"], 1);
    }

    use super::*;
    use tempfile::TempDir;

    #[test]
    fn f32_to_blob_size_matches_input() {
        let v = vec![1.0_f32, 2.0, 3.0, 4.0];
        let b = f32_to_blob(&v);
        assert_eq!(b.len(), v.len() * 4);
    }

    #[test]
    fn embed_text_empty_is_none() {
        // Use noop — SharedTextEmbedder::new() may load a real Metal graph and
        // abort the process on known reshape bugs (not a panic Rust can catch).
        let embedder = crate::text_embedder::SharedTextEmbedder::new_noop();
        assert!(embedder.embed("   ").is_none());
    }

    #[test]
    fn open_labels_db_creates_schema() {
        let td = TempDir::new().unwrap();
        let conn = open_labels_db(td.path()).expect("db open");
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM information_schema.tables WHERE table_name = 'labels'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }

    /// The JSON these routes build by hand parses into the shared response
    /// types the clients read (skill-daemon-common), so neither side drifts.
    #[tokio::test]
    async fn search_and_embedding_status_match_the_shared_types() {
        let td = TempDir::new().unwrap();
        let state = AppState::new_for_tests("t".into(), td.path().to_path_buf());
        let Json(status) = label_embedding_status(State(state.clone())).await;
        let parsed: skill_daemon_common::LabelEmbeddingStatus =
            serde_json::from_value(status.clone()).unwrap_or_else(|e| panic!("{e}: {status}"));
        assert_eq!(parsed.total, 0);

        let Json(found) = search_labels(
            State(state),
            Json(SearchLabelsRequest {
                query: "focus".into(),
                k: Some(5),
                ..SearchLabelsRequest::default()
            }),
        )
        .await;
        let _: skill_daemon_common::LabelSearchResponse =
            serde_json::from_value(found.clone()).unwrap_or_else(|e| panic!("{e}: {found}"));
    }

    #[tokio::test]
    async fn list_labels_empty_then_create_and_delete_label() {
        let td = TempDir::new().unwrap();
        let state = AppState::new_for_tests("t".into(), td.path().to_path_buf());

        let Json(v0) = list_labels(State(state.clone())).await;
        assert!(v0.is_empty());

        let created = create_label(
            State(state.clone()),
            Json(CreateLabelRequest {
                text: "".into(),
                context: None,
                label_start_utc: Some(100.0),
                eeg_start: Some(100),
                eeg_end: Some(101),
            }),
        )
        .await
        .expect("create should succeed with empty text")
        .0;
        assert!(created.id > 0);

        let Json(v1) = list_labels(State(state.clone())).await;
        assert_eq!(v1.len(), 1);

        let _ = delete_label(State(state.clone()), axum::extract::Path(created.id))
            .await
            .expect("delete ok");
        let Json(v2) = list_labels(State(state)).await;
        assert!(v2.is_empty());
    }

    #[tokio::test]
    async fn search_and_index_stats_paths_are_stable() {
        let td = TempDir::new().unwrap();
        let state = AppState::new_for_tests("t".into(), td.path().to_path_buf());

        let Json(stats0) = label_index_stats(State(state.clone())).await;
        assert!(stats0.get("text_nodes").is_some());

        let Json(search) = search_labels(
            State(state.clone()),
            Json(SearchLabelsRequest {
                query: "   ".into(),
                k: Some(5),
                ef: Some(32),
                mode: Some("text".into()),
                distinct: None,
            }),
        )
        .await;
        assert!(search.get("results").is_some());

        let Json(eeg) = search_labels_by_eeg(
            State(state.clone()),
            Json(SearchByEegRequest {
                start_utc: 1,
                end_utc: 2,
                k: Some(5),
            }),
        )
        .await;
        assert!(eeg.get("results").is_some());

        let Json(rb) = rebuild_label_index(State(state)).await;
        assert!(rb.get("ok").is_some());
    }
}

// ── Handlers ──────────────────────────────────────────────────────────────────

async fn list_labels(State(state): State<AppState>) -> Json<Vec<LabelEntry>> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let rows = tokio::task::spawn_blocking(move || {
        let Ok(conn) = open_labels_db(&skill_dir) else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, text, context, eeg_start, eeg_end, created_at, embedding_model
             FROM labels ORDER BY created_at DESC LIMIT 1000",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |row| {
            Ok(LabelEntry {
                id: row.get(0)?,
                text: row.get(1)?,
                context: row.get(2)?,
                eeg_start: row.get::<_, i64>(3)? as u64,
                eeg_end: row.get::<_, i64>(4)? as u64,
                created_at: row.get::<_, i64>(5)? as f64,
                embedding_model: row.get(6)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    })
    .await
    .unwrap_or_default();
    Json(rows)
}

async fn create_label(
    State(state): State<AppState>,
    Json(req): Json<CreateLabelRequest>,
) -> Result<Json<LabelEntry>, (StatusCode, Json<ApiError>)> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let label_index = state.label_index.clone();
    let embedder = state.text_embedder.clone();

    let result = tokio::task::spawn_blocking(move || {
        let conn = open_labels_db(&skill_dir)?;
        let now = req.label_start_utc.unwrap_or_else(now_unix);
        let now_secs = now as u64;
        let eeg_start = req.eeg_start.unwrap_or(now_secs);
        let eeg_end = req.eeg_end.unwrap_or(now_secs);
        let context = req.context.clone().unwrap_or_default();

        // Embed text and context (indexed documents)
        let text_emb = embedder.embed_document(&req.text);
        let ctx_emb = embedder.embed_document(&context);
        let text_blob = text_emb.as_ref().map(|v| f32_to_blob(v));
        let ctx_blob = ctx_emb.as_ref().map(|v| f32_to_blob(v));

        let id = conn
            .query_row(
                "INSERT INTO labels (text, context, eeg_start, eeg_end, wall_start, wall_end,
                                 label_start, label_end,
                                 created_at, text_embedding, context_embedding, embedding_model)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?5, ?6, ?7, ?8, ?9, ?10)
             RETURNING id",
                skill_data::duck::params![
                    req.text,
                    context,
                    eeg_start as i64,
                    eeg_end as i64,
                    now_secs as i64,
                    now_secs as i64,
                    now_secs as i64,
                    text_blob,
                    ctx_blob,
                    EMBED_MODEL_NAME,
                ],
                |r| r.get::<_, i64>(0),
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;

        // Insert into daemon-owned HNSW indices.
        // On dimension mismatch, insert_label auto-rebuilds the index so the
        // new label is immediately searchable.
        let text_emb_ref = text_emb.as_deref().unwrap_or(&[]);
        let ctx_emb_ref = ctx_emb.as_deref().unwrap_or(&[]);
        let insert_result = skill_label_index::insert_label(
            &skill_dir,
            id,
            text_emb_ref,
            ctx_emb_ref,
            eeg_start,
            eeg_end,
            &label_index,
        );
        if insert_result.rebuilt {
            eprintln!("[labels] HNSW indices rebuilt due to embedding model change");
        }

        Ok::<_, anyhow::Error>(LabelEntry {
            id,
            text: req.text,
            context: Some(context),
            eeg_start,
            eeg_end,
            created_at: now,
            embedding_model: Some(EMBED_MODEL_NAME.to_string()),
        })
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiError {
                code: "task_error",
                message: e.to_string(),
            }),
        )
    })?
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiError {
                code: "db_error",
                message: e.to_string(),
            }),
        )
    })?;

    Ok(Json(result))
}

/// Internal helper for daemon-side callers (e.g. calibration runner).
/// Submits a label without going through HTTP.
pub async fn submit_label_internal(state: &AppState, text: &str, eeg_start: u64, eeg_end: u64) -> Result<(), String> {
    submit_label_with_context_internal(state, text, "", eeg_start, eeg_end).await
}

/// [`submit_label_internal`] with a context line (stored, not embedded).
pub async fn submit_label_with_context_internal(
    state: &AppState,
    text: &str,
    context: &str,
    eeg_start: u64,
    eeg_end: u64,
) -> Result<(), String> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let label_index = state.label_index.clone();
    let embedder = state.text_embedder.clone();
    let text = text.to_string();
    let context = context.to_string();

    tokio::task::spawn_blocking(move || {
        let conn = open_labels_db(&skill_dir).map_err(|e| e.to_string())?;
        let now_secs = eeg_start;

        let text_emb = embedder.embed_document(&text);
        let _ctx_emb: Option<Vec<f32>> = None;
        let text_blob = text_emb.as_ref().map(|v| f32_to_blob(v));

        let id = conn
            .query_row(
                "INSERT INTO labels (text, context, eeg_start, eeg_end, wall_start, wall_end,
                                 label_start, label_end,
                                 created_at, text_embedding, context_embedding, embedding_model)
             VALUES (?1, ?9, ?2, ?3, ?4, ?5, ?4, ?5, ?6, ?7, NULL, ?8)
             RETURNING id",
                skill_data::duck::params![
                    text,
                    eeg_start as i64,
                    eeg_end as i64,
                    now_secs as i64,
                    now_secs as i64,
                    now_unix(),
                    text_blob,
                    EMBED_MODEL_NAME,
                    context,
                ],
                |r| r.get::<_, i64>(0),
            )
            .map_err(|e| e.to_string())?;

        let text_emb_ref = text_emb.as_deref().unwrap_or(&[]);
        let _ = skill_label_index::insert_label(&skill_dir, id, text_emb_ref, &[], eeg_start, eeg_end, &label_index);
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn update_label(
    State(state): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<i64>,
    Json(req): Json<UpdateLabelRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<ApiError>)> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let label_index = state.label_index.clone();
    let embedder = state.text_embedder.clone();

    tokio::task::spawn_blocking(move || {
        let conn = open_labels_db(&skill_dir).map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ApiError {
                    code: "db_error",
                    message: e.to_string(),
                }),
            )
        })?;
        let context = req.context.clone().unwrap_or_default();

        // Re-embed updated text/context (indexed documents)
        let text_emb = embedder.embed_document(&req.text);
        let ctx_emb = embedder.embed_document(&context);
        let text_blob = text_emb.as_ref().map(|v| f32_to_blob(v));
        let ctx_blob = ctx_emb.as_ref().map(|v| f32_to_blob(v));

        conn.execute(
            "UPDATE labels SET text = ?1, context = ?2, text_embedding = ?3,
                    context_embedding = ?4, embedding_model = ?5
             WHERE id = ?6",
            skill_data::duck::params![req.text, context, text_blob, ctx_blob, EMBED_MODEL_NAME, id],
        )
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ApiError {
                    code: "db_error",
                    message: e.to_string(),
                }),
            )
        })?;

        // Rebuild HNSW indices to pick up the change (catch dimension panics)
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            skill_label_index::rebuild(&skill_dir, &label_index);
        }));

        Ok(Json(serde_json::json!({ "ok": true })))
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiError {
                code: "task_error",
                message: e.to_string(),
            }),
        )
    })?
}

async fn delete_label(
    State(state): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<i64>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<ApiError>)> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let label_index = state.label_index.clone();

    tokio::task::spawn_blocking(move || {
        let conn = open_labels_db(&skill_dir).map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ApiError {
                    code: "db_error",
                    message: e.to_string(),
                }),
            )
        })?;
        conn.execute("DELETE FROM labels WHERE id = ?1", skill_data::duck::params![id])
            .map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ApiError {
                        code: "db_error",
                        message: e.to_string(),
                    }),
                )
            })?;

        // Rebuild HNSW indices after deletion
        skill_label_index::rebuild(&skill_dir, &label_index);

        Ok(Json(serde_json::json!({ "ok": true })))
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiError {
                code: "task_error",
                message: e.to_string(),
            }),
        )
    })?
}

/// Semantic search across labels using HNSW.
async fn search_labels(State(state): State<AppState>, Json(req): Json<SearchLabelsRequest>) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let label_index = state.label_index.clone();
    let embedder = state.text_embedder.clone();
    let k = req.k.unwrap_or(10);
    let ef = req.ef.unwrap_or(64);
    let mode = req.mode.clone().unwrap_or_else(|| "text".into());
    let query_text = req.query.clone();
    let distinct = req.distinct == Some(true);
    // Distinct: look further, so k different texts survive the collapsing.
    let fetch = if distinct { (k * 8).clamp(k, 400) } else { k };

    let results = tokio::task::spawn_blocking(move || {
        // Embed the search query
        let Some(query_vec) = embedder.embed_query(&query_text) else {
            return serde_json::json!({ "results": [], "error": "failed to embed query" });
        };

        let ef = ef.max(fetch);
        let neighbors = match mode.as_str() {
            "context" => skill_label_index::search_by_context_vec(&query_vec, fetch, ef, &skill_dir, &label_index),
            _ => skill_label_index::search_by_text_vec(&query_vec, fetch, ef, &skill_dir, &label_index),
        };
        if distinct {
            let hits = serde_json::to_value(&neighbors).unwrap_or_default();
            return serde_json::json!({ "results": distinct_by_text(hits.as_array().cloned().unwrap_or_default(), k) });
        }

        serde_json::json!({ "results": neighbors })
    })
    .await
    .unwrap_or_else(|e| serde_json::json!({ "results": [], "error": e.to_string() }));

    Json(results)
}

/// The nearest hit of each text (`hits` are nearest first), with `count`:
/// how many hits had that text, and `last_at`: the newest one's time.
fn distinct_by_text(hits: Vec<serde_json::Value>, k: usize) -> Vec<serde_json::Value> {
    let mut out: Vec<serde_json::Value> = vec![];
    let mut seen: Vec<String> = vec![];
    for h in hits {
        let key = h["text"].as_str().unwrap_or("").trim().to_lowercase();
        let at = h["created_at"].as_i64().unwrap_or(0);
        match seen.iter().position(|s| *s == key) {
            Some(i) => {
                let o = &mut out[i];
                o["count"] = (o["count"].as_u64().unwrap_or(1) + 1).into();
                if at > o["last_at"].as_i64().unwrap_or(0) {
                    o["last_at"] = at.into();
                }
            }
            None => {
                let mut h = h;
                h["count"] = 1.into();
                h["last_at"] = at.into();
                seen.push(key);
                out.push(h);
            }
        }
    }
    out.truncate(k);
    out
}

/// Search labels by EEG similarity for a given time window.
async fn search_labels_by_eeg(
    State(state): State<AppState>,
    Json(req): Json<SearchByEegRequest>,
) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let label_index = state.label_index.clone();
    let k = req.k.unwrap_or(10);

    let results = tokio::task::spawn_blocking(move || {
        // Get mean EEG embedding for the query window
        let Some(query_vec) = skill_label_index::mean_eeg_for_window(&skill_dir, req.start_utc, req.end_utc) else {
            return serde_json::json!({ "results": [], "error": "no EEG data in window" });
        };

        let neighbors = skill_label_index::search_by_eeg_vec(&query_vec, k, 64, &skill_dir, &label_index);
        serde_json::json!({ "results": neighbors })
    })
    .await
    .unwrap_or_else(|e| serde_json::json!({ "results": [], "error": e.to_string() }));

    Json(results)
}

/// Full rebuild of all HNSW label indices from `labels.sqlite`.
async fn rebuild_label_index(State(state): State<AppState>) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let label_index = state.label_index.clone();

    let stats = tokio::task::spawn_blocking(move || skill_label_index::rebuild(&skill_dir, &label_index))
        .await
        .ok();

    match stats {
        Some(s) => Json(serde_json::json!({
            "ok": true,
            "text_nodes": s.text_nodes,
            "eeg_nodes": s.eeg_nodes,
            "eeg_skipped": s.eeg_skipped,
        })),
        None => Json(serde_json::json!({ "ok": false, "error": "rebuild task failed" })),
    }
}

async fn get_label_index_backend(State(state): State<AppState>) -> Json<serde_json::Value> {
    let backend = state.label_index.preferred_backend();
    Json(serde_json::json!({
        "backend": backend.as_str(),
        "available": ["hnsw", "turboquant"],
        "aliases": { "turboquant": ["turbovec", "turbo_vec", "tv"] },
    }))
}

async fn set_label_index_backend(
    State(state): State<AppState>,
    Json(req): Json<SetLabelIndexBackendRequest>,
) -> Json<serde_json::Value> {
    let Some(backend) = skill_label_index::LabelIndexBackend::parse(&req.backend) else {
        return Json(serde_json::json!({
            "ok": false,
            "error": "backend must be 'hnsw' or 'turboquant'",
        }));
    };

    state.label_index.set_preferred_backend(backend);
    let backend_name = backend.as_str().to_string();
    patch_user_settings_sync(&state, move |s| {
        s.label_index_backend = backend_name;
    });

    Json(serde_json::json!({
        "ok": true,
        "backend": backend.as_str(),
    }))
}

async fn benchmark_label_index(
    State(state): State<AppState>,
    Json(req): Json<SearchLabelsRequest>,
) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let label_index = state.label_index.clone();
    let embedder = state.text_embedder.clone();
    let k = req.k.unwrap_or(10);
    let ef = req.ef.unwrap_or(64);
    let mode = req.mode.clone().unwrap_or_else(|| "text".into());
    let query_text = req.query.clone();

    let result = tokio::task::spawn_blocking(move || {
        let Some(query_vec) = embedder.embed_query(&query_text) else {
            return serde_json::json!({ "ok": false, "error": "failed to embed query" });
        };
        let benchmarks = match mode.as_str() {
            "context" => skill_label_index::benchmark_context_vec(&query_vec, k, ef, &skill_dir, &label_index),
            "eeg" => skill_label_index::benchmark_eeg_vec(&query_vec, k, ef, &skill_dir, &label_index),
            _ => skill_label_index::benchmark_text_vec(&query_vec, k, ef, &skill_dir, &label_index),
        };
        let comparison = skill_label_index::compare_benchmarks(&benchmarks);
        serde_json::json!({
            "ok": true,
            "mode": mode,
            "preferred_backend": label_index.preferred_backend().as_str(),
            "benchmarks": benchmarks,
            "comparison": comparison,
        })
    })
    .await
    .unwrap_or_else(|e| serde_json::json!({ "ok": false, "error": e.to_string() }));

    Json(result)
}

/// Stats about the current in-memory label indices.
async fn label_index_stats(State(state): State<AppState>) -> Json<serde_json::Value> {
    let label_index = state.label_index.clone();
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let hnsw = label_index.hnsw_counts();
    let turbovec = label_index.turbovec_counts();
    let memory = label_index.memory_footprint(&skill_dir);
    Json(serde_json::json!({
        "preferred_backend": label_index.preferred_backend().as_str(),
        "text_nodes": hnsw.text_nodes,
        "context_nodes": hnsw.context_nodes,
        "eeg_nodes": hnsw.eeg_nodes,
        "hnsw": hnsw,
        "turbovec": turbovec,
        "memory": memory,
    }))
}

/// Report how many labels use a different embedding model than the current one.
async fn label_embedding_status(State(state): State<AppState>) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();

    let result = tokio::task::spawn_blocking(move || {
        let Ok(conn) = open_labels_db(&skill_dir) else {
            return serde_json::json!({
                "current_model": EMBED_MODEL_NAME,
                "total": 0,
                "stale": 0,
                "models": {},
            });
        };

        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM labels", [], |r| r.get(0))
            .unwrap_or(0);

        let stale: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM labels WHERE embedding_model IS NULL OR embedding_model != ?1",
                skill_data::duck::params![EMBED_MODEL_NAME],
                |r| r.get(0),
            )
            .unwrap_or(0);

        // Collect distinct models and their counts.
        let models: serde_json::Value = conn
            .prepare("SELECT COALESCE(embedding_model, '(none)'), COUNT(*) FROM labels GROUP BY embedding_model")
            .map(|mut stmt| {
                let rows: Vec<(String, i64)> = stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)))
                    .map(|rows| rows.filter_map(Result::ok).collect())
                    .unwrap_or_default();
                rows
            })
            .map(|rows| {
                let mut m = serde_json::Map::new();
                for (model, count) in rows {
                    m.insert(model, serde_json::json!(count));
                }
                serde_json::Value::Object(m)
            })
            .unwrap_or_default();

        serde_json::json!({
            "current_model": EMBED_MODEL_NAME,
            "total": total,
            "stale": stale,
            "models": models,
        })
    })
    .await
    .unwrap_or_else(|_| serde_json::json!({ "current_model": EMBED_MODEL_NAME, "total": 0, "stale": 0 }));

    Json(result)
}

/// Re-embed all labels with the current embedding model and rebuild indices.
/// Re-embed every label's text + context (as documents) and rebuild the label
/// HNSW. Shared by the `reembed_all_labels` route and the embedding-scheme
/// migration. Returns the number of labels processed.
pub(crate) fn reembed_all_labels_blocking(
    skill_dir: &std::path::Path,
    reembed_cfg: &skill_settings::ReembedConfig,
    label_index: &skill_label_index::LabelIndexState,
    embedder: &crate::text_embedder::SharedTextEmbedder,
) -> anyhow::Result<usize> {
    let conn = open_labels_db(skill_dir)?;
    let mut stmt = conn.prepare("SELECT id, text, COALESCE(context, '') FROM labels ORDER BY id")?;
    let rows: Vec<(i64, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default();

    let total = rows.len();
    let batch_size = reembed_cfg.batch_size.max(1);
    let batch_delay = std::time::Duration::from_millis(reembed_cfg.batch_delay_ms);
    for (i, (id, text, context)) in rows.iter().enumerate() {
        let text_emb = embedder.embed_document(text);
        let ctx_emb = embedder.embed_document(context);
        let text_blob = text_emb.as_ref().map(|v| f32_to_blob(v));
        let ctx_blob = ctx_emb.as_ref().map(|v| f32_to_blob(v));

        conn.execute(
            "UPDATE labels SET text_embedding = ?1, context_embedding = ?2, embedding_model = ?3 WHERE id = ?4",
            skill_data::duck::params![text_blob, ctx_blob, EMBED_MODEL_NAME, id],
        )?;

        // Yield between batches to avoid saturating the CPU.
        if (i + 1) % batch_size == 0 && batch_delay.as_millis() > 0 {
            std::thread::sleep(batch_delay);
        }
    }

    // Rebuild HNSW indices with new embeddings.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        skill_label_index::rebuild(skill_dir, label_index);
    }));

    Ok(total)
}

async fn reembed_all_labels(State(state): State<AppState>) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let reembed_cfg = crate::routes::settings_io::load_user_settings(&state).reembed;
    let label_index = state.label_index.clone();
    let embedder = state.text_embedder.clone();

    let result = tokio::task::spawn_blocking(move || {
        reembed_all_labels_blocking(&skill_dir, &reembed_cfg, &label_index, &embedder)
    })
    .await
    .map_err(|e| format!("{e}"))
    .and_then(|r| r.map_err(|e| format!("{e}")));

    match result {
        Ok(total) => Json(serde_json::json!({
            "ok": true, "total": total, "updated": total, "model": EMBED_MODEL_NAME,
        })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e })),
    }
}
