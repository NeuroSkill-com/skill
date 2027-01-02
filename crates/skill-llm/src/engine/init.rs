// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! Public init function — spawns the actor and returns the shared state.

use std::sync::{atomic::AtomicBool, Arc, Mutex};

use serde_json::json;
use tokio::sync::mpsc;

// Pick the actor entry point: rlx_actor when compiled in, otherwise a
// stub that immediately emits an error so `init()` stays callable without
// feature gates at every call site.
#[cfg(feature = "llm-rlx")]
use super::rlx_actor::run_actor;

#[cfg(not(feature = "llm-rlx"))]
#[allow(clippy::too_many_arguments)]
fn run_actor(
    _rx: tokio::sync::mpsc::UnboundedReceiver<InferRequest>,
    _config: crate::config::LlmConfig,
    _model_path: std::path::PathBuf,
    _mmproj_path: Option<std::path::PathBuf>,
    app: std::sync::Arc<dyn crate::event::LlmEventEmitter>,
    log_buf: LlmLogBuffer,
    _log_path: Option<std::path::PathBuf>,
    _ready_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    _n_ctx_flag: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    _vision_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    push_log(
        &app,
        &log_buf,
        "error",
        "skill-llm built without a backend feature (enable llm-rlx)",
    );
    app.emit_event(
        "llm:status",
        serde_json::json!({"status":"stopped","error":"no LLM backend compiled in"}),
    );
}
use super::logging::{push_log, LlmLogBuffer};
use super::protocol::InferRequest;
use super::state::LlmServerState;
use crate::catalog::LlmCatalog;
use crate::config::{LlmConfig, LlmInferenceRuntime};
use crate::event::LlmEventEmitter;

const LLM_LOG_DIR: &str = skill_constants::LLM_LOG_DIR;

/// Initialise the LLM server state; `None` where [`try_init`] says why not.
pub fn init(
    config: &LlmConfig,
    catalog: &LlmCatalog,
    app: Arc<dyn LlmEventEmitter>,
    log_buf: LlmLogBuffer,
    skill_dir: &std::path::Path,
) -> Option<Arc<LlmServerState>> {
    try_init(config, catalog, app, log_buf, skill_dir).ok()
}

