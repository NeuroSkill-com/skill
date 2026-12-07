// SPDX-License-Identifier: GPL-3.0-only
//! `/v1/permissions`: the OS privacy permissions this process holds, opening
//! the settings pane for each, and asking for calendar / location access.
//!
//! The daemon answers for its own process: inside the native app that is the
//! app (one binary), the process macOS grants or refuses; beside the Tauri
//! app it is `skill-daemon.app`, which is what records screens and activity.

use axum::{http::StatusCode, routing::get, routing::post, Json, Router};
use serde_json::{json, Value};
use skill_daemon_common::{OpenPermissionPane, PermissionStatus, RequestPermission};

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/permissions", get(status))
        .route("/permissions/open", post(open))
        .route("/permissions/request", post(request))
}

fn calendar() -> String {
    use skill_calendar::AuthStatus as A;
    match skill_calendar::auth_status() {
        A::Authorized => "authorized",
        A::Denied => "denied",
        A::Restricted => "restricted",
        A::NotDetermined => "not_determined",
    }
    .into()
}

fn location() -> String {
    use skill_location::LocationAuthStatus as L;
    match skill_location::auth_status() {
        L::Authorized => "authorized",
        L::Denied => "denied",
        L::Restricted => "restricted",
        L::NotDetermined => "not_determined",
    }
    .into()
}

/// Some checks run tools (`osascript`, `system_profiler`): off the runtime.
async fn status() -> Json<PermissionStatus> {
    let s = tokio::task::spawn_blocking(|| PermissionStatus {
        accessibility: skill_permissions::accessibility(),
        screen_recording: skill_permissions::screen_recording(),
        automation: skill_permissions::automation(),
        bluetooth_powered: skill_permissions::bluetooth_powered(),
        calendar: calendar(),
        location: location(),
    })
    .await
    .unwrap_or_default();
    Json(s)
}

async fn open(Json(req): Json<OpenPermissionPane>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let pane: skill_permissions::Pane = serde_json::from_value(json!(req.pane)).map_err(|_| {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": format!("unknown pane {:?}", req.pane) })),
        )
    })?;
    tokio::task::spawn_blocking(move || skill_permissions::open(pane))
        .await
        .ok();
    Ok(Json(json!({ "ok": true })))
}

async fn request(Json(req): Json<RequestPermission>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let granted = match req.kind.as_str() {
        "calendar" => tokio::task::spawn_blocking(skill_calendar::request_access).await,
        "location" => tokio::task::spawn_blocking(|| skill_location::request_access(30.0)).await,
        other => {
            return Err((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({ "error": format!("unknown permission {other:?} (calendar or location)") })),
            ))
        }
    }
    .unwrap_or(false);
    Ok(Json(json!({ "ok": true, "granted": granted })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;

    fn post_json(uri: &str, body: Value) -> axum::http::Request<axum::body::Body> {
        axum::http::Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap()
    }

    /// Unknown names are refused before anything opens or prompts.
    #[tokio::test]
    async fn unknown_panes_and_permissions_are_refused() {
        let td = tempfile::TempDir::new().unwrap();
        let app = router().with_state(AppState::new_for_tests("t".into(), td.path().to_path_buf()));
        let r = app
            .clone()
            .oneshot(post_json("/permissions/open", json!({ "pane": "camera" })))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let r = app
            .oneshot(post_json("/permissions/request", json!({ "kind": "camera" })))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
}
