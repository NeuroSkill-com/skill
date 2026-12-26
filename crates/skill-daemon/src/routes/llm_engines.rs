// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! LLM engines besides the app's own (`llm_state_cell`, the model Ask talks
//! to): one per model file, loaded beside it when a use asks for another
//! model — code in an editor (`LlmConfig::code_model`), Ask's suggestions,
//! code completion — downloaded first if need be.
//!
//! Quiet: their status is not the app's LLM status (the app shows its own
//! model); [`status`] says how each stands.

use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::{extract::State, Json};

use super::settings_llm_runtime::LlmPrep;
use crate::state::AppState;

enum Engine {
    /// Downloading or loading.
    Busy,
    Ready(Arc<skill_llm::LlmServerState>),
    /// It did not work (why): tried again after a while.
    Failed(std::time::Instant, String),
}

static ENGINES: Mutex<Vec<(String, Engine)>> = Mutex::new(Vec::new());

/// How long a failed model is left before it is tried again.
const RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(600);

/// `model`'s engine if it is loaded.
pub(crate) fn ready(model: &str) -> Option<Arc<skill_llm::LlmServerState>> {
    let all = ENGINES.lock().ok()?;
    match all.iter().find(|(m, _)| m == model).map(|(_, e)| e) {
        Some(Engine::Ready(srv)) => Some(srv.clone()),
        _ => None,
    }
}

/// Unload `model`'s engine (its memory freed once nothing uses it); whether
/// it was loaded.
pub(crate) fn stop(model: &str) -> bool {
    let Ok(mut all) = ENGINES.lock() else { return false };
    let before = all.len();
    all.retain(|(m, _)| m != model);
    all.len() != before
}

/// How `model`'s engine stands: `running`, `loading`, `stopped`, or the
/// error it failed with.
pub(crate) fn status(model: &str) -> (&'static str, Option<String>) {
    let Ok(all) = ENGINES.lock() else {
        return ("stopped", None);
    };
    match all.iter().find(|(m, _)| m == model).map(|(_, e)| e) {
        Some(Engine::Ready(_)) => ("running", None),
        Some(Engine::Busy) => ("loading", None),
        Some(Engine::Failed(_, why)) => ("stopped", Some(why.clone())),
        None => ("stopped", None),
    }
}

/// `model`'s engine if it is ready; else it is fetched and loaded in the
/// background (once) and `None` for now — for what must not wait (a
/// suggestion as one types).
pub(crate) fn background(state: &AppState, model: &str, ctx: Option<u32>) -> Option<Arc<skill_llm::LlmServerState>> {
    if let Some(srv) = ready(model) {
        return Some(srv);
    }
    // (under way, or failed lately: nothing to start)
    if claim(model) != Some(true) {
        return None;
    }
    let (state, model) = (state.clone(), model.to_string());
    tokio::spawn(async move {
        let done = prepare(&state, &model, ctx, |_| {}).await;
        let _ = settle(&model, done);
    });
    None
}

