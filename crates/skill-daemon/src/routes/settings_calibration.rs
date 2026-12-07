// SPDX-License-Identifier: GPL-3.0-only
//! Calibration profile CRUD routes (daemon-authoritative).
//!
//! Profiles are stored in settings.json (the settings model the app has always used)
//! and served via REST so the app can be a thin client.

use axum::{extract::State, Json};
use serde::Deserialize;
use skill_settings::CalibrationProfile;

use crate::{
    routes::settings_io::{load_user_settings, modify_settings_blocking},
    state::AppState,
};

fn new_profile_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub(crate) async fn list_profiles(State(state): State<AppState>) -> Json<Vec<CalibrationProfile>> {
    let settings = load_user_settings(&state);
    Json(settings.calibration_profiles)
}

crate::settings_get_value!(get_active_profile_id => active_calibration_id);

#[derive(Deserialize)]
pub(crate) struct SetActiveRequest {
    pub(crate) id: String,
}

pub(crate) async fn set_active_profile(
    State(state): State<AppState>,
    Json(req): Json<SetActiveRequest>,
) -> Json<serde_json::Value> {
    modify_settings_blocking(&state, |s| {
        s.active_calibration_id = req.id;
    })
    .await;
    state.broadcast("calibration-changed", serde_json::json!({"action": "set-active"}));
    Json(serde_json::json!({"ok": true}))
}

// Both take the profile bare or as `{ "profile": {...} }` (what the web tab
// sends): read as a bare profile with serde's defaults, the wrapper made
// "create" add a copy of the default profile and "update" match no id.
pub(crate) async fn create_profile(
    State(state): State<AppState>,
    super::settings_handlers::ConfigBody(mut profile): super::settings_handlers::ConfigBody<CalibrationProfile>,
) -> Json<CalibrationProfile> {
    profile.id = new_profile_id();
    profile.last_calibration_utc = None;
    let ret = profile.clone();

    modify_settings_blocking(&state, move |s| {
        s.calibration_profiles.push(profile);
    })
    .await;
    state.broadcast("calibration-changed", serde_json::json!({"action": "created"}));
    Json(ret)
}

pub(crate) async fn update_profile(
    State(state): State<AppState>,
    super::settings_handlers::ConfigBody(profile): super::settings_handlers::ConfigBody<CalibrationProfile>,
) -> Json<serde_json::Value> {
    let found = modify_settings_blocking(&state, move |s| -> bool {
        if let Some(entry) = s.calibration_profiles.iter_mut().find(|p| p.id == profile.id) {
            *entry = profile.clone();
            true
        } else {
            false
        }
    })
    .await;
    if found {
        state.broadcast("calibration-changed", serde_json::json!({"action": "updated"}));
        Json(serde_json::json!({"ok": true}))
    } else {
        Json(serde_json::json!({"ok": false, "error": "profile not found"}))
    }
}

#[derive(Deserialize)]
pub(crate) struct DeleteProfileRequest {
    pub(crate) id: String,
}

/// Returns the profile ID to auto-start calibration for, if any.
/// Called once by the app at startup to check if the active profile has auto_start enabled.
pub(crate) async fn auto_start_pending(State(state): State<AppState>) -> Json<serde_json::Value> {
    let settings = load_user_settings(&state);
    let active_id = &settings.active_calibration_id;
    let profile_id = settings
        .calibration_profiles
        .iter()
        .find(|p| p.id == *active_id && p.auto_start)
        .map(|p| p.id.clone());
    Json(serde_json::json!({"profile_id": profile_id}))
}

pub(crate) async fn delete_profile(
    State(state): State<AppState>,
    Json(req): Json<DeleteProfileRequest>,
) -> Json<serde_json::Value> {
    let ok = modify_settings_blocking(&state, move |s| -> bool {
        if s.calibration_profiles.len() <= 1 {
            return false;
        }
        s.calibration_profiles.retain(|p| p.id != req.id);
        if s.active_calibration_id == req.id {
            s.active_calibration_id = s.calibration_profiles.first().map(|p| p.id.clone()).unwrap_or_default();
        }
        true
    })
    .await;
    if ok {
        state.broadcast("calibration-changed", serde_json::json!({"action": "deleted"}));
        Json(serde_json::json!({"ok": true}))
    } else {
        Json(serde_json::json!({"ok": false, "error": "Cannot delete the last calibration profile"}))
    }
}

// ── Session control routes ────────────────────────────────────────────────────

#[derive(Deserialize)]
pub(crate) struct StartSessionRequest {
    pub(crate) profile_id: String,
}

pub(crate) async fn start_session(
    State(state): State<AppState>,
    Json(req): Json<StartSessionRequest>,
) -> Json<serde_json::Value> {
    match crate::calibration_runner::spawn_session(&state, &req.profile_id) {
        Ok(()) => Json(serde_json::json!({"ok": true})),
        Err(e) => Json(serde_json::json!({"ok": false, "error": e})),
    }
}

pub(crate) async fn cancel_session(State(state): State<AppState>) -> Json<serde_json::Value> {
    let cancelled = crate::calibration_runner::cancel_session(&state);
    Json(serde_json::json!({"ok": true, "was_running": cancelled}))
}

pub(crate) async fn session_status(State(state): State<AppState>) -> Json<serde_json::Value> {
    let snap = state.calibration_phase.lock().unwrap().clone();
    Json(serde_json::to_value(&snap).unwrap_or_default())
}

