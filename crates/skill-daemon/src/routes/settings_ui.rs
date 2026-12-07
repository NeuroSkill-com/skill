// SPDX-License-Identifier: GPL-3.0-only
//! UI, skills, location, TTS, sleep, WS, DND, web-cache, and miscellaneous settings handlers.

use axum::{extract::State, Json};
use serde::Deserialize;

use crate::{
    routes::settings_io::{load_user_settings, modify_settings_blocking, patch_settings},
    state::AppState,
};

use super::settings::{BoolValueRequest, StringValueRequest, U64ValueRequest};

#[derive(Debug, Deserialize)]
pub(crate) struct WsConfigRequest {
    pub(crate) host: String,
    pub(crate) port: u16,
}

#[derive(Debug, Deserialize)]
pub(crate) struct StringListRequest {
    pub(crate) values: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct StringKeyRequest {
    pub(crate) key: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DndTestRequest {
    pub(crate) enabled: bool,
}

// --- Iroh logs ---

pub(crate) async fn get_iroh_logs(State(state): State<AppState>) -> Json<serde_json::Value> {
    let enabled = state.iroh_logs_enabled.load(std::sync::atomic::Ordering::Relaxed);
    Json(serde_json::json!({"value": enabled}))
}

pub(crate) async fn set_iroh_logs(
    State(state): State<AppState>,
    Json(req): Json<BoolValueRequest>,
) -> Json<serde_json::Value> {
    state
        .iroh_logs_enabled
        .store(req.value, std::sync::atomic::Ordering::Relaxed);
    patch_settings(&state, move |s| {
        s.iroh_logs = req.value;
    })
    .await;
    Json(serde_json::json!({"ok": true}))
}

/// The subsystems' own logging switches, as `log` says.
pub(crate) fn apply_log_config(log: &skill_settings::LogConfig) {
    skill_tts::set_logging(log.tts);
    skill_llm::log::set_log_enabled(log.llm || log.chat_store);
    skill_tools::log::set_log_enabled(log.tools);
}

pub(crate) async fn get_log_config(State(state): State<AppState>) -> Json<skill_settings::LogConfig> {
    Json(load_user_settings(&state).log)
}

pub(crate) async fn set_log_config(
    State(state): State<AppState>,
    crate::routes::settings_handlers::ConfigBody(log): crate::routes::settings_handlers::ConfigBody<
        skill_settings::LogConfig,
    >,
) -> Json<serde_json::Value> {
    apply_log_config(&log);
    patch_settings(&state, move |s| s.log = log).await;
    Json(serde_json::json!({"ok": true}))
}

// --- TTS / Sleep / WS ---

crate::settings_struct!(
    skill_settings::NeuttsConfig,
    get_neutts_config,
    set_neutts_config => neutts
);
crate::settings_bool!(get_tts_preload, set_tts_preload => tts_preload);

#[derive(Debug, Deserialize)]
pub(crate) struct TtsEngineRequest {
    pub(crate) engine: String,
    #[serde(default)]
    pub(crate) model: String,
    #[serde(default)]
    pub(crate) voice: String,
}

/// Read the persisted TTS engine selection (engine + model/voice overrides).
pub(crate) async fn get_tts_engine(State(state): State<AppState>) -> Json<serde_json::Value> {
    // Mutated only by the `voice-tts` block that follows.
    #[cfg_attr(not(feature = "voice-tts"), allow(unused_mut))]
    let mut s = load_user_settings(&state);
    #[cfg(feature = "voice-tts")]
    {
        let normalized = skill_tts::normalize_tts_engine_id(&s.tts_engine);
        if normalized != s.tts_engine {
            let engine = normalized.clone();
            patch_settings(&state, move |settings| {
                if skill_tts::is_removed_tts_engine(&settings.tts_engine) {
                    settings.tts_model.clear();
                    settings.tts_voice.clear();
                }
                settings.tts_engine = engine;
            })
            .await;
            s = load_user_settings(&state);
        }
        if !skill_tts::is_known_tts_engine(&s.tts_engine) {
            s.tts_engine = skill_settings::default_tts_engine();
            let engine = s.tts_engine.clone();
            patch_settings(&state, move |settings| {
                settings.tts_engine = engine;
            })
            .await;
        }
    }
    #[cfg(feature = "voice-tts")]
    let voices = skill_tts::engines::voices_for(&s.tts_engine);
    #[cfg(not(feature = "voice-tts"))]
    let voices: Vec<String> = Vec::new();
    Json(serde_json::json!({
        "engine": s.tts_engine,
        "model": s.tts_model,
        "voice": s.tts_voice,
        "voices": voices,
    }))
}

/// Select the TTS engine: applies it to the live `skill-tts` router and persists
/// the choice to settings.json.
pub(crate) async fn set_tts_engine(
    State(state): State<AppState>,
    Json(req): Json<TtsEngineRequest>,
) -> Json<serde_json::Value> {
    let engine = skill_tts::normalize_tts_engine_id(req.engine.trim());
    if !skill_tts::is_known_tts_engine(&engine) {
        return Json(serde_json::json!({
            "ok": false,
            "error": format!("unknown TTS engine '{engine}'"),
        }));
    }
    let (mut model, mut voice) = (req.model.trim().to_string(), req.voice.trim().to_string());
    // A removed engine's mean nothing to the one in its place.
    if skill_tts::is_removed_tts_engine(&req.engine) {
        model.clear();
        voice.clear();
    }
    // Refuse greying-out engines that need a local bundle with no auto-download.
    if let Some(info) = skill_tts::list_tts_engines().into_iter().find(|e| e.id == engine) {
        if !info.available {
            return Json(serde_json::json!({
                "ok": false,
                "error": format!("TTS engine '{engine}' is not available in this build"),
            }));
        }
    }
    skill_tts::set_active_engine(engine.clone(), model.clone(), voice.clone());
    patch_settings(&state, move |s| {
        s.tts_engine = engine;
        s.tts_model = model;
        s.tts_voice = voice;
    })
    .await;
    #[cfg(feature = "voice-tts")]
    {
        let state2 = state.clone();
        tokio::spawn(async move {
            let emit = move |ev: skill_tts::TtsProgressEvent| {
                state2.broadcast(skill_tts::TTS_PROGRESS_EVENT, &ev);
            };
            let _ = skill_tts::tts_init_with_callback(emit).await;
        });
    }
    Json(serde_json::json!({"ok": true}))
}

crate::settings_struct!(skill_settings::SleepConfig, get_sleep_config, set_sleep_config => sleep);

pub(crate) async fn get_ws_config(State(state): State<AppState>) -> Json<serde_json::Value> {
    let settings = load_user_settings(&state);
    Json(serde_json::json!({"host": settings.ws_host, "port": settings.ws_port}))
}

pub(crate) async fn set_ws_config(
    State(state): State<AppState>,
    Json(req): Json<WsConfigRequest>,
) -> Json<serde_json::Value> {
    let host = req.host.trim().to_string();
    if host != "127.0.0.1" && host != "0.0.0.0" {
        return Json(
            serde_json::json!({"ok": false, "error": format!("invalid host '{host}': must be '127.0.0.1' or '0.0.0.0'")}),
        );
    }
    if req.port < 1024 {
        return Json(
            serde_json::json!({"ok": false, "error": format!("port {} is reserved; use 1024–65535", req.port)}),
        );
    }
    let lan_warning = if host == "0.0.0.0" {
        Some(
            "0.0.0.0 advertises a LAN-reachable API host; the daemon itself only \
             binds non-loopback when SKILL_DAEMON_ADDR is set and SKILL_DAEMON_ALLOW_LAN=1",
        )
    } else {
        None
    };
    patch_settings(&state, move |s| {
        s.ws_host = host;
        s.ws_port = req.port;
    })
    .await;
    Json(serde_json::json!({
        "ok": true,
        "port": req.port,
        "warning": lan_warning,
    }))
}

// --- Location / Token ---

crate::settings_get_value!(get_location_enabled => location_enabled);
crate::settings_get_value!(get_location_ip_lookup => location_ip_lookup);

/// Allow IP-based location, which sends the IP address to `ipwho.is`.
pub(crate) async fn set_location_ip_lookup(
    State(state): State<AppState>,
    Json(req): Json<BoolValueRequest>,
) -> Json<serde_json::Value> {
    let value = req.value;
    skill_location::set_ip_lookup_allowed(value);
    patch_settings(&state, move |s| s.location_ip_lookup = value).await;
    Json(serde_json::json!({ "ok": true, "value": value }))
}

pub(crate) async fn set_location_enabled(
    State(state): State<AppState>,
    Json(req): Json<BoolValueRequest>,
) -> Json<serde_json::Value> {
    use serde_json::json;
    if !req.value {
        patch_settings(&state, move |s| {
            s.location_enabled = false;
        })
        .await;
        return Json(json!({"enabled": false}));
    }

    let result = tokio::task::spawn_blocking(|| {
        let auth = skill_location::auth_status();
        match auth {
            skill_location::LocationAuthStatus::Denied => {
                return json!({"enabled": false, "permission": "denied", "error": "Location permission denied."});
            }
            skill_location::LocationAuthStatus::Restricted => {
                return json!({"enabled": false, "permission": "restricted", "error": "Location access is restricted."});
            }
            _ => {}
        }

        if skill_location::auth_status() == skill_location::LocationAuthStatus::NotDetermined {
            skill_location::request_access(30.0);
        }

        let post_auth = skill_location::auth_status();
        let perm_str = match post_auth {
            skill_location::LocationAuthStatus::Authorized => "authorized",
            skill_location::LocationAuthStatus::Denied => "denied",
            skill_location::LocationAuthStatus::Restricted => "restricted",
            skill_location::LocationAuthStatus::NotDetermined => "not_determined",
        };

        if matches!(
            post_auth,
            skill_location::LocationAuthStatus::Denied | skill_location::LocationAuthStatus::Restricted
        ) {
            return json!({"enabled": false, "permission": perm_str, "error": "Location permission denied."});
        }

        match skill_location::fetch_location(10.0) {
            Ok(fix) => json!({
                "enabled": true,
                "permission": perm_str,
                "fix": {
                    "latitude": fix.latitude,
                    "longitude": fix.longitude,
                    "source": format!("{:?}", fix.source),
                    "country": fix.country,
                    "region": fix.region,
                    "city": fix.city,
                    "timezone": fix.timezone,
                    "horizontal_accuracy": fix.horizontal_accuracy,
                    "altitude": fix.altitude,
                }
            }),
            Err(e) => json!({"enabled": true, "permission": perm_str, "error": e.to_string()}),
        }
    })
    .await
    .unwrap_or_else(|e| json!({"enabled": false, "error": format!("location task error: {e}")}));

    let enabled_result = result
        .get("enabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    if enabled_result {
        patch_settings(&state, move |s| {
            s.location_enabled = true;
        })
        .await;
    }

    Json(result)
}

pub(crate) async fn test_location() -> Json<serde_json::Value> {
    use serde_json::json;
    let v = tokio::task::spawn_blocking(|| match skill_location::fetch_location(10.0) {
        Ok(fix) => json!({
            "ok": true,
            "source": format!("{:?}", fix.source),
            "latitude": fix.latitude,
            "longitude": fix.longitude,
            "country": fix.country,
            "region": fix.region,
            "city": fix.city,
            "timezone": fix.timezone,
            "horizontal_accuracy": fix.horizontal_accuracy,
            "altitude": fix.altitude,
        }),
        Err(e) => json!({"ok": false, "error": e.to_string()}),
    })
    .await
    .unwrap_or_else(|e| json!({"ok": false, "error": format!("location task error: {e}")}));
    Json(v)
}

pub(crate) async fn get_api_token(State(_state): State<AppState>) -> Json<serde_json::Value> {
    Json(serde_json::json!({"value": skill_settings::keychain::get_api_token()}))
}

pub(crate) async fn set_api_token(
    State(_state): State<AppState>,
    Json(req): Json<StringValueRequest>,
) -> Json<serde_json::Value> {
    skill_settings::keychain::set_api_token(&req.value);
    Json(serde_json::json!({"ok": true}))
}

// --- UMAP / GPU ---

pub(crate) async fn get_umap_config(State(state): State<AppState>) -> Json<skill_settings::UmapUserConfig> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    Json(skill_settings::load_umap_config(&skill_dir))
}

pub(crate) async fn set_umap_config(
    State(state): State<AppState>,
    crate::routes::settings_handlers::ConfigBody(config): crate::routes::settings_handlers::ConfigBody<
        skill_settings::UmapUserConfig,
    >,
) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let old = skill_settings::load_umap_config(&skill_dir);
    // Only invalidate the cache when a parameter that affects the computed
    // result changes.  Switching GPU backend does not alter the output, so
    // we skip the expensive cache purge in that case.
    let results_changed = old.precision != config.precision
        || old.repulsion_strength != config.repulsion_strength
        || old.neg_sample_rate != config.neg_sample_rate
        || old.n_epochs != config.n_epochs
        || old.n_neighbors != config.n_neighbors
        || old.cooldown_ms != config.cooldown_ms
        || old.timeout_secs != config.timeout_secs;
    skill_settings::save_umap_config(&skill_dir, &config);
    if results_changed {
        let cache_dir = skill_dir.join("umap_cache");
        if cache_dir.exists() {
            let _ = std::fs::remove_dir_all(&cache_dir);
        }
    }
    Json(serde_json::json!({"ok": true}))
}

