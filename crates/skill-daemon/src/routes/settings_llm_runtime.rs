// SPDX-License-Identifier: GPL-3.0-only
//! Runtime/server/catalog/download LLM handlers extracted from settings.

use axum::{extract::State, Json};

use crate::{
    routes::{
        settings::{
            BoolValueRequest, FilenameRequest, HfFilesParams, HfSearchParams, LlmAddModelRequest, LlmFilenameRequest,
        },
        settings_io::modify_settings_blocking,
    },
    state::AppState,
};

// Only the `llm`-gated handlers below persist settings this way.
#[cfg(feature = "llm")]
use crate::routes::settings_io::patch_user_settings_sync;

#[cfg(feature = "llm")]
#[derive(Clone)]
struct DaemonLlmEmitter {
    events_tx: tokio::sync::broadcast::Sender<skill_daemon_common::EventEnvelope>,
}

#[cfg(feature = "llm")]
impl skill_llm::LlmEventEmitter for DaemonLlmEmitter {
    fn emit_event(&self, event: &str, payload: serde_json::Value) {
        let ts_unix_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let _ = self.events_tx.send(skill_daemon_common::EventEnvelope {
            r#type: format!("Llm{}", event.replace(':', "_")),
            ts_unix_ms,
            correlation_id: None,
            payload,
        });
    }
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn emit_daemon_event(state: &AppState, event_type: &str, payload: serde_json::Value) {
    let ts_unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let _ = state.events_tx.send(skill_daemon_common::EventEnvelope {
        r#type: event_type.to_string(),
        ts_unix_ms,
        correlation_id: None,
        payload,
    });
}

/// Give the LLM a semantic skill ranker backed by the daemon's text embedder.
///
/// Lives here because the embedder is daemon state and `skill-llm` cannot
/// reach it — `skill-daemon-state` already depends on `skill-llm`, so the
/// dependency only runs one way.
///
/// The skill vectors are embedded once and cached: there are ~30 of them and
/// they only change when skills are reloaded, so re-embedding per turn would
/// trade the prompt-size win straight back for latency. Only the user's
/// prompt is embedded per turn.
#[cfg(feature = "llm")]
fn install_skill_ranker(srv: &std::sync::Arc<skill_llm::LlmServerState>, state: &AppState) {
    use std::sync::Mutex;

    let embedder = state.text_embedder.clone();
    /// Embedded skill texts, keyed by the texts they were built from.
    ///
    /// Named because the tuple is otherwise two parallel vectors whose
    /// relationship is only legible from the code that built them.
    type SkillVectorCache = Mutex<Option<(Vec<String>, Vec<Vec<f32>>)>>;

    // Keyed by the skill set it was built from, so a reload invalidates it
    // rather than ranking against descriptions that no longer exist.
    let cache: SkillVectorCache = Mutex::new(None);

    srv.set_skill_ranker(std::sync::Arc::new(move |prompt, skills, top_n| {
        if skills.len() <= top_n {
            return Some(skills);
        }
        // A cold embedder must not hold the turn: loading it inline took
        // ~3.5 min of a one-line question. Rank by word overlap this time
        // (what `None` means to the caller) and have it ready for the next.
        if !embedder.is_loaded() {
            embedder.warm_in_background();
            return None;
        }
        let texts: Vec<String> = skills.iter().map(skill_skills::skill_embedding_text).collect();

        let mut guard = cache.lock().ok()?;
        let fresh = guard.as_ref().is_some_and(|(keys, _)| keys == &texts);
        if !fresh {
            let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
            // `None` here means embedding failed; the caller falls back to
            // word overlap, which is the whole point of the Option.
            // `embed_documents`, not `embed_batch`: nomic is an asymmetric
            // retrieval model and wants the indexed side tagged
            // `search_document:` against a `search_query:` prompt. Embedding
            // both sides identically measurably costs recall.
            let vecs = embedder.embed_documents(refs)?;
            if vecs.len() != texts.len() {
                return None;
            }
            *guard = Some((texts.clone(), vecs));
        }
        let (_, skill_vecs) = guard.as_ref()?;

        let prompt_vec = embedder.embed_query(prompt)?;
        Some(skill_skills::rank_skills_by_embedding(
            prompt,
            skills,
            &prompt_vec,
            skill_vecs,
            top_n,
        ))
    }));
}

#[cfg(not(feature = "llm"))]
fn install_skill_ranker(_srv: &std::sync::Arc<skill_llm::LlmServerState>, _state: &AppState) {}

fn persist_llm_catalog(state: &AppState) {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    if let Ok(cat) = state.llm_catalog.lock() {
        cat.save(&skill_dir);
    }
}

fn infer_quant(filename: &str) -> String {
    let upper = filename.to_uppercase();
    for q in [
        "IQ4_NL", "IQ4_XS", "IQ3_XXS", "IQ3_XS", "IQ3_M", "IQ3_S", "IQ2_XXS", "IQ2_XS", "IQ2_M", "IQ2_S", "Q6_K_L",
        "Q6_K", "Q5_K_L", "Q5_K_M", "Q5_K_S", "Q4_K_L", "Q4_K_M", "Q4_K_S", "Q4_0", "Q4_1", "Q3_K_XL", "Q3_K_L",
        "Q3_K_M", "Q3_K_S", "Q2_K_L", "Q2_K", "Q8_0", "Q8_1", "BF16", "F16", "F32",
    ] {
        if upper.contains(q) {
            return q.to_string();
        }
    }
    "unknown".to_string()
}

fn set_download_state(
    state: &AppState,
    filename: &str,
    new_state: skill_llm::catalog::DownloadState,
    msg: Option<String>,
) {
    if let Ok(mut cat) = state.llm_catalog.lock() {
        if let Some(e) = cat.entries.iter_mut().find(|e| e.filename == filename) {
            e.state = new_state.clone();
            e.status_msg = msg.clone();
            e.initiated_at_unix = Some(now_unix());
            if matches!(e.state, skill_llm::catalog::DownloadState::Downloaded) {
                e.progress = 1.0;
            }
        }
    }
    persist_llm_catalog(state);
    emit_daemon_event(
        state,
        "LlmDownloadUpdated",
        serde_json::json!({
            "filename": filename,
            "state": new_state,
            "status_msg": msg
        }),
    );
}

/// Where `filename`'s download stands: the live progress if a download task
/// has one, else the catalog's state; `None` for a file not in the catalog.
fn current_download_state(state: &AppState, filename: &str) -> Option<skill_llm::catalog::DownloadState> {
    let live = state
        .llm_downloads
        .get_cloned(filename)
        .and_then(|p| p.lock().ok().map(|g| g.state.clone()));
    live.or_else(|| {
        state
            .llm_catalog
            .lock()
            .ok()?
            .entries
            .iter()
            .find(|e| e.filename == filename)
            .map(|e| e.state.clone())
    })
}

fn set_live_download_cancel_flags(state: &AppState, filename: &str, cancelled: bool, pause_requested: bool) {
    let progress_opt = state.llm_downloads.get_cloned(filename);
    if let Some(progress) = progress_opt {
        if let Ok(mut p) = progress.lock() {
            p.cancelled = cancelled;
            p.pause_requested = pause_requested;
        }
    }
}

fn spawn_model_download(state: AppState, filename: String) {
    tokio::spawn(async move {
        let entry_opt = state
            .llm_catalog
            .lock()
            .ok()
            .and_then(|cat| cat.entries.iter().find(|e| e.filename == filename).cloned());
        let Some(entry) = entry_opt else {
            return;
        };

        let progress = std::sync::Arc::new(std::sync::Mutex::new(skill_llm::catalog::DownloadProgress {
            filename: entry.filename.clone(),
            state: skill_llm::catalog::DownloadState::Downloading,
            ..Default::default()
        }));

        let _ = state.llm_downloads.insert(filename.clone(), progress.clone());

        let progress_for_job = progress.clone();
        let entry_for_job = entry.clone();
        let mut job =
            tokio::task::spawn_blocking(move || skill_llm::catalog::download_model(&entry_for_job, &progress_for_job));

        loop {
            if job.is_finished() {
                break;
            }
            if let Ok(p) = progress.lock() {
                if let Ok(mut cat) = state.llm_catalog.lock() {
                    if let Some(e) = cat.entries.iter_mut().find(|e| e.filename == filename) {
                        e.state = p.state.clone();
                        e.progress = p.progress;
                        e.status_msg = p.status_msg.clone();
                        e.initiated_at_unix = Some(now_unix());
                    }
                }
                emit_daemon_event(
                    &state,
                    "LlmDownloadProgress",
                    serde_json::json!({
                        "filename": filename.clone(),
                        "state": p.state.clone(),
                        "progress": p.progress,
                        "status_msg": p.status_msg.clone(),
                        "current_shard": p.current_shard,
                        "shard_count": p.total_shards
                    }),
                );
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }

        let res = (&mut job).await;

        state.llm_downloads.remove(&filename);

        match res {
            Ok(Ok(path)) => {
                if let Ok(mut cat) = state.llm_catalog.lock() {
                    if let Some(e) = cat.entries.iter_mut().find(|e| e.filename == filename) {
                        e.state = skill_llm::catalog::DownloadState::Downloaded;
                        e.progress = 1.0;
                        e.local_path = Some(path);
                        e.status_msg = Some("Downloaded".to_string());
                    }
                }
                persist_llm_catalog(&state);
                emit_daemon_event(
                    &state,
                    "LlmDownloadCompleted",
                    serde_json::json!({"filename": filename.clone()}),
                );
            }
            Ok(Err(err)) => {
                let msg = err.to_string();
                let st = if msg.contains("paused") {
                    skill_llm::catalog::DownloadState::Paused
                } else if msg.contains("cancelled") {
                    skill_llm::catalog::DownloadState::Cancelled
                } else {
                    skill_llm::catalog::DownloadState::Failed
                };
                set_download_state(&state, &filename, st, Some(msg));
            }
            Err(err) => {
                set_download_state(
                    &state,
                    &filename,
                    skill_llm::catalog::DownloadState::Failed,
                    Some(err.to_string()),
                );
            }
        }
    });
}

pub(crate) async fn llm_server_start_impl(State(state): State<AppState>) -> Json<serde_json::Value> {
    #[cfg(feature = "llm")]
    {
        let mut cfg = state.llm_config.lock().map(|g| g.clone()).unwrap_or_default();
        let mut cat = state.llm_catalog.lock().map(|g| g.clone()).unwrap_or_default();
        let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
        let cell = state.llm_state_cell.clone();
        let log_buf = state.llm_log_buffer.clone();
        crate::routes::settings_llm::wire_skill_api(&mut cfg.tools, &state);

        // UX: pressing "Start" should start the server even if the user left
        // the global enable toggle off. Persist this so subsequent starts work.
        if !cfg.enabled {
            cfg.enabled = true;
            if let Ok(mut g) = state.llm_config.lock() {
                g.enabled = true;
            }
            patch_user_settings_sync(&state, |s| {
                s.llm.enabled = true;
            });
        }

        if cell.lock().ok().and_then(|g| g.clone()).is_some() {
            return Json(serde_json::json!({"ok": true, "result": "already_running"}));
        }

        // External OpenAI-compatible servers do not use a local GGUF file.
        if cfg.runtime != skill_llm::LlmInferenceRuntime::OpenAiCompat {
            // Nothing selected, something downloaded: Start uses it (and keeps it
            // selected), rather than asking the user to pick first.
            if cat.model_path_to_load(cfg.model_path.as_deref()).is_none() && cat.pick_downloaded() {
                if let Ok(mut g) = state.llm_catalog.lock() {
                    g.active_model = cat.active_model.clone();
                }
                persist_llm_catalog(&state);
            }

            if cat.model_path_to_load(cfg.model_path.as_deref()).is_none() {
                let error = if !cat.active_model.is_empty() {
                    format!(
                        "selected model '{}' is not downloaded — download it in Settings → LLM \
                         (or pick another downloaded model)",
                        cat.active_model
                    )
                } else {
                    "no model is downloaded yet — download one in Settings → LLM".to_string()
                };
                set_start_error(&state, Some(error.clone()));
                return Json(serde_json::json!({
                    "ok": false,
                    "result": "failed",
                    "error": error,
                }));
            }
        }

        // Broadcast "loading" so the UI can immediately reflect the transition.
        if let Ok(mut st) = state.llm_status.lock() {
            *st = "loading".to_string();
        }
        state.broadcast("llm:status", serde_json::json!({"status": "loading"}));

        let emitter: std::sync::Arc<dyn skill_llm::LlmEventEmitter> = std::sync::Arc::new(DaemonLlmEmitter {
            events_tx: state.events_tx.clone(),
        });
        match tokio::task::spawn_blocking(move || skill_llm::try_init(&cfg, &cat, emitter, log_buf, &skill_dir)).await {
            Ok(Ok(srv)) => {
                set_start_error(&state, None);
                let model_name = srv.model_name.clone();
                install_skill_ranker(&srv, &state);
                if let Ok(mut g) = cell.lock() {
                    *g = Some(srv);
                }
                if let Ok(mut st) = state.llm_status.lock() {
                    *st = "running".to_string();
                }
                if let Ok(mut m) = state.llm_model_name.lock() {
                    *m = model_name;
                }
                state.broadcast("llm:status", serde_json::json!({"status": "running"}));
                return Json(serde_json::json!({"ok": true, "result": "starting"}));
            }
            // Why it did not start, in words the user can act on.
            Ok(Err(why)) => {
                set_start_error(&state, Some(why.clone()));
                if let Ok(mut st) = state.llm_status.lock() {
                    *st = "stopped".to_string();
                }
                state.broadcast("llm:status", serde_json::json!({"status": "stopped", "error": why}));
                return Json(serde_json::json!({"ok": false, "result": "failed", "error": why}));
            }
            Err(e) => {
                if let Ok(mut st) = state.llm_status.lock() {
                    *st = "stopped".to_string();
                }
                set_start_error(&state, Some(e.to_string()));
                state.broadcast("llm:status", serde_json::json!({"status": "stopped"}));
                return Json(serde_json::json!({"ok": false, "result": "failed", "error": e.to_string()}));
            }
        }
    }

    // No server in this build: say so, rather than claim it runs.
    #[cfg(not(feature = "llm"))]
    {
        let why = "this build has no LLM server".to_string();
        set_start_error(&state, Some(why.clone()));
        Json(serde_json::json!({"ok": false, "result": "failed", "error": why}))
    }
}

/// Remembers why the last start failed (`None`: it started), for the status.
fn set_start_error(state: &AppState, why: Option<String>) {
    if let Ok(mut e) = state.llm_start_error.lock() {
        *e = why;
    }
}

/// Why the last start failed, if it did.
fn start_error(state: &AppState) -> serde_json::Value {
    state
        .llm_start_error
        .lock()
        .ok()
        .and_then(|e| e.clone())
        .map_or(serde_json::Value::Null, serde_json::Value::String)
}

pub(crate) async fn llm_server_stop_impl(State(state): State<AppState>) -> Json<serde_json::Value> {
    #[cfg(feature = "llm")]
    {
        skill_llm::shutdown_cell(&state.llm_state_cell);

        // Persist enabled = false so the server stays stopped across daemon
        // restarts.  Mirrors the `enabled = true` write in llm_server_start_impl.
        if let Ok(mut g) = state.llm_config.lock() {
            g.enabled = false;
        }
        patch_user_settings_sync(&state, |s| {
            s.llm.enabled = false;
        });
    }
    if let Ok(mut st) = state.llm_status.lock() {
        *st = "stopped".to_string();
    }
    state.broadcast("llm:status", serde_json::json!({"status": "stopped"}));
    Json(serde_json::json!({"ok": true}))
}

pub(crate) async fn llm_server_status_impl(State(state): State<AppState>) -> Json<serde_json::Value> {
    #[cfg(feature = "llm")]
    {
        use std::sync::atomic::Ordering;
        let (status, model_name) = skill_llm::cell_status(&state.llm_state_cell);
        let (n_ctx, supports_vision, supports_tools) = state
            .llm_state_cell
            .lock()
            .ok()
            .and_then(|g| {
                g.as_ref().map(|srv| {
                    (
                        srv.n_ctx.load(Ordering::Relaxed),
                        srv.vision_ready.load(Ordering::Relaxed),
                        srv.is_ready(),
                    )
                })
            })
            .unwrap_or((0, false, false));

        return Json(serde_json::json!({
            "status": serde_json::to_value(status).unwrap_or(serde_json::json!("stopped")),
            "model_name": model_name,
            "n_ctx": n_ctx,
            "supports_vision": supports_vision,
            "supports_tools": supports_tools,
            "start_error": start_error(&state)
        }));
    }

    #[cfg(not(feature = "llm"))]
    {
        Json(serde_json::json!({
            "status": "stopped",
            "model_name": "",
            "n_ctx": 0,
            "supports_vision": false,
            "supports_tools": false,
            "start_error": start_error(&state)
        }))
    }
}

pub(crate) async fn llm_server_logs_impl(State(state): State<AppState>) -> Json<Vec<serde_json::Value>> {
    #[cfg(feature = "llm")]
    {
        let logs = state
            .llm_log_buffer
            .lock()
            .map(|q| q.iter().filter_map(|e| serde_json::to_value(e).ok()).collect())
            .unwrap_or_default();
        return Json(logs);
    }

    #[cfg(not(feature = "llm"))]
    {
        let _ = state;
        Json(Vec::<serde_json::Value>::new())
    }
}

pub(crate) async fn llm_server_switch_model_impl(
    State(state): State<AppState>,
    Json(req): Json<FilenameRequest>,
) -> Json<serde_json::Value> {
    if let Ok(mut cat) = state.llm_catalog.lock() {
        cat.active_model = req.filename.clone();
        if !cat.active_mmproj_matches_active_model() {
            cat.active_mmproj.clear();
        }
    }
    persist_llm_catalog(&state);

    #[cfg(feature = "llm")]
    {
        if let Ok(mut cfg) = state.llm_config.lock() {
            let cat = state.llm_catalog.lock().map(|g| g.clone()).unwrap_or_default();
            cfg.model_path = cat.active_model_path();
            cfg.mmproj = if cfg.autoload_mmproj {
                cat.active_mmproj_path()
            } else {
                None
            };
        }
        // Persist the new model, as llm_set_active_model_impl does (issue #92).
        let model_path = state.llm_config.lock().ok().and_then(|c| c.model_path.clone());
        patch_user_settings_sync(&state, move |s| s.llm.model_path = model_path);
        skill_llm::shutdown_cell(&state.llm_state_cell);
        let _ = llm_server_start_impl(State(state.clone())).await;
    }

    Json(serde_json::json!({"ok": true, "result": "switching"}))
}

pub(crate) async fn llm_server_switch_mmproj_impl(
    State(state): State<AppState>,
    Json(req): Json<FilenameRequest>,
) -> Json<serde_json::Value> {
    if let Ok(mut cat) = state.llm_catalog.lock() {
        cat.active_mmproj = req.filename.clone();
    }
    persist_llm_catalog(&state);

    #[cfg(feature = "llm")]
    {
        if let Ok(mut cfg) = state.llm_config.lock() {
            let cat = state.llm_catalog.lock().map(|g| g.clone()).unwrap_or_default();
            cfg.mmproj = if cfg.autoload_mmproj {
                cat.active_mmproj_path()
            } else {
                None
            };
        }
        skill_llm::shutdown_cell(&state.llm_state_cell);
        let _ = llm_server_start_impl(State(state.clone())).await;
    }

    Json(serde_json::json!({"ok": true, "result": "switching"}))
}

pub(crate) async fn llm_get_catalog_impl(State(state): State<AppState>) -> Json<serde_json::Value> {
    let cat = state.llm_catalog.lock().map(|g| g.clone()).unwrap_or_default();
    Json(serde_json::to_value(cat).unwrap_or_default())
}

/// Current local-model-discovery settings (defaults when the LLM feature is
/// compiled out, where `state.llm_config` does not exist).
#[cfg(feature = "llm")]
fn discovery_cfg(state: &AppState) -> skill_llm::config::ModelDiscoveryConfig {
    state.llm_config.lock().map(|c| c.discovery.clone()).unwrap_or_default()
}
#[cfg(not(feature = "llm"))]
fn discovery_cfg(_state: &AppState) -> skill_llm::config::ModelDiscoveryConfig {
    skill_llm::config::ModelDiscoveryConfig::default()
}

pub(crate) async fn llm_refresh_catalog_impl(State(state): State<AppState>) -> Json<serde_json::Value> {
    let cfg = discovery_cfg(&state);
    if let Ok(mut cat) = state.llm_catalog.lock() {
        cat.refresh_cache();
        cat.apply_discovery(&cfg);
        cat.auto_select();
    }
    persist_llm_catalog(&state);
    Json(serde_json::json!({"ok": true}))
}

/// Re-scan local app caches (LM Studio, Ollama, Lemonade, HF, …) for GGUF
/// models and return the discovered overlay.
///
/// `GET /llm/catalog/discovered`. Mutates the shared catalog so the discovered
/// entries are immediately selectable via the normal `switch-model` flow;
/// returns just the discovered subset for a dedicated UI section.
pub(crate) async fn llm_discover_local_impl(State(state): State<AppState>) -> Json<serde_json::Value> {
    let cfg = discovery_cfg(&state);
    let models: Vec<skill_llm::catalog::LlmModelEntry> = if let Ok(mut cat) = state.llm_catalog.lock() {
        cat.apply_discovery(&cfg);
        cat.entries.iter().filter(|e| e.is_discovered()).cloned().collect()
    } else {
        Vec::new()
    };
    persist_llm_catalog(&state);
    Json(serde_json::json!({"ok": true, "enabled": cfg.enabled, "models": models}))
}

// ── HuggingFace model search (GGUF + mlx-community) ─────────────────────

/// Search HuggingFace Hub for model repos.
/// Query: `GET /llm/catalog/search?q=<query>&limit=<n>&format=gguf|mlx`
///
/// Results are always sorted by Hub downloads descending.
pub(crate) async fn llm_search_hf_impl(
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<HfSearchParams>,
) -> Json<serde_json::Value> {
    let query = params.q.trim().to_string();
    if query.is_empty() {
        return Json(serde_json::json!({"ok": false, "error": "empty query"}));
    }
    let limit = params.limit.unwrap_or(12).min(50);
    let format = params.format.as_deref().unwrap_or("gguf").trim().to_ascii_lowercase();
    let mlx = format == "mlx" || format == "mlx-community";

    // Resolve HF endpoint from settings or env.
    let hf_endpoint = {
        let settings = crate::routes::settings_io::load_user_settings(&state);
        let ep = settings.hf_endpoint.clone();
        if ep.is_empty() {
            std::env::var("HF_ENDPOINT").unwrap_or_else(|_| "https://huggingface.co".into())
        } else {
            ep
        }
    };

    let hf_token: Option<String> = std::env::var("HF_TOKEN")
        .ok()
        .or_else(|| std::env::var("HUGGING_FACE_HUB_TOKEN").ok());

    // Search HF API — always sort by downloads desc. mlx mode scopes to
    // the mlx-community org; GGUF keeps the legacy `filter=gguf` tag.
    let search_url = if mlx {
        format!(
            "{}/api/models?author=mlx-community&search={}&sort=downloads&direction=-1&limit={}",
            hf_endpoint,
            urlencoding::encode(&query),
            limit
        )
    } else {
        format!(
            "{}/api/models?search={}&filter=gguf&sort=downloads&direction=-1&limit={}",
            hf_endpoint,
            urlencoding::encode(&query),
            limit
        )
    };

    let result = tokio::task::spawn_blocking(move || -> Result<serde_json::Value, String> {
        let agent = ureq::Agent::new_with_config(
            ureq::config::Config::builder()
                .timeout_global(Some(std::time::Duration::from_secs(15)))
                .build(),
        );
        let mut req = agent.get(&search_url).header("User-Agent", "skill-app/1.0");
        if let Some(tok) = &hf_token {
            req = req.header("Authorization", format!("Bearer {tok}"));
        }
        let resp = req.call().map_err(|e| e.to_string())?;
        let models: Vec<serde_json::Value> = resp.into_body().read_json().map_err(|e| e.to_string())?;

        // For each repo, extract key metadata. Hub already sorted by downloads;
        // re-sort locally so a mixed response stays descending.
        let mut results: Vec<serde_json::Value> = models
            .into_iter()
            .filter_map(|m| {
                let id = m.get("id")?.as_str()?.to_string();
                let downloads = m.get("downloads").and_then(|v| v.as_u64()).unwrap_or(0);
                let likes = m.get("likes").and_then(|v| v.as_u64()).unwrap_or(0);
                let tags: Vec<String> = m
                    .get("tags")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                let pipeline_tag = m.get("pipeline_tag").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let author = m.get("author").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let last_modified = m.get("lastModified").and_then(|v| v.as_str()).unwrap_or("").to_string();

                Some(serde_json::json!({
                    "repo": id,
                    "author": author,
                    "downloads": downloads,
                    "likes": likes,
                    "tags": tags,
                    "pipeline_tag": pipeline_tag,
                    "last_modified": last_modified,
                    "format": if mlx { "mlx" } else { "gguf" },
                }))
            })
            .collect();
        results.sort_by(|a, b| {
            let da = a.get("downloads").and_then(|v| v.as_u64()).unwrap_or(0);
            let db = b.get("downloads").and_then(|v| v.as_u64()).unwrap_or(0);
            db.cmp(&da)
        });

        Ok(serde_json::json!({ "ok": true, "results": results, "format": if mlx { "mlx" } else { "gguf" } }))
    })
    .await;

    match result {
        Ok(Ok(v)) => Json(v),
        Ok(Err(e)) => Json(serde_json::json!({"ok": false, "error": e})),
        Err(e) => Json(serde_json::json!({"ok": false, "error": e.to_string()})),
    }
}

/// Fetch files from a specific HF repo.
/// Query: `GET /llm/catalog/search/files?repo=<repo>&format=gguf|mlx`
pub(crate) async fn llm_search_hf_files_impl(
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<HfFilesParams>,
) -> Json<serde_json::Value> {
    let repo = params.repo.trim().to_string();
    if repo.is_empty() {
        return Json(serde_json::json!({"ok": false, "error": "empty repo"}));
    }
    let format = params.format.as_deref().unwrap_or("gguf").trim().to_ascii_lowercase();
    let mlx = format == "mlx" || format == "mlx-community" || repo.starts_with("mlx-community/");

    let hf_endpoint = {
        let settings = crate::routes::settings_io::load_user_settings(&state);
        let ep = settings.hf_endpoint.clone();
        if ep.is_empty() {
            std::env::var("HF_ENDPOINT").unwrap_or_else(|_| "https://huggingface.co".into())
        } else {
            ep
        }
    };

    let hf_token: Option<String> = std::env::var("HF_TOKEN")
        .ok()
        .or_else(|| std::env::var("HUGGING_FACE_HUB_TOKEN").ok());

    let result = tokio::task::spawn_blocking(move || -> Result<serde_json::Value, String> {
        let agent = ureq::Agent::new_with_config(
            ureq::config::Config::builder()
                .timeout_global(Some(std::time::Duration::from_secs(15)))
                .build(),
        );
        // Use the tree API which returns actual file sizes (including LFS).
        let url = format!("{}/api/models/{}/tree/main", hf_endpoint, repo);
        let mut req = agent.get(&url).header("User-Agent", "skill-app/1.0");
        if let Some(tok) = &hf_token {
            req = req.header("Authorization", format!("Bearer {tok}"));
        }
        let resp = req.call().map_err(|e| e.to_string())?;
        let tree: Vec<serde_json::Value> = resp.into_body().read_json().map_err(|e| e.to_string())?;

        let files: Vec<serde_json::Value> = tree
            .iter()
            .filter_map(|s| {
                // Only files, not directories.
                if s.get("type").and_then(|v| v.as_str()) != Some("file") {
                    return None;
                }
                let path = s.get("path")?.as_str()?;
                if mlx {
                    if !is_mlx_snapshot_file(path) {
                        return None;
                    }
                } else {
                    if !path.to_lowercase().ends_with(".gguf") {
                        return None;
                    }
                    // Skip files in subdirectories and imatrix files.
                    if path.contains('/') {
                        return None;
                    }
                    if path.to_lowercase().contains("imatrix") {
                        return None;
                    }
                }
                // Prefer LFS size, fall back to regular size.
                let size = s
                    .get("lfs")
                    .and_then(|l| l.get("size").and_then(|v| v.as_u64()))
                    .or_else(|| s.get("size").and_then(|v| v.as_u64()))
                    .unwrap_or(0);
                let size_gb = size as f64 / 1_073_741_824.0;
                let quant = if mlx {
                    infer_mlx_quant_hint(path)
                } else {
                    infer_quant(path)
                };
                let is_mmproj = path.to_ascii_lowercase().contains("mmproj");
                Some(serde_json::json!({
                    "filename": path,
                    "size_gb": (size_gb * 100.0).round() / 100.0,
                    "quant": quant,
                    "is_mmproj": is_mmproj,
                }))
            })
            .collect();

        // Fetch README (best-effort, don't fail if unavailable).
        let readme: Option<String> = {
            let readme_url = format!("{}/{}/raw/main/README.md", hf_endpoint, repo);
            let mut rreq = agent.get(&readme_url).header("User-Agent", "skill-app/1.0");
            if let Some(tok) = &hf_token {
                rreq = rreq.header("Authorization", format!("Bearer {tok}"));
            }
            match rreq.call() {
                Ok(resp) => {
                    // Limit to ~32 KB to avoid huge READMEs bloating the response.
                    let mut body = resp.into_body();
                    match body.with_config().limit(32_768).read_to_vec() {
                        Ok(buf) => String::from_utf8(buf).ok(),
                        Err(_) => None,
                    }
                }
                Err(_) => None,
            }
        };

        Ok(serde_json::json!({
            "ok": true,
            "repo": repo,
            "files": files,
            "readme": readme,
            "format": if mlx { "mlx" } else { "gguf" },
        }))
    })
    .await;

    match result {
        Ok(Ok(v)) => Json(v),
        Ok(Err(e)) => Json(serde_json::json!({"ok": false, "error": e})),
        Err(e) => Json(serde_json::json!({"ok": false, "error": e.to_string()})),
    }
}

fn is_mlx_snapshot_file(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    if lower.contains('/') {
        return false;
    }
    matches!(
        lower.as_str(),
        "config.json"
            | "tokenizer.json"
            | "tokenizer_config.json"
            | "special_tokens_map.json"
            | "generation_config.json"
            | "model.safetensors.index.json"
            | "chat_template.jinja"
    ) || lower.ends_with(".safetensors")
        || lower.ends_with(".model")
        || lower.starts_with("tokenizer")
}

fn infer_mlx_quant_hint(path: &str) -> String {
    let lower = path.to_ascii_lowercase();
    if lower == "config.json" {
        "config".into()
    } else if lower.ends_with(".safetensors") {
        "safetensors".into()
    } else if lower.contains("tokenizer") {
        "tokenizer".into()
    } else {
        "file".into()
    }
}

pub(crate) async fn llm_add_model_impl(
    State(state): State<AppState>,
    Json(req): Json<LlmAddModelRequest>,
) -> Json<serde_json::Value> {
    let should_download = req.download.unwrap_or(false);
    let format = req.format.as_deref().unwrap_or("").trim().to_ascii_lowercase();
    let is_mlx = format == "mlx"
        || format == "mlx-community"
        || req.repo.starts_with("mlx-community/")
        || req
            .shard_files
            .as_ref()
            .is_some_and(|s| s.iter().any(|f| f.eq_ignore_ascii_case("config.json")));
    let filename = if is_mlx && !req.filename.eq_ignore_ascii_case("config.json") {
        // Snapshot packs always key off config.json so resolve_cached /
        // download_mlx_snapshot treat them as directory models.
        "config.json".to_string()
    } else {
        req.filename.clone()
    };
    let shard_files = req.shard_files.clone().unwrap_or_default();
    let quant = if is_mlx {
        infer_mlx_pack_quant(&req.repo, &shard_files)
    } else {
        infer_quant(&filename)
    };
    let mut tags = vec!["external".to_string()];
    if is_mlx {
        tags.push("mlx".to_string());
    }

    if let Ok(mut cat) = state.llm_catalog.lock() {
        if !cat.entries.iter().any(|e| e.filename == filename && e.repo == req.repo) {
            let entry = skill_llm::catalog::LlmModelEntry {
                repo: req.repo.clone(),
                filename: filename.clone(),
                remote_filename: None,
                quant,
                size_gb: req.size_gb.unwrap_or(0.0),
                description: if is_mlx {
                    "mlx-community pack (config + safetensors)".to_string()
                } else {
                    "External model".to_string()
                },
                family_id: req
                    .repo
                    .split('/')
                    .next_back()
                    .unwrap_or("external")
                    .to_lowercase()
                    .replace(' ', "-"),
                family_name: req
                    .repo
                    .split('/')
                    .next_back()
                    .unwrap_or("External")
                    .replace(['_', '-'], " "),
                family_desc: String::new(),
                tags,
                is_mmproj: req.mmproj.as_ref().map(|m| m == &filename).unwrap_or(false)
                    || filename.to_ascii_lowercase().contains("mmproj"),
                mtp: false,
                recommended: false,
                advanced: false,
                params_b: 0.0,
                max_context_length: 0,
                shard_files,
                local_path: None,
                state: if should_download {
                    skill_llm::catalog::DownloadState::Downloading
                } else {
                    skill_llm::catalog::DownloadState::NotDownloaded
                },
                status_msg: if should_download {
                    Some("Queued in daemon".to_string())
                } else {
                    None
                },
                progress: 0.0,
                initiated_at_unix: Some(now_unix()),
            };
            cat.entries.push(entry);
        }
        cat.auto_select();
    }
    persist_llm_catalog(&state);

    if should_download {
        spawn_model_download(state, filename.clone());
    }

    Json(serde_json::json!({"ok": true, "filename": filename}))
}

fn infer_mlx_pack_quant(repo: &str, shard_files: &[String]) -> String {
    let lower_repo = repo.to_ascii_lowercase();
    for bits in ["8bit", "6bit", "5bit", "4bit", "3bit", "2bit"] {
        if lower_repo.contains(bits) {
            return bits.to_string();
        }
    }
    let _ = shard_files;
    "mlx".into()
}

pub(crate) async fn llm_get_downloads_impl(
    State(state): State<AppState>,
) -> Json<Vec<skill_daemon_common::LlmDownloadItem>> {
    use skill_daemon_common::LlmDownloadItem;
    let cat = state.llm_catalog.lock().map(|g| g.clone()).unwrap_or_default();
    let items = cat
        .entries
        .into_iter()
        .filter(|e| {
            use skill_llm::catalog::DownloadState;
            matches!(
                e.state,
                DownloadState::Downloading
                    | DownloadState::Paused
                    | DownloadState::Failed
                    | DownloadState::Cancelled
                    | DownloadState::Downloaded
            )
        })
        .map(|e| {
            let live = state
                .llm_downloads
                .get_cloned(&e.filename)
                .and_then(|p| p.lock().ok().map(|g| g.clone()));
            // What uses it, for the Downloads page.
            let used_for: Vec<String> = [
                (e.filename == cat.active_model, "chat"),
                (e.filename == super::suggest::QUESTION_MODEL, "suggest"),
                (e.filename == super::suggest::CODE_MODEL, "code"),
            ]
            .into_iter()
            .filter(|(yes, _)| *yes)
            .map(|(_, what)| what.to_string())
            .collect();
            LlmDownloadItem {
                shard_count: e.shard_count(),
                state: wire_download_state(live.as_ref().map_or(&e.state, |p| &p.state)),
                status_msg: live.as_ref().and_then(|p| p.status_msg.clone()).or(e.status_msg),
                progress: live.as_ref().map_or(e.progress, |p| p.progress),
                current_shard: live.as_ref().map_or(0, |p| usize::from(p.current_shard)),
                repo: e.repo,
                filename: e.filename,
                quant: e.quant,
                size_gb: e.size_gb,
                description: e.description,
                is_mmproj: e.is_mmproj,
                initiated_at_unix: e.initiated_at_unix,
                used_for,
                local_path: e.local_path,
            }
        })
        .collect();
    Json(items)
}

/// The catalog's download state as the API names it. Exhaustive on purpose:
/// a new state must be added to `skill_daemon_common::LlmDownloadState` too.
fn wire_download_state(s: &skill_llm::catalog::DownloadState) -> skill_daemon_common::LlmDownloadState {
    use skill_daemon_common::LlmDownloadState as W;
    use skill_llm::catalog::DownloadState as D;
    match s {
        D::NotDownloaded => W::NotDownloaded,
        D::Downloading => W::Downloading,
        D::Paused => W::Paused,
        D::Downloaded => W::Downloaded,
        D::Failed => W::Failed,
        D::Cancelled => W::Cancelled,
    }
}

/// Where getting a model ready for a chat stands (sent to a streaming client).
#[cfg(feature = "llm")]
#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub(crate) enum LlmPrep {
    /// Fetching the weights.
    Download {
        model: String,
        progress: f32,
        done_mb: u64,
        total_mb: u64,
    },
    /// Loading them.
    Loading { model: String, elapsed_secs: u64 },
}

/// One at a time: two chats arriving together load one model, not two.
#[cfg(feature = "llm")]
static PREP_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A running model for a chat, whatever it takes: the weights downloaded if
/// they are not on disk (resumed if paused), then loaded. `on` hears each
/// step; the error is one a user can act on.
#[cfg(feature = "llm")]
pub(crate) async fn ensure_llm_ready(
    state: &AppState,
    mut on: impl FnMut(LlmPrep),
) -> Result<std::sync::Arc<skill_llm::LlmServerState>, String> {
    use skill_llm::catalog::DownloadState;
    let running = || state.llm_state_cell.lock().ok().and_then(|g| g.clone());
    if let Some(srv) = running() {
        return Ok(srv);
    }
    let _one = PREP_LOCK.lock().await;
    if let Some(srv) = running() {
        return Ok(srv);
    }

    // The model: the one chosen, else one on disk, else the recommended one.
    let (filename, size_gb, local_path) = {
        let cat = state
            .llm_catalog
            .lock()
            .map_err(|_| "the model catalog is unavailable".to_string())?;
        let models: Vec<_> = cat.entries.iter().filter(|e| !e.is_mmproj).collect();
        let pick = models
            .iter()
            .find(|e| e.filename == cat.active_model)
            .or_else(|| models.iter().find(|e| matches!(e.state, DownloadState::Downloaded)))
            .or_else(|| models.iter().find(|e| e.recommended))
            .or_else(|| models.iter().min_by(|a, b| a.size_gb.total_cmp(&b.size_gb)))
            .ok_or_else(|| "there is no language model in the catalog".to_string())?;
        (pick.filename.clone(), pick.size_gb, pick.local_path.clone())
    };
    let model = filename.trim_end_matches(".gguf").to_string();
    let total_mb = (size_gb * 1024.0).round().max(0.0) as u64;

    // Marked downloaded, but the file is gone (deleted by hand): fetch it again.
    if matches!(
        current_download_state(state, &filename),
        Some(DownloadState::Downloaded)
    ) && !local_path.as_deref().is_some_and(std::path::Path::exists)
    {
        set_download_state(
            state,
            &filename,
            DownloadState::NotDownloaded,
            Some("File missing; downloading again".into()),
        );
    }

    // Download (or resume) until on disk.
    if !matches!(
        current_download_state(state, &filename),
        Some(DownloadState::Downloaded)
    ) {
        let req = Json(LlmFilenameRequest {
            filename: filename.clone(),
        });
        if matches!(current_download_state(state, &filename), Some(DownloadState::Paused)) {
            let _ = llm_download_resume_impl(State(state.clone()), req).await;
        } else {
            let _ = llm_download_start_impl(State(state.clone()), req).await;
        }
        loop {
            // Done only once the download task has finished and written the
            // catalog: the live progress says "downloaded" a moment before the
            // catalog has the file, and the start reads the catalog.
            let task_running = state.llm_downloads.contains_key(&filename);
            let catalog_state = state.llm_catalog.lock().ok().and_then(|c| {
                c.entries
                    .iter()
                    .find(|e| e.filename == filename)
                    .map(|e| e.state.clone())
            });
            let settled = if task_running { None } else { catalog_state };
            match settled.or_else(|| {
                current_download_state(state, &filename).filter(|s| !matches!(s, DownloadState::Downloaded))
            }) {
                Some(DownloadState::Downloaded) => break,
                Some(DownloadState::Failed) | Some(DownloadState::Cancelled) => {
                    let why = state
                        .llm_catalog
                        .lock()
                        .ok()
                        .and_then(|c| {
                            c.entries
                                .iter()
                                .find(|e| e.filename == filename)
                                .and_then(|e| e.status_msg.clone())
                        })
                        .unwrap_or_default();
                    return Err(format!(
                        "downloading {model} did not finish{}",
                        if why.is_empty() {
                            String::new()
                        } else {
                            format!(": {why}")
                        }
                    ));
                }
                _ => {}
            }
            let progress = state
                .llm_downloads
                .get_cloned(&filename)
                .and_then(|p| p.lock().ok().map(|g| g.progress))
                .unwrap_or(0.0)
                .clamp(0.0, 1.0);
            on(LlmPrep::Download {
                model: model.clone(),
                progress,
                done_mb: (progress as f64 * total_mb as f64) as u64,
                total_mb,
            });
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
    }

    // Load: the start returns once loaded; report the time as it goes.
    let started = std::time::Instant::now();
    // Said at once: a quick start still has the first generation to warm up.
    on(LlmPrep::Loading {
        model: model.clone(),
        elapsed_secs: 0,
    });
    let st = state.clone();
    let mut start = tokio::spawn(async move { llm_server_start_impl(State(st)).await });
    let result = loop {
        tokio::select! {
            r = &mut start => break r.map_err(|e| e.to_string())?,
            _ = tokio::time::sleep(std::time::Duration::from_millis(500)) => {
                on(LlmPrep::Loading { model: model.clone(), elapsed_secs: started.elapsed().as_secs() });
            }
        }
    };
    if let Some(srv) = running() {
        return Ok(srv);
    }
    let why = result.0.get("error").and_then(|e| e.as_str()).map(str::to_string);
    Err(why.unwrap_or_else(|| format!("{model} did not start")))
}

/// `POST /v1/llm/ensure`: get a model running (download and load it if
/// need be) for a client that wants to show the wait before it asks. With
/// `Accept: text/event-stream`, the steps stream as `data: {"phase": …}`
/// events, ending with `{"phase":"ready","model":…}` or `{"error":…}`;
/// otherwise the answer comes once ready: `{"ok":true,"model":…}`.
#[cfg(feature = "llm")]
pub(crate) async fn llm_ensure_impl(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    role: Option<String>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    // `?role=code`: the code model, which may be another beside the app's.
    let other = super::settings_llm_chat::other_model(&state, role.as_deref(), None);
    let wants_stream = headers
        .get(axum::http::header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/event-stream"));
    if !wants_stream {
        let ready = match &other {
            None => ensure_llm_ready(&state, |_| {}).await,
            Some(m) => super::llm_engines::ensure(&state, m, None, |_| {}).await,
        };
        return match ready {
            Ok(srv) => Json(serde_json::json!({ "ok": true, "model": srv.model_name })).into_response(),
            Err(why) => Json(serde_json::json!({ "ok": false, "error": why })).into_response(),
        };
    }
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<axum::body::Bytes, std::io::Error>>();
    tokio::spawn(async move {
        let progress = tx.clone();
        let on = move |p: LlmPrep| {
            let _ = progress.send(Ok(format!("data: {}\n\n", serde_json::json!(p)).into()));
        };
        let ready = match &other {
            None => ensure_llm_ready(&state, on).await,
            Some(m) => super::llm_engines::ensure(&state, m, None, on).await,
        };
        let end = match ready {
            Ok(srv) => serde_json::json!({ "phase": "ready", "model": srv.model_name }),
            Err(why) => serde_json::json!({ "error": why }),
        };
        let _ = tx.send(Ok(format!("data: {end}\n\n").into()));
    });
    axum::response::Response::builder()
        .header("Content-Type", "text/event-stream")
        .header("Cache-Control", "no-cache")
        .body(axum::body::Body::from_stream(
            tokio_stream::wrappers::UnboundedReceiverStream::new(rx),
        ))
        .unwrap_or_else(|_| Json(serde_json::json!({ "ok": false, "error": "stream setup failed" })).into_response())
}

pub(crate) async fn llm_download_start_impl(
    State(state): State<AppState>,
    Json(req): Json<LlmFilenameRequest>,
) -> Json<serde_json::Value> {
    let is_active = state.llm_downloads.contains_key(&req.filename);
    if is_active {
        return Json(serde_json::json!({"ok": true, "result": "already_downloading"}));
    }

    set_download_state(
        &state,
        &req.filename,
        skill_llm::catalog::DownloadState::Downloading,
        Some("Queued in daemon".into()),
    );
    spawn_model_download(state.clone(), req.filename.clone());
    Json(serde_json::json!({"ok": true}))
}

pub(crate) async fn llm_download_cancel_impl(
    State(state): State<AppState>,
    Json(req): Json<LlmFilenameRequest>,
) -> Json<serde_json::Value> {
    use skill_llm::catalog::DownloadState;
    // Only a download in progress (or paused) can be cancelled; a model on
    // disk marked "Cancelled" would vanish from the active list for no reason.
    if !matches!(
        current_download_state(&state, &req.filename),
        Some(DownloadState::Downloading | DownloadState::Paused)
    ) {
        return Json(serde_json::json!({"ok": false, "error": "not downloading"}));
    }
    set_live_download_cancel_flags(&state, &req.filename, true, false);
    set_download_state(
        &state,
        &req.filename,
        skill_llm::catalog::DownloadState::Cancelled,
        Some("Cancelling".into()),
    );
    Json(serde_json::json!({"ok": true}))
}

pub(crate) async fn llm_download_pause_impl(
    State(state): State<AppState>,
    Json(req): Json<LlmFilenameRequest>,
) -> Json<serde_json::Value> {
    // Only a running download pauses. A pause that lands just after the
    // download finished used to mark the model on disk "Paused", stuck at
    // "Pausing" with nothing left to pause.
    if current_download_state(&state, &req.filename) != Some(skill_llm::catalog::DownloadState::Downloading) {
        return Json(serde_json::json!({"ok": false, "error": "not downloading"}));
    }
    set_live_download_cancel_flags(&state, &req.filename, true, true);
    set_download_state(
        &state,
        &req.filename,
        skill_llm::catalog::DownloadState::Paused,
        Some("Pausing".into()),
    );
    Json(serde_json::json!({"ok": true}))
}

pub(crate) async fn llm_download_resume_impl(
    State(state): State<AppState>,
    Json(req): Json<LlmFilenameRequest>,
) -> Json<serde_json::Value> {
    let is_active = state.llm_downloads.contains_key(&req.filename);
    if !is_active {
        set_download_state(
            &state,
            &req.filename,
            skill_llm::catalog::DownloadState::Downloading,
            Some("Resumed".into()),
        );
        spawn_model_download(state.clone(), req.filename.clone());
    }
    Json(serde_json::json!({"ok": true}))
}

pub(crate) async fn llm_download_delete_impl(
    State(state): State<AppState>,
    Json(req): Json<LlmFilenameRequest>,
) -> Json<serde_json::Value> {
    set_live_download_cancel_flags(&state, &req.filename, true, false);
    // The files too, not only the entry: Delete used to forget the model and
    // leave its GGUF on disk, so nothing was freed and downloading it again
    // finished at once. Only skill's own downloads; a model discovered in
    // another app's cache is only forgotten (`remove_downloaded` skips it).
    let entry = state
        .llm_catalog
        .lock()
        .ok()
        .and_then(|cat| cat.entries.iter().find(|e| e.filename == req.filename).cloned());
    let removed = match entry {
        Some(entry) => tokio::task::spawn_blocking(move || skill_llm::catalog::remove_downloaded(&entry))
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r.map_err(|e| e.to_string())),
        None => Ok(skill_llm::catalog::Removed::default()),
    };
    let removed = match removed {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("delete {}: {e}", req.filename);
            return Json(serde_json::json!({"ok": false, "error": e}));
        }
    };
    if let Ok(mut cat) = state.llm_catalog.lock() {
        if let Some(e) = cat.entries.iter_mut().find(|e| e.filename == req.filename) {
            e.state = skill_llm::catalog::DownloadState::NotDownloaded;
            e.status_msg = None;
            e.progress = 0.0;
            e.local_path = None;
        }
    }
    state.llm_downloads.remove(&req.filename);
    persist_llm_catalog(&state);
    emit_daemon_event(
        &state,
        "LlmDownloadDeleted",
        serde_json::json!({"filename": req.filename}),
    );
    Json(serde_json::json!({"ok": true, "removed_files": removed.files, "removed_bytes": removed.bytes}))
}

pub(crate) async fn llm_set_active_model_impl(
    State(state): State<AppState>,
    Json(req): Json<LlmFilenameRequest>,
) -> Json<serde_json::Value> {
    if let Ok(mut cat) = state.llm_catalog.lock() {
        cat.active_model = req.filename;
        if !cat.active_mmproj_matches_active_model() {
            cat.active_mmproj.clear();
        }
    }
    persist_llm_catalog(&state);
    #[cfg(feature = "llm")]
    {
        let model_path = state
            .llm_catalog
            .lock()
            .map(|c| c.active_model_path())
            .unwrap_or_default();
        if let Ok(mut cfg) = state.llm_config.lock() {
            cfg.model_path = model_path.clone();
        }
        // Save it too: otherwise the previous model's path stays in
        // settings.json and comes back on the next start (issue #92).
        patch_user_settings_sync(&state, move |s| s.llm.model_path = model_path);
    }
    Json(serde_json::json!({"ok": true}))
}

pub(crate) async fn llm_set_active_mmproj_impl(
    State(state): State<AppState>,
    Json(req): Json<LlmFilenameRequest>,
) -> Json<serde_json::Value> {
    if let Ok(mut cat) = state.llm_catalog.lock() {
        cat.active_mmproj = req.filename;
    }
    persist_llm_catalog(&state);
    #[cfg(feature = "llm")]
    {
        if let Ok(mut cfg) = state.llm_config.lock() {
            let cat = state.llm_catalog.lock().map(|g| g.clone()).unwrap_or_default();
            cfg.mmproj = if cfg.autoload_mmproj {
                cat.active_mmproj_path()
            } else {
                None
            };
        }
    }
    Json(serde_json::json!({"ok": true}))
}

pub(crate) async fn llm_set_autoload_mmproj_impl(
    State(state): State<AppState>,
    Json(req): Json<BoolValueRequest>,
) -> Json<serde_json::Value> {
    let value = req.value;
    modify_settings_blocking(&state, move |s| {
        s.llm.autoload_mmproj = value;
    })
    .await;
    #[cfg(feature = "llm")]
    {
        if let Ok(mut cfg) = state.llm_config.lock() {
            cfg.autoload_mmproj = req.value;
            if !req.value {
                cfg.mmproj = None;
            }
        }
    }
    Json(serde_json::json!({"ok": true, "value": req.value}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::settings::{BoolValueRequest, LlmAddModelRequest, LlmFilenameRequest};

    fn mk_state() -> (tempfile::TempDir, AppState) {
        let td = tempfile::tempdir().unwrap();
        let st = AppState::new_for_tests("t".into(), td.path().to_path_buf());
        (td, st)
    }

    #[test]
    fn infer_quant_detects_known_and_unknown_patterns() {
        assert_eq!(infer_quant("model-Q5_K_M.gguf"), "Q5_K_M");
        assert_eq!(infer_quant("vision-mmproj-f16.gguf"), "F16");
        assert_eq!(infer_quant("mystery-model.bin"), "unknown");
    }

    #[tokio::test]
    async fn llm_server_status_and_logs_paths_are_stable() {
        let (_td, st) = mk_state();
        if let Ok(mut s) = st.llm_status.lock() {
            *s = "running".into();
        }
        if let Ok(mut m) = st.llm_model_name.lock() {
            *m = "model.gguf".into();
        }
        let Json(status) = llm_server_status_impl(State(st.clone())).await;
        assert!(status.get("status").is_some());
        assert!(status.get("model_name").is_some());
        assert!(status.get("n_ctx").is_some());

        let Json(logs) = llm_server_logs_impl(State(st)).await;
        let _ = logs.len();
    }

    #[tokio::test]
    async fn llm_add_model_is_idempotent_for_same_filename() {
        let (_td, st) = mk_state();
        let _ = llm_add_model_impl(
            State(st.clone()),
            Json(LlmAddModelRequest {
                repo: "a/b".into(),
                filename: "model-q4.gguf".into(),
                size_gb: Some(1.2),
                mmproj: None,
                download: Some(false),
                format: None,
                shard_files: None,
            }),
        )
        .await;
        let _ = llm_add_model_impl(
            State(st.clone()),
            Json(LlmAddModelRequest {
                repo: "a/b".into(),
                filename: "model-q4.gguf".into(),
                size_gb: Some(1.2),
                mmproj: None,
                download: Some(false),
                format: None,
                shard_files: None,
            }),
        )
        .await;
        let cat = st.llm_catalog.lock().unwrap().clone();
        let n = cat.entries.iter().filter(|e| e.filename == "model-q4.gguf").count();
        assert_eq!(n, 1);
    }

    /// Pause and cancel act only on a download in progress: on a model
    /// already on disk they answer `ok: false` and leave it `Downloaded`.
    #[tokio::test]
    async fn pause_and_cancel_leave_a_finished_download_alone() {
        use skill_llm::catalog::DownloadState;
        let (_td, st) = mk_state();
        let name = "done.gguf".to_string();
        let downloaded = Some(DownloadState::Downloaded);
        if let Ok(mut cat) = st.llm_catalog.lock() {
            let mut e = cat.entries.first().cloned().expect("a bundled catalog entry");
            e.filename = name.clone();
            e.state = DownloadState::Downloaded;
            e.progress = 1.0;
            cat.entries.push(e);
        }
        let req = || Json(LlmFilenameRequest { filename: name.clone() });
        let r = llm_download_pause_impl(State(st.clone()), req()).await;
        assert_eq!(r.0["ok"], false);
        assert_eq!(current_download_state(&st, &name), downloaded);
        let r = llm_download_cancel_impl(State(st.clone()), req()).await;
        assert_eq!(r.0["ok"], false);
        assert_eq!(current_download_state(&st, &name), downloaded);

        // In progress, they act.
        set_download_state(&st, &name, DownloadState::Downloading, None);
        let r = llm_download_pause_impl(State(st.clone()), req()).await;
        assert_eq!(r.0["ok"], true);
        assert_eq!(current_download_state(&st, &name), Some(DownloadState::Paused));
        let r = llm_download_cancel_impl(State(st.clone()), req()).await;
        assert_eq!(r.0["ok"], true);
        assert_eq!(current_download_state(&st, &name), Some(DownloadState::Cancelled));
    }

    #[tokio::test]
    async fn set_download_state_marks_downloaded_progress() {
        let (_td, st) = mk_state();
        if let Ok(mut cat) = st.llm_catalog.lock() {
            cat.entries.push(skill_llm::catalog::LlmModelEntry {
                repo: "a/b".into(),
                filename: "model.gguf".into(),
                remote_filename: None,
                quant: "Q4".into(),
                size_gb: 1.0,
                description: String::new(),
                family_id: "f".into(),
                family_name: "F".into(),
                family_desc: String::new(),
                tags: vec![],
                is_mmproj: false,
                mtp: false,
                recommended: false,
                advanced: false,
                params_b: 1.0,
                max_context_length: 2048,
                shard_files: vec![],
                local_path: None,
                state: skill_llm::catalog::DownloadState::NotDownloaded,
                status_msg: None,
                progress: 0.0,
                initiated_at_unix: None,
            });
        }

        set_download_state(
            &st,
            "model.gguf",
            skill_llm::catalog::DownloadState::Downloaded,
            Some("done".into()),
        );
        let cat = st.llm_catalog.lock().unwrap().clone();
        let e = cat.entries.iter().find(|e| e.filename == "model.gguf").unwrap();
        assert!(matches!(e.state, skill_llm::catalog::DownloadState::Downloaded));
        assert_eq!(e.progress, 1.0);
        assert_eq!(e.status_msg.as_deref(), Some("done"));
    }

    #[tokio::test]
    async fn llm_set_autoload_mmproj_persists_setting() {
        let (_td, st) = mk_state();
        let Json(v) = llm_set_autoload_mmproj_impl(State(st.clone()), Json(BoolValueRequest { value: true })).await;
        assert_eq!(v["ok"], true);

        let loaded = crate::routes::settings_io::load_user_settings(&st);
        assert!(loaded.llm.autoload_mmproj);
    }

    #[tokio::test]
    async fn llm_set_active_model_updates_active_model() {
        let (_td, st) = mk_state();
        if let Ok(mut cat) = st.llm_catalog.lock() {
            cat.entries.push(skill_llm::catalog::LlmModelEntry {
                repo: "a/b".into(),
                filename: "model-a.gguf".into(),
                remote_filename: None,
                quant: "Q4".into(),
                size_gb: 1.0,
                description: String::new(),
                family_id: "f1".into(),
                family_name: "F1".into(),
                family_desc: String::new(),
                tags: vec![],
                is_mmproj: false,
                mtp: false,
                recommended: false,
                advanced: false,
                params_b: 1.0,
                max_context_length: 2048,
                shard_files: vec![],
                local_path: None,
                state: skill_llm::catalog::DownloadState::NotDownloaded,
                status_msg: None,
                progress: 0.0,
                initiated_at_unix: None,
            });
            cat.entries.push(skill_llm::catalog::LlmModelEntry {
                repo: "a/b".into(),
                filename: "model-b-mmproj.gguf".into(),
                remote_filename: None,
                quant: "F16".into(),
                size_gb: 0.2,
                description: String::new(),
                family_id: "f2".into(),
                family_name: "F2".into(),
                family_desc: String::new(),
                tags: vec![],
                is_mmproj: true,
                mtp: false,
                recommended: false,
                advanced: false,
                params_b: 0.0,
                max_context_length: 0,
                shard_files: vec![],
                local_path: None,
                state: skill_llm::catalog::DownloadState::NotDownloaded,
                status_msg: None,
                progress: 0.0,
                initiated_at_unix: None,
            });
            cat.active_mmproj = "model-b-mmproj.gguf".into();
        }

        let _ = llm_set_active_model_impl(
            State(st.clone()),
            Json(LlmFilenameRequest {
                filename: "model-a.gguf".into(),
            }),
        )
        .await;

        let cat = st.llm_catalog.lock().unwrap().clone();
        assert_eq!(cat.active_model, "model-a.gguf");
    }
}