/// Initialise the LLM server state.
///
/// Spawns the inference actor thread and returns the shared state used by the
/// axum router; or, in words a user can act on, why it did not start:
/// - built without a backend
/// - `config.enabled == false`
/// - no model is selected, or the model file does not exist
pub fn try_init(
    config: &LlmConfig,
    catalog: &LlmCatalog,
    app: Arc<dyn LlmEventEmitter>,
    log_buf: LlmLogBuffer,
    skill_dir: &std::path::Path,
) -> Result<Arc<LlmServerState>, String> {
    if !config.enabled {
        push_log(&app, &log_buf, "info", "LLM server disabled — skipping init");
        return Err("the LLM server is turned off in Settings → LLM".into());
    }

    if config.runtime == LlmInferenceRuntime::OpenAiCompat {
        return try_init_openai_compat(config, app, log_buf, skill_dir);
    }

    if !cfg!(feature = "llm-rlx") {
        push_log(
            &app,
            &log_buf,
            "error",
            "skill-llm built without a backend feature (enable llm-rlx / llm-rlx-metal)",
        );
        app.emit_event(
            "llm:status",
            json!({"status":"stopped","error":"no LLM backend compiled in"}),
        );
        return Err("this build has no LLM backend compiled in".into());
    }

    let model_path = catalog
        .model_path_to_load(config.model_path.as_deref())
        .ok_or_else(|| {
            let msg = if catalog.active_model.is_empty() {
                "no model selected — LLM server disabled".to_string()
            } else {
                format!(
                    "selected model '{}' is not downloaded — LLM server disabled",
                    catalog.active_model
                )
            };
            push_log(&app, &log_buf, "warn", &msg);
            msg
        })?;

    if !model_path.exists() {
        push_log(
            &app,
            &log_buf,
            "error",
            &format!("model file not found: {} — LLM server disabled", model_path.display()),
        );
        return Err(format!("model file not found: {}", model_path.display()));
    }

    // Resolve the mmproj path: explicit selection → auto-detect from catalog →
    // legacy config.mmproj field.
    let active_model_repo = catalog.active_model_entry().map(|e| e.repo.as_str());
    let mmproj_path = catalog
        .resolve_mmproj_path(config.autoload_mmproj)
        .or_else(|| config.mmproj.clone())
        .filter(|p| {
            let Some(model_repo) = active_model_repo else {
                return true;
            };

            let file_name = p.file_name().and_then(|s| s.to_str()).unwrap_or_default();
            let mmproj_repo = catalog
                .entries
                .iter()
                .find(|e| e.is_mmproj() && (e.local_path.as_ref().is_some_and(|lp| lp == p) || e.filename == file_name))
                .map(|e| e.repo.as_str());

            if let Some(mm_repo) = mmproj_repo {
                if mm_repo != model_repo {
                    push_log(
                        &app,
                        &log_buf,
                        "warn",
                        &format!(
                            "mmproj/model repo mismatch — skipping vision projector: {} \
                             (mmproj repo: {}, model repo: {})",
                            p.display(),
                            mm_repo,
                            model_repo,
                        ),
                    );
                    return false;
                }
            }
            true
        })
        .filter(|p| {
            if p.exists() {
                return true;
            }
            push_log(
                &app,
                &log_buf,
                "warn",
                &format!("mmproj file not found (deleted?): {} — skipping vision", p.display()),
            );
            false
        });

    let model_name = model_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("llama.cpp-model")
        .to_owned();

    // ── Resolve effective context size ─────────────────────────────────────────
    // When the user hasn't explicitly set a context size (`ctx_size == None`),
    // use llmfit-based recommendation derived from the model's parameter count
    // and the system's available GPU/unified memory.  When the user *has* set
    // a value, cap it at the model's trained maximum context length.
    let mut config = config.clone();
    // The catalog entry describes the ACTIVE model; `model_path` above may be a
    // different file entirely (`llm.model_path` set directly, a discovered
    // external model, a model passed to the daemon directly). Sizing the context from a
    // mismatched entry is not a cosmetic error: loading Bonsai-8B-Q1_0 (8.19B)
    // while the catalog still described Qwen3.5-0.8B-Q4_K_M budgeted a 16384
    // context for a 0.8B model, so the 8B's KV cache ran ~10x over budget —
    // 16.5 GB resident and 24.6 GB of swap on a machine with 25.6 GB of it,
    // measured. Only trust the entry when it is actually the file we are about
    // to load.
    let entry_matches_model = catalog
        .active_model_entry()
        .map(|e| {
            model_path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|name| name == e.filename)
                .unwrap_or(false)
        })
        .unwrap_or(false);
    if !entry_matches_model && catalog.active_model_entry().is_some() {
        push_log(
            &app,
            &log_buf,
            "warn",
            &format!(
                "loaded model {} is not the catalog's active entry ({}) — ignoring that entry's params/context metadata and using the conservative default context; budgeting memory for the wrong model is how an 8B model ends up with a 0.8B model's context",
                model_path.file_name().and_then(|n| n.to_str()).unwrap_or("?"),
                catalog.active_model_entry().map(|e| e.filename.as_str()).unwrap_or("?"),
            ),
        );
    }
    if let Some(entry) = catalog.active_model_entry().filter(|_| entry_matches_model) {
        // Carry model metadata into the config so the actor can estimate
        // memory for dynamic context resizing at runtime.
        config.params_b = entry.params_b;
        config.quant = entry.quant.clone();
        config.max_context_length = entry.max_context_length;
        config.mtp_capable = entry.mtp;

        if config.ctx_size.is_none() {
            let recommended = crate::catalog::recommend_ctx_size(entry);
            config.ctx_size = Some(recommended);
            push_log(
                &app,
                &log_buf,
                "info",
                &format!(
                    "auto context size: {} tokens \
                          (params={:.1}B, max_ctx={}, quant={})",
                    recommended, entry.params_b, entry.max_context_length, entry.quant
                ),
            );
        } else if entry.max_context_length > 0 {
            // Cap user-set context at the model's trained maximum.
            let user_ctx = config.ctx_size.unwrap_or(entry.max_context_length);
            if user_ctx > entry.max_context_length {
                push_log(
                    &app,
                    &log_buf,
                    "warn",
                    &format!(
                        "user ctx_size {} exceeds model max {} — capping",
                        user_ctx, entry.max_context_length
                    ),
                );
                config.ctx_size = Some(entry.max_context_length);
            }
        }
    }

    super::logging::push_log_always(
        &app,
        &log_buf,
        None,
        &format!("starting LLM server — model: {model_name}"),
    );

    // ── Per-session log file ──────────────────────────────────────────────────
    let ts_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let log_dir = skill_dir.join(LLM_LOG_DIR);
    let _ = std::fs::create_dir_all(&log_dir);
    let log_path = log_dir.join(format!("llm_{ts_secs}.txt"));
    push_log(&app, &log_buf, "info", &format!("session log → {}", log_path.display()));

    let (req_tx, req_rx) = mpsc::unbounded_channel::<InferRequest>();
    let ready_flag = Arc::new(AtomicBool::new(false));
    let n_ctx_flag = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let vision_flag = Arc::new(AtomicBool::new(false));
    let allowed_tools = Arc::new(Mutex::new(config.tools.clone()));
    let (abort_tx, _) = tokio::sync::watch::channel(0u64);

    let config2 = config.clone();
    let path2 = model_path.clone();
    let mmproj2 = mmproj_path.clone();
    let app2 = app.clone();
    let buf2 = log_buf.clone();
    let ready2 = ready_flag.clone();
    let n_ctx2 = n_ctx_flag.clone();
    let vision2 = vision_flag.clone();

    let join_handle = std::thread::Builder::new()
        .name("llm-actor".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            run_actor(
                req_rx,
                config2,
                path2,
                mmproj2,
                app2,
                buf2,
                Some(log_path),
                ready2,
                n_ctx2,
                vision2,
            );
        })
        .expect("failed to spawn llm-actor thread");

    app.emit_event(
        "llm:status",
        json!({
            "status":    "loading",
            "model":     model_name,
            "has_mmproj": mmproj_path.is_some(),
        }),
    );

    // Base scripts directory — subdirectories created lazily per tool invocation.
    let scripts_dir = skill_dir.join("chats").join("scripts");
    let _ = std::fs::create_dir_all(&scripts_dir);

    // Initialise the persistent web cache for search/fetch tool results.
    {
        let cache_dir = skill_dir.join("web_cache");
        let cache_cfg = config.tools.web_cache.clone();
        skill_tools::web_cache::init_global(cache_dir, cache_cfg);
        // Evict expired entries on startup (non-blocking best-effort).
        if let Some(cache) = skill_tools::web_cache::global() {
            cache.evict_expired();
        }
    }

    // Discover Agent Skills from all configured locations.
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(std::path::Path::to_path_buf));
    let bundled_skills_dir = exe_dir
        .as_ref()
        .map(|d| d.join(skill_constants::SKILLS_SUBDIR))
        .filter(|d| d.is_dir())
        .or_else(|| {
            let cwd = std::env::current_dir().ok()?;
            let p = cwd.join(skill_constants::SKILLS_SUBDIR);
            if p.is_dir() {
                Some(p)
            } else {
                None
            }
        });
    let skills_result = skill_skills::load_skills(&skill_skills::LoadSkillsOptions {
        cwd: std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
        skill_dir: skill_dir.to_path_buf(),
        bundled_dir: bundled_skills_dir,
        skill_paths: Vec::new(),
        include_defaults: true,
    });
    let n_skills = skills_result.skills.len();
    for diag in &skills_result.diagnostics {
        push_log(
            &app,
            &log_buf,
            &diag.level,
            &format!("[skills] {}: {}", diag.path, diag.message),
        );
    }
    if n_skills > 0 {
        let names: Vec<&str> = skills_result.skills.iter().map(|s| s.name.as_str()).collect();
        push_log(
            &app,
            &log_buf,
            "info",
            &format!("discovered {n_skills} skill(s): {}", names.join(", ")),
        );
        // Skills are advertised to the model as "load this file with read_file",
        // so without that tool they cannot be used — and `read_file` is OFF by
        // default. The block used to be injected anyway: ~3900 prompt tokens on
        // every request in the default configuration, instructing the model to
        // call a tool it had not been given. It is now suppressed, which is
        // correct but invisible, so say it once here instead of leaving someone
        // wondering why their skills are never picked up.
        if !config.tools.read_file {
            push_log(
                &app,
                &log_buf,
                "warn",
                &format!(
                    "{n_skills} skill(s) found but NOT offered to the model: they are loaded via the read_file tool, which is disabled. Enable the read-file tool in LLM tool settings to use them."
                ),
            );
        }
    }

    Ok(Arc::new(LlmServerState {
        req_tx,
        model_name,
        api_key: config.api_key.clone(),
        // Set by the daemon after init via `set_skill_ranker` — it owns the
        // embedder, which this crate cannot reach without a dependency cycle.
        skill_ranker: std::sync::OnceLock::new(),
        allowed_tools,
        cancelled_tool_calls: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        scripts_dir,
        skills: Arc::new(skills_result.skills),
        ready: ready_flag,
        n_ctx: n_ctx_flag,
        vision_ready: vision_flag,
        abort_tx,
        join_handle: Mutex::new(Some(join_handle)),
    }))
}