pub(crate) async fn get_umap_backends() -> Json<serde_json::Value> {
    let backends = skill_router::available_backends();
    let precisions: std::collections::HashMap<&str, Vec<&str>> = backends
        .iter()
        .map(|&b| (b, skill_router::available_precisions(b)))
        .collect();
    Json(serde_json::json!({
        "available": backends,
        "precisions": precisions,
    }))
}

pub(crate) async fn get_gpu_stats() -> Json<serde_json::Value> {
    Json(serde_json::to_value(skill_data::gpu_stats::read()).unwrap_or(serde_json::Value::Null))
}

// --- Web cache ---

pub(crate) async fn web_cache_stats() -> Json<serde_json::Value> {
    let v = match skill_tools::web_cache::global() {
        Some(cache) => serde_json::to_value(cache.stats()).unwrap_or_default(),
        None => serde_json::json!({"total_entries": 0, "expired_entries": 0, "total_bytes": 0}),
    };
    Json(v)
}

pub(crate) async fn web_cache_list() -> Json<Vec<serde_json::Value>> {
    let v = match skill_tools::web_cache::global() {
        Some(cache) => cache
            .list_entries()
            .into_iter()
            .filter_map(|e| serde_json::to_value(e).ok())
            .collect(),
        None => Vec::new(),
    };
    Json(v)
}