#[derive(Deserialize)]
pub(crate) struct RecordCompletedRequest {
    pub(crate) profile_id: Option<String>,
}

pub(crate) async fn record_completed(
    State(state): State<AppState>,
    Json(req): Json<RecordCompletedRequest>,
) -> Json<serde_json::Value> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let found = modify_settings_blocking(&state, move |s| -> bool {
        let target_id = req
            .profile_id
            .clone()
            .unwrap_or_else(|| s.active_calibration_id.clone());
        if let Some(p) = s.calibration_profiles.iter_mut().find(|p| p.id == target_id) {
            p.last_calibration_utc = Some(now);
            true
        } else {
            false
        }
    })
    .await;
    if found {
        state.broadcast("calibration-changed", serde_json::json!({"action": "completed"}));
        Json(serde_json::json!({"ok": true}))
    } else {
        Json(serde_json::json!({"ok": false, "error": "profile not found"}))
    }
}

/// Returns the full active CalibrationProfile (not just the ID).
pub(crate) async fn get_active_profile(State(state): State<AppState>) -> Json<serde_json::Value> {
    let settings = load_user_settings(&state);
    let active_id = &settings.active_calibration_id;
    let profile = settings
        .calibration_profiles
        .iter()
        .find(|p| p.id == *active_id)
        .or_else(|| settings.calibration_profiles.first())
        .cloned();
    Json(serde_json::to_value(&profile).unwrap_or(serde_json::Value::Null))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use tempfile::TempDir;

    /// Through the router, as the web tab sends them: `{ profile }` creates
    /// the profile it names (it used to add a copy of the default) and
    /// updates the one with its id (it used to match none).
    #[tokio::test]
    async fn wrapped_profiles_create_and_update_what_they_say() {
        use tower::ServiceExt;
        let td = TempDir::new().unwrap();
        let state = AppState::new_for_tests("t".into(), td.path().to_path_buf());
        let app = crate::routes::settings::router().with_state(state.clone());
        let post = |path: &str, body: serde_json::Value| {
            axum::http::Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap()
        };
        let profile = serde_json::json!({
            "id": "", "name": "Focus drill", "actions": [{ "label": "Think", "duration_secs": 20 }],
            "break_duration_secs": 3, "loop_count": 2, "auto_start": false, "last_calibration_utc": null
        });
        let r = app
            .clone()
            .oneshot(post("/calibration/profiles", serde_json::json!({ "profile": profile })))
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        let mut created: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(created["name"], "Focus drill");
        assert_eq!(created["actions"][0]["label"], "Think");

        created["name"] = "Focus drill, renamed".into();
        let r = app
            .clone()
            .oneshot(post(
                "/calibration/profiles/update",
                serde_json::json!({ "profile": created }),
            ))
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["ok"], true, "{v}");
        let Json(all) = list_profiles(State(state)).await;
        assert!(serde_json::to_value(&all)
            .unwrap()
            .to_string()
            .contains("Focus drill, renamed"));
    }

    fn mk_state() -> (TempDir, AppState) {
        let td = TempDir::new().unwrap();
        // Write default settings. calibration_profiles is left at its
        // Vec::new() default — load_settings()'s backfill (restored from
        // 3abfaf60) is what populates it, not this fixture.
        let settings = skill_settings::UserSettings::default();
        let path = skill_settings::settings_path(td.path());
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).unwrap();
        }
        std::fs::write(&path, serde_json::to_string_pretty(&settings).unwrap()).unwrap();
        let state = AppState::new_for_tests("token".into(), td.path().to_path_buf());
        (td, state)
    }

    /// Regression test for the backfill dropped by 3abfaf60: a settings.json
    /// with `"calibration_profiles": []` explicitly present (not merely
    /// missing) must still yield exactly one profile, and its id must equal
    /// active_calibration_id (the other half of the deleted block). Written
    /// as raw JSON text so this cannot silently stop covering the explicit-`[]`
    /// case if the struct ever gains `skip_serializing_if`.
    #[tokio::test]
    async fn list_profiles_backfills_when_explicitly_empty() {
        let td = TempDir::new().unwrap();
        let path = skill_settings::settings_path(td.path());
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).unwrap();
        }
        std::fs::write(&path, r#"{"calibration_profiles": [], "active_calibration_id": ""}"#).unwrap();
        let state = AppState::new_for_tests("token".into(), td.path().to_path_buf());

        let res = list_profiles(State(state.clone())).await.0;
        assert_eq!(res.len(), 1);

        let active = get_active_profile_id(State(state)).await.0;
        assert_eq!(active["value"], res[0].id);
    }

    #[tokio::test]
    async fn list_profiles_returns_defaults() {
        let (_td, state) = mk_state();
        let res = list_profiles(State(state)).await.0;
        assert!(!res.is_empty());
    }

    #[tokio::test]
    async fn create_and_delete_profile() {
        let (_td, state) = mk_state();
        let profile = CalibrationProfile {
            id: String::new(),
            name: "Test".into(),
            ..CalibrationProfile::default()
        };
        let created = create_profile(
            State(state.clone()),
            crate::routes::settings_handlers::ConfigBody(profile),
        )
        .await
        .0;
        assert!(!created.id.is_empty());

        // Now there are 2 profiles (default + created), so we can delete.
        let del_req = DeleteProfileRequest { id: created.id.clone() };
        let res = delete_profile(State(state.clone()), Json(del_req)).await.0;
        assert_eq!(res["ok"], true);
    }
}