/// Initialise the LLM server backed by an external OpenAI-compatible server.
fn try_init_openai_compat(
    config: &LlmConfig,
    app: Arc<dyn LlmEventEmitter>,
    log_buf: LlmLogBuffer,
    skill_dir: &std::path::Path,
) -> Result<Arc<LlmServerState>, String> {
    let raw_url = config.external_base_url.as_deref().unwrap_or("");
    let base_url = super::openai_actor::normalize_base_url(raw_url, config.external_allow_remote)?;
    let models = super::openai_actor::probe_models(&base_url, config.external_api_key.as_deref())?;
    let model_info = super::openai_actor::select_remote_model(
        &models,
        config.external_model.as_deref(),
        config.ctx_size.map(|v| v as usize),
        config.external_vision,
    )?;

    let model_name = model_info.id.clone();
    super::logging::push_log_always(
        &app,
        &log_buf,
        None,
        &format!("starting external OpenAI-compat LLM — model: {model_name} ({base_url})"),
    );

    let ts_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let log_dir = skill_dir.join(LLM_LOG_DIR);
    let _ = std::fs::create_dir_all(&log_dir);
    let log_path = log_dir.join(format!("llm_{ts_secs}.txt"));

    let (req_tx, req_rx) = mpsc::unbounded_channel::<InferRequest>();
    let ready_flag = Arc::new(AtomicBool::new(true));
    let n_ctx_flag = Arc::new(std::sync::atomic::AtomicUsize::new(
        model_info.context_length.unwrap_or(0),
    ));
    let vision_flag = Arc::new(AtomicBool::new(model_info.vision));
    let allowed_tools = Arc::new(Mutex::new(config.tools.clone()));
    let (abort_tx, _) = tokio::sync::watch::channel(0u64);

    let config2 = config.clone();
    let app2 = app.clone();
    let buf2 = log_buf.clone();
    let ready2 = ready_flag.clone();
    let n_ctx2 = n_ctx_flag.clone();
    let vision2 = vision_flag.clone();
    let info2 = model_info.clone();

    let join_handle = std::thread::Builder::new()
        .name("llm-openai-actor".into())
        .spawn(move || {
            super::openai_actor::run_actor(
                req_rx,
                base_url,
                info2,
                config2,
                app2,
                buf2,
                Some(log_path),
                ready2,
                n_ctx2,
                vision2,
            );
        })
        .expect("failed to spawn llm-openai-actor thread");

    let scripts_dir = skill_dir.join("chats").join("scripts");
    let _ = std::fs::create_dir_all(&scripts_dir);
    {
        let cache_dir = skill_dir.join("web_cache");
        let cache_cfg = config.tools.web_cache.clone();
        skill_tools::web_cache::init_global(cache_dir, cache_cfg);
        if let Some(cache) = skill_tools::web_cache::global() {
            cache.evict_expired();
        }
    }

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(std::path::Path::to_path_buf));
    let bundled_skills_dir = exe_dir
        .as_ref()
        .map(|d| d.join(skill_constants::SKILLS_SUBDIR))
        .filter(|d| d.is_dir())
        .or_else(|| {
            let cwd = std::env::current_dir().ok()?;
            let p = cwd.join(skill_constants::SKILLS_SUBDIR);
            p.is_dir().then_some(p)
        });
    let skills_result = skill_skills::load_skills(&skill_skills::LoadSkillsOptions {
        cwd: std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
        skill_dir: skill_dir.to_path_buf(),
        bundled_dir: bundled_skills_dir,
        skill_paths: Vec::new(),
        include_defaults: true,
    });

    Ok(Arc::new(LlmServerState {
        req_tx,
        model_name,
        api_key: config.api_key.clone(),
        skill_ranker: std::sync::OnceLock::new(),
        allowed_tools,
        cancelled_tool_calls: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        scripts_dir,
        skills: Arc::new(skills_result.skills),
        ready: ready_flag,
        n_ctx: n_ctx_flag,
        vision_ready: vision_flag,
        abort_tx,
        join_handle: Mutex::new(Some(join_handle)),
    }))
}