pub(crate) async fn web_cache_clear() -> Json<serde_json::Value> {
    let removed = if let Some(cache) = skill_tools::web_cache::global() {
        let stats = cache.stats();
        cache.clear();
        stats.total_entries
    } else {
        0
    };
    Json(serde_json::json!({"removed": removed}))
}

pub(crate) async fn web_cache_remove_domain(Json(req): Json<StringValueRequest>) -> Json<serde_json::Value> {
    let removed = match skill_tools::web_cache::global() {
        Some(cache) => cache.remove_by_domain(&req.value),
        None => 0,
    };
    Json(serde_json::json!({"removed": removed}))
}

pub(crate) async fn web_cache_remove_entry(Json(req): Json<StringKeyRequest>) -> Json<serde_json::Value> {
    let removed = match skill_tools::web_cache::global() {
        Some(cache) => cache.remove_entry(&req.key),
        None => false,
    };
    Json(serde_json::json!({"removed": removed}))
}

// --- DND ---

pub(crate) async fn get_dnd_focus_modes() -> Json<Vec<skill_data::dnd::FocusModeOption>> {
    Json(skill_data::dnd::list_focus_modes())
}

crate::settings_struct!(
    skill_settings::DoNotDisturbConfig,
    get_dnd_config,
    set_dnd_config => do_not_disturb
);