/// `model`'s engine, waiting for it: downloaded (if missing) and loaded,
/// each step to `on` — for a chat, whose client shows the wait.
pub(crate) async fn ensure(
    state: &AppState,
    model: &str,
    ctx: Option<u32>,
    mut on: impl FnMut(LlmPrep),
) -> Result<Arc<skill_llm::LlmServerState>, String> {
    let started = std::time::Instant::now();
    loop {
        match claim(model) {
            // Ready.
            None => {
                if let Some(srv) = ready(model) {
                    return Ok(srv);
                }
                if let (_, Some(why)) = status(model) {
                    return Err(why);
                }
            }
            // Ours to prepare.
            Some(true) => {
                let done = prepare(state, model, ctx, &mut on).await;
                return settle(model, done);
            }
            // Someone else's under way: wait for it.
            Some(false) => {}
        }
        on(LlmPrep::Loading {
            model: stem(model),
            elapsed_secs: started.elapsed().as_secs(),
        });
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

/// `Some(true)`: it is ours to prepare (marked busy); `Some(false)`: under
/// way already; `None`: ready, or failed lately (nothing to do).
fn claim(model: &str) -> Option<bool> {
    let mut all = ENGINES.lock().ok()?;
    match all.iter().find(|(m, _)| m == model).map(|(_, e)| e) {
        Some(Engine::Ready(_)) => return None,
        Some(Engine::Busy) => return Some(false),
        Some(Engine::Failed(at, _)) if at.elapsed() < RETRY_AFTER => return None,
        _ => {}
    }
    all.retain(|(m, _)| m != model);
    all.push((model.to_string(), Engine::Busy));
    Some(true)
}

fn settle(
    model: &str,
    done: Result<Arc<skill_llm::LlmServerState>, String>,
) -> Result<Arc<skill_llm::LlmServerState>, String> {
    let next = match &done {
        Ok(srv) => Engine::Ready(srv.clone()),
        Err(why) => {
            tracing::warn!("model {model} unavailable: {why}");
            Engine::Failed(std::time::Instant::now(), why.clone())
        }
    };
    if let Ok(mut all) = ENGINES.lock() {
        all.retain(|(m, _)| m != model);
        all.push((model.to_string(), next));
    }
    done
}

fn stem(model: &str) -> String {
    model.trim_end_matches(".gguf").to_string()
}

/// Download (if need be) and load `model`, in an engine of its own.
async fn prepare(
    state: &AppState,
    model: &str,
    ctx: Option<u32>,
    mut on: impl FnMut(LlmPrep),
) -> Result<Arc<skill_llm::LlmServerState>, String> {
    use skill_llm::catalog::DownloadState;
    let entry = |s: &AppState| {
        s.llm_catalog
            .lock()
            .ok()
            .and_then(|c| c.entries.iter().find(|e| e.filename == model).cloned())
    };
    let Some(first) = entry(state) else {
        return Err(format!("{model} is not in the model catalog"));
    };
    let downloaded = || {
        entry(state).is_some_and(|e| {
            matches!(e.state, DownloadState::Downloaded) && e.local_path.as_deref().is_some_and(Path::exists)
        })
    };
    if !downloaded() {
        let req = Json(skill_daemon_common::LlmFilenameRequest { filename: model.into() });
        let _ = super::settings_llm_runtime::llm_download_start_impl(State(state.clone()), req).await;
        let total_mb = (f64::from(first.size_gb) * 1024.0).round().max(0.0) as u64;
        let started = std::time::Instant::now();
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let running = state.llm_downloads.contains_key(model);
            if !running && downloaded() {
                break;
            }
            let failed =
                entry(state).is_some_and(|e| matches!(e.state, DownloadState::Failed | DownloadState::Cancelled));
            if (!running && failed) || started.elapsed() > std::time::Duration::from_secs(3600) {
                return Err(format!("downloading {} did not finish", stem(model)));
            }
            let progress = state
                .llm_downloads
                .get_cloned(model)
                .and_then(|p| p.lock().ok().map(|g| g.progress))
                .unwrap_or(0.0)
                .clamp(0.0, 1.0);
            on(LlmPrep::Download {
                model: stem(model),
                progress,
                done_mb: (f64::from(progress) * total_mb as f64) as u64,
                total_mb,
            });
        }
    }
    // Gemma's tokenizer, which its GGUF repo leaves out (~33 MB, once).
    if model.starts_with("gemma") {
        let snapshots = skill_data::util::hf_model_dir(skill_llm::GEMMA_TOKENIZER_REPO).join("snapshots");
        let have = std::fs::read_dir(&snapshots)
            .map(|d| {
                d.filter_map(Result::ok)
                    .any(|e| e.path().join("tokenizer.json").is_file())
            })
            .unwrap_or(false);
        if !have {
            tokio::task::spawn_blocking(|| {
                let progress = Arc::new(Mutex::new(skill_llm::catalog::DownloadProgress::default()));
                skill_llm::catalog::download_file(
                    skill_llm::GEMMA_TOKENIZER_REPO,
                    "tokenizer.json",
                    &progress,
                    33_000_000,
                )
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("Gemma's tokenizer: {e:#}"))?;
        }
    }
    on(LlmPrep::Loading {
        model: stem(model),
        elapsed_secs: 0,
    });
    let mut cfg = state.llm_config.lock().map(|g| g.clone()).unwrap_or_default();
    cfg.enabled = true;
    cfg.model_path = None;
    if ctx.is_some() {
        cfg.ctx_size = ctx;
    }
    let mut cat = state.llm_catalog.lock().map(|g| g.clone()).unwrap_or_default();
    cat.active_model = model.into();
    cat.active_mmproj.clear();
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let log_buf = state.llm_log_buffer.clone();
    let quiet: Arc<dyn skill_llm::LlmEventEmitter> = Arc::new(Quiet);
    let started = std::time::Instant::now();
    let mut load = tokio::task::spawn_blocking(move || skill_llm::try_init(&cfg, &cat, quiet, log_buf, &skill_dir));
    loop {
        tokio::select! {
            r = &mut load => return r.map_err(|e| e.to_string())?,
            _ = tokio::time::sleep(std::time::Duration::from_millis(500)) => {
                on(LlmPrep::Loading { model: stem(model), elapsed_secs: started.elapsed().as_secs() });
            }
        }
    }
}

struct Quiet;

impl skill_llm::LlmEventEmitter for Quiet {
    fn emit_event(&self, _event: &str, _payload: serde_json::Value) {}
}