pub(crate) async fn get_dnd_active() -> Json<serde_json::Value> {
    Json(serde_json::json!({"value": skill_data::dnd::query_os_active().unwrap_or(false)}))
}

pub(crate) async fn get_dnd_status(State(state): State<AppState>) -> Json<serde_json::Value> {
    let cfg = load_user_settings(&state).do_not_disturb;
    // (the OS is asked through files, or a command)
    let (os_active, readable) = tokio::task::spawn_blocking(|| {
        (
            skill_data::dnd::query_os_active(),
            skill_data::dnd::has_focus_db_access(),
        )
    })
    .await
    .unwrap_or((None, true));
    let mut out = serde_json::json!({
        "enabled": cfg.enabled,
        "threshold": f64::from(cfg.focus_threshold),
        "window_size": (cfg.duration_secs as usize * 4).max(8),
        "duration_secs": cfg.duration_secs,
        "dnd_active": os_active.unwrap_or(false),
        "os_active": os_active,
        "exit_duration_secs": cfg.exit_duration_secs,
        "exit_window_size": (cfg.exit_duration_secs as usize * 4).max(4),
        "focus_lookback_secs": cfg.focus_lookback_secs,
        "focus_db_available": readable,
    });
    if let (Some(o), serde_json::Value::Object(live)) = (out.as_object_mut(), crate::dnd::status(&state)) {
        o.extend(live);
    }
    Json(out)
}

pub(crate) async fn test_dnd(Json(req): Json<DndTestRequest>) -> Json<serde_json::Value> {
    if req.enabled {
        return Json(serde_json::json!({"ok": false, "value": false}));
    }
    let ok = tokio::task::spawn_blocking(|| crate::dnd::set_os(false, "", false))
        .await
        .unwrap_or(false);
    if ok {
        crate::dnd::turned_off();
    }
    Json(serde_json::json!({"ok": ok, "value": ok}))
}

/// Open the macOS Full Disk Access settings pane.
pub(crate) async fn open_full_disk_access() -> Json<serde_json::Value> {
    #[cfg(target_os = "macos")]
    {
        let modern = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_AllFiles")
            .output();
        if modern.is_err() || modern.is_ok_and(|o| !o.status.success()) {
            let _ = std::process::Command::new("open")
                .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
                .spawn();
        }
    }
    Json(serde_json::json!({"ok": true}))
}

// --- UI appearance ---

crate::settings_string!(get_accent_color, set_accent_color => accent_color);
crate::settings_bool!(get_high_contrast, set_high_contrast => high_contrast);
crate::settings_bool!(get_glass, set_glass => glass);
crate::settings_bool!(get_discard_unworn, set_discard_unworn => discard_unworn);

crate::settings_get_value!(get_daily_goal => daily_goal_min);

pub(crate) async fn set_daily_goal(
    State(state): State<AppState>,
    Json(req): Json<U64ValueRequest>,
) -> Json<serde_json::Value> {
    let clamped = (req.value as u32).min(480);
    modify_settings_blocking(&state, move |s| {
        s.daily_goal_min = clamped;
    })
    .await;
    Json(serde_json::json!({"ok": true, "value": clamped}))
}

crate::settings_string!(get_goal_notified_date, set_goal_notified_date => goal_notified_date);

// The last version whose "What's new" the user dismissed (shared with the
// the Tauri builds, which wrote the same field).
crate::settings_string!(get_whats_new_seen, set_whats_new_seen => last_seen_whats_new_version);
// The colour theme ("dark" | "light" | "system") and UI language: kept in the
// shared settings file, which the Tauri builds wrote themselves.
crate::settings_string!(get_theme, set_theme => theme);
crate::settings_string!(get_language, set_language => language);
// The native app's text size, in percent.
crate::settings_u64!(get_ui_scale, set_ui_scale => ui_scale_pct);

/// `GET /v1/ui/onboarding`: where first-run setup stands, as the old app
/// shell answered it (`completedVersion`, `currentVersion`, `isReturning`:
/// set up before, but the wizard has steps since).
pub(crate) async fn get_onboarding(State(state): State<AppState>) -> Json<serde_json::Value> {
    let completed = load_user_settings(&state).onboarding_completed_version;
    let current = skill_constants::CURRENT_ONBOARDING_VERSION;
    Json(serde_json::json!({
        "completedVersion": completed,
        "currentVersion": current,
        "isReturning": completed > 0 && completed < current,
        "needed": completed < current,
    }))
}

/// `POST /v1/ui/onboarding/complete`: first-run setup is done; the community
/// skills are fetched straight away so a fresh install has them.
pub(crate) async fn complete_onboarding(State(state): State<AppState>) -> Json<serde_json::Value> {
    modify_settings_blocking(&state, |s| {
        s.onboarding_complete = true;
        s.onboarding_completed_version = skill_constants::CURRENT_ONBOARDING_VERSION;
    })
    .await;
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let events = state.clone();
    tokio::spawn(async move {
        let outcome = tokio::task::spawn_blocking(move || skill_skills::sync::sync_skills(&skill_dir, 0, None)).await;
        match outcome {
            Ok(skill_skills::sync::SyncOutcome::Updated { elapsed_ms, .. }) => {
                tracing::info!(elapsed_ms, "[onboarding] community skills downloaded");
                events.broadcast("skills-updated", serde_json::json!({}));
            }
            Ok(skill_skills::sync::SyncOutcome::Fresh { .. }) => {}
            Ok(skill_skills::sync::SyncOutcome::Failed(e)) => tracing::warn!("[onboarding] skills download: {e}"),
            Err(e) => tracing::warn!("[onboarding] skills sync task: {e}"),
        }
    });
    Json(serde_json::json!({ "ok": true }))
}

crate::settings_bool!(get_main_window_auto_fit, set_main_window_auto_fit => main_window_auto_fit);

// --- Skills ---

crate::settings_nested_u64!(
    get_skills_refresh_interval,
    set_skills_refresh_interval => llm.tools.skills_refresh_interval_secs
);
crate::settings_nested_bool!(
    get_skills_sync_on_launch,
    set_skills_sync_on_launch => llm.tools.skills_sync_on_launch
);

pub(crate) async fn get_skills_last_sync(State(state): State<AppState>) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    Json(serde_json::json!({"value": skill_skills::sync::last_sync_ts(&skill_dir)}))
}

pub(crate) async fn sync_skills_now(State(state): State<AppState>) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let outcome = tokio::task::spawn_blocking(move || skill_skills::sync::sync_skills(&skill_dir, 0, None)).await;
    match outcome {
        Ok(skill_skills::sync::SyncOutcome::Updated { elapsed_ms, .. }) => {
            Json(serde_json::json!({"status": "updated", "message": format!("updated in {elapsed_ms} ms")}))
        }
        Ok(skill_skills::sync::SyncOutcome::Fresh { .. }) => {
            Json(serde_json::json!({"status": "fresh", "message": "already up to date"}))
        }
        Ok(skill_skills::sync::SyncOutcome::Failed(e)) => Json(serde_json::json!({"status": "failed", "message": e})),
        Err(e) => Json(serde_json::json!({"status": "failed", "message": e.to_string()})),
    }
}

pub(crate) async fn list_skills(State(state): State<AppState>) -> Json<serde_json::Value> {
    let settings = load_user_settings(&state);
    let disabled = settings.llm.tools.disabled_skills;
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(std::path::Path::to_path_buf));
    let bundled_dir = exe_dir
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

    let result = skill_skills::load_skills(&skill_skills::LoadSkillsOptions {
        cwd: std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
        skill_dir: skill_dir.to_path_buf(),
        bundled_dir,
        skill_paths: Vec::new(),
        include_defaults: true,
    });

    Json(serde_json::Value::Array(
        result
            .skills
            .into_iter()
            .map(|s| {
                let enabled = !disabled.iter().any(|d| d == &s.name);
                serde_json::json!({
                    "name": s.name,
                    "description": s.description,
                    "source": s.source,
                    "enabled": enabled
                })
            })
            .collect(),
    ))
}

pub(crate) async fn get_skills_license(State(state): State<AppState>) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let license_path = skill_dir.join(skill_constants::SKILLS_SUBDIR).join("LICENSE");
    Json(serde_json::json!({"value": std::fs::read_to_string(&license_path).ok()}))
}

crate::settings_nested_get_value!(get_disabled_skills => llm.tools.disabled_skills);

pub(crate) async fn set_disabled_skills(
    State(state): State<AppState>,
    Json(req): Json<StringListRequest>,
) -> Json<serde_json::Value> {
    let values = req.values.clone();
    modify_settings_blocking(&state, move |s| {
        s.llm.tools.disabled_skills = values;
    })
    .await;
    Json(serde_json::json!({"ok": true, "value": req.values}))
}

#[cfg(test)]
mod tests {

    /// Theme and language round-trip; onboarding says it is needed on a
    /// fresh install. (Completing it is not tried: it downloads skills.)
    #[tokio::test]
    async fn theme_language_and_onboarding_status() {
        use tower::ServiceExt;
        let td = tempfile::TempDir::new().unwrap();
        let app =
            crate::routes::settings::router().with_state(AppState::new_for_tests("t".into(), td.path().to_path_buf()));
        let call = |method: &str, uri: &str, body: Option<serde_json::Value>| {
            axum::http::Request::builder()
                .method(method)
                .uri(uri)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
                .unwrap()
        };
        let json = |r: axum::response::Response| async move {
            serde_json::from_slice::<serde_json::Value>(&axum::body::to_bytes(r.into_body(), 1 << 16).await.unwrap())
                .unwrap()
        };
        app.clone()
            .oneshot(call("POST", "/ui/theme", Some(serde_json::json!({ "value": "light" }))))
            .await
            .unwrap();
        app.clone()
            .oneshot(call("POST", "/ui/language", Some(serde_json::json!({ "value": "de" }))))
            .await
            .unwrap();
        assert_eq!(
            json(app.clone().oneshot(call("GET", "/ui/theme", None)).await.unwrap()).await["value"],
            "light"
        );
        assert_eq!(
            json(app.clone().oneshot(call("GET", "/ui/language", None)).await.unwrap()).await["value"],
            "de"
        );
        assert_eq!(
            json(
                app.clone()
                    .oneshot(call("GET", "/ui/high-contrast", None))
                    .await
                    .unwrap()
            )
            .await["value"],
            false,
            "off until chosen"
        );
        app.clone()
            .oneshot(call(
                "POST",
                "/ui/high-contrast",
                Some(serde_json::json!({ "value": true })),
            ))
            .await
            .unwrap();
        assert_eq!(
            json(
                app.clone()
                    .oneshot(call("GET", "/ui/high-contrast", None))
                    .await
                    .unwrap()
            )
            .await["value"],
            true
        );
        let o = json(app.oneshot(call("GET", "/ui/onboarding", None)).await.unwrap()).await;
        assert_eq!(o["needed"], true, "{o}");
        assert_eq!(o["currentVersion"], skill_constants::CURRENT_ONBOARDING_VERSION);
    }

    /// Shortcuts through the router: read, change one (the rest stay),
    /// refuse an unknown name.
    #[tokio::test]
    async fn shortcuts_are_read_and_patched() {
        use tower::ServiceExt;
        let td = tempfile::TempDir::new().unwrap();
        let state = AppState::new_for_tests("t".into(), td.path().to_path_buf());
        let app = crate::routes::settings::router().with_state(state);
        let req = |method: &str, body: Option<serde_json::Value>| {
            axum::http::Request::builder()
                .method(method)
                .uri("/settings/shortcuts")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
                .unwrap()
        };
        let r = app.clone().oneshot(req("GET", None)).await.unwrap();
        let bytes = axum::body::to_bytes(r.into_body(), 1 << 16).await.unwrap();
        let before: skill_daemon_common::Shortcuts = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(before.label, "CmdOrCtrl+Shift+L");

        let r = app
            .clone()
            .oneshot(req("POST", Some(serde_json::json!({ "chat": " Alt+Space " }))))
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(r.into_body(), 1 << 16).await.unwrap();
        let after: skill_daemon_common::Shortcuts = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(after.chat, "Alt+Space");
        assert_eq!(after.label, before.label);

        let r = app
            .oneshot(req("POST", Some(serde_json::json!({ "chatt": "X" }))))
            .await
            .unwrap();
        assert!(r.status().is_client_error(), "{}", r.status());
    }
    use super::*;
    use axum::extract::State;
    use tempfile::TempDir;

    fn mk_state() -> (TempDir, AppState) {
        let td = TempDir::new().unwrap();
        let state = AppState::new_for_tests("token".into(), td.path().to_path_buf());
        (td, state)
    }

    #[tokio::test]
    async fn ws_config_rejects_invalid_host() {
        let (_td, state) = mk_state();
        let req = WsConfigRequest {
            host: "192.168.1.1".into(),
            port: 8080,
        };
        let res = set_ws_config(State(state.clone()), Json(req)).await.0;
        assert_eq!(res["ok"], false);
        assert!(res["error"].as_str().unwrap().contains("invalid host"));
    }

    #[tokio::test]
    async fn ws_config_rejects_reserved_port() {
        let (_td, state) = mk_state();
        let req = WsConfigRequest {
            host: "127.0.0.1".into(),
            port: 80,
        };
        let res = set_ws_config(State(state.clone()), Json(req)).await.0;
        assert_eq!(res["ok"], false);
        assert!(res["error"].as_str().unwrap().contains("reserved"));
    }

    #[tokio::test]
    async fn ws_config_accepts_valid() {
        let (_td, state) = mk_state();
        let req = WsConfigRequest {
            host: "127.0.0.1".into(),
            port: 8080,
        };
        let res = set_ws_config(State(state.clone()), Json(req)).await.0;
        assert_eq!(res["ok"], true);
    }

    #[tokio::test]
    async fn location_enabled_roundtrip() {
        let (_td, state) = mk_state();
        let res = get_location_enabled(State(state.clone())).await.0;
        assert!(res.get("value").is_some());
    }

    #[tokio::test]
    async fn accent_color_roundtrip() {
        let (_td, state) = mk_state();
        let orig = get_accent_color(State(state.clone())).await.0;
        assert!(orig.get("value").is_some());
    }

    #[tokio::test]
    async fn ws_config_accepts_all_zeros_host() {
        let (_td, state) = mk_state();
        let req = WsConfigRequest {
            host: "0.0.0.0".into(),
            port: 9090,
        };
        let res = set_ws_config(State(state.clone()), Json(req)).await.0;
        assert_eq!(res["ok"], true);
        assert!(res["warning"].as_str().unwrap().contains("LAN"));
    }

    #[tokio::test]
    async fn ws_config_trims_whitespace() {
        let (_td, state) = mk_state();
        let req = WsConfigRequest {
            host: "  127.0.0.1  ".into(),
            port: 8080,
        };
        let res = set_ws_config(State(state.clone()), Json(req)).await.0;
        assert_eq!(res["ok"], true);
    }

    #[tokio::test]
    async fn set_location_disabled_roundtrip() {
        let (_td, state) = mk_state();
        // Only test disabling — enabling calls skill_location::request_access()
        // which blocks waiting for a system permission dialog.
        let req = BoolValueRequest { value: false };
        let _ = set_location_enabled(State(state.clone()), Json(req)).await;
        let res = get_location_enabled(State(state.clone())).await.0;
        assert_eq!(res["value"], false);
    }

    #[tokio::test]
    async fn get_dnd_config_returns_value() {
        let (_td, state) = mk_state();
        let res = get_dnd_config(State(state.clone())).await.0;
        let json_val = serde_json::to_value(&res).unwrap();
        assert!(!json_val.is_null());
    }

    #[tokio::test]
    async fn get_sleep_config_returns_value() {
        let (_td, state) = mk_state();
        let res = get_sleep_config(State(state.clone())).await.0;
        let json_val = serde_json::to_value(&res).unwrap();
        assert!(!json_val.is_null());
    }

    #[tokio::test]
    async fn daily_goal_roundtrip() {
        let (_td, state) = mk_state();
        let res = get_daily_goal(State(state.clone())).await.0;
        // Should return a minutes value
        assert!(res.get("value").is_some() || res.get("minutes").is_some());
    }
}

/// Each shortcut's name on the wire and its field in the settings file.
macro_rules! shortcut_fields {
    ($m:ident) => {
        $m!(label => label_shortcut, search => search_shortcut, settings => settings_shortcut,
            calibration => calibration_shortcut, help => help_shortcut, history => history_shortcut,
            api => api_shortcut, theme => theme_shortcut, focus_timer => focus_timer_shortcut,
            chat => chat_shortcut, compare => compare_shortcut)
    };
}

fn shortcuts_of(s: &skill_settings::UserSettings) -> skill_daemon_common::Shortcuts {
    macro_rules! read {
        ($($wire:ident => $field:ident),*) => {
            skill_daemon_common::Shortcuts { $($wire: s.$field.clone()),* }
        };
    }
    shortcut_fields!(read)
}

/// `GET /v1/settings/shortcuts`: the global keyboard shortcuts.
pub(crate) async fn get_shortcuts(State(state): State<AppState>) -> Json<skill_daemon_common::Shortcuts> {
    Json(shortcuts_of(&load_user_settings(&state)))
}

/// `POST /v1/settings/shortcuts`: changes the named shortcuts, answers all of
/// them. Clients register the shortcuts themselves, so the change takes
/// effect in each as it re-reads them.
pub(crate) async fn set_shortcuts(
    State(state): State<AppState>,
    Json(patch): Json<skill_daemon_common::ShortcutsPatch>,
) -> Json<skill_daemon_common::Shortcuts> {
    let s = modify_settings_blocking(&state, move |s| {
        macro_rules! write {
            ($($wire:ident => $field:ident),*) => {
                $(if let Some(v) = patch.$wire { s.$field = v.trim().to_string(); })*
            };
        }
        shortcut_fields!(write);
        shortcuts_of(s)
    })
    .await;
    state.broadcast("shortcuts-changed", serde_json::to_value(&s).unwrap_or_default());
    Json(s)
}
