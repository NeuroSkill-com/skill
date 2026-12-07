// SPDX-License-Identifier: GPL-3.0-only
//! Declarative macros for repetitive settings GET/SET axum handlers, and the
//! body extractor their setters share.

use axum::extract::{FromRequest, Request};
use axum::http::StatusCode;
use axum::Json;
use serde::de::DeserializeOwned;

/// A whole config struct as a request body: the struct itself, or the struct
/// under `"config"` or `"profile"` (see [`WRAPPERS`]) — the web app's
/// settings tabs send `{ "config": {...} }`, its calibration tab
/// `{ "profile": {...} }`.
///
/// Before this, a setter took `Json<T>` and, with `#[serde(default)]` on the
/// config types, read `{ "config": {...} }` as "every field missing": it
/// saved the defaults and answered `ok`. Choosing a sleep preset or saving
/// UMAP settings in the app reset them. A body that is neither shape is now
/// refused with 422 instead of saved as defaults.
pub(crate) struct ConfigBody<T>(pub T);

/// The keys clients wrap a struct body in: the settings tabs send
/// `{ "config": {...} }`, the calibration tab `{ "profile": {...} }`.
const WRAPPERS: [&str; 2] = ["config", "profile"];

/// `v`, or `v[key]` when that object is all `v` holds (`key` one of [`WRAPPERS`]).
pub(crate) fn unwrap_config<T: DeserializeOwned>(v: serde_json::Value) -> Result<T, serde_json::Error> {
    if let serde_json::Value::Object(map) = &v {
        if map.len() == 1 {
            for key in WRAPPERS {
                if let Some(inner @ serde_json::Value::Object(_)) = map.get(key) {
                    return serde_json::from_value(inner.clone());
                }
            }
        }
    }
    serde_json::from_value(v)
}

impl<S, T> FromRequest<S> for ConfigBody<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = (StatusCode, Json<serde_json::Value>);

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let refuse =
            |status: StatusCode, error: String| (status, Json(serde_json::json!({ "ok": false, "error": error })));
        let Json(v) = Json::<serde_json::Value>::from_request(req, state)
            .await
            .map_err(|e| refuse(e.status(), e.body_text()))?;
        unwrap_config(v)
            .map(ConfigBody)
            .map_err(|e| refuse(StatusCode::UNPROCESSABLE_ENTITY, e.to_string()))
    }
}

/// GET handler returning `{"value": …}` for a nested settings path.
#[macro_export]
macro_rules! settings_nested_get_value {
    ($get:ident => $($path:ident).+) => {
        pub(crate) async fn $get(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
        ) -> axum::Json<serde_json::Value> {
            let settings = $crate::routes::settings_io::load_user_settings(&state);
            axum::Json(serde_json::json!({ "value": settings.$($path).+ }))
        }
    };
}

/// GET handler returning `{"value": …}` for a settings field.
#[macro_export]
macro_rules! settings_get_value {
    ($get:ident => $field:ident) => {
        pub(crate) async fn $get(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
        ) -> axum::Json<serde_json::Value> {
            axum::Json(serde_json::json!({
                "value": $crate::routes::settings_io::load_user_settings(&state).$field
            }))
        }
    };
}

/// Bool field; setter returns `{"value": …}` (activity-tracking API shape).
#[macro_export]
macro_rules! settings_bool_set_value {
    ($get:ident, $set:ident => $field:ident) => {
        pub(crate) async fn $get(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
        ) -> axum::Json<serde_json::Value> {
            axum::Json(serde_json::json!({
                "value": $crate::routes::settings_io::load_user_settings(&state).$field
            }))
        }

        pub(crate) async fn $set(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
            axum::Json(req): axum::Json<$crate::routes::settings::BoolValueRequest>,
        ) -> axum::Json<serde_json::Value> {
            let value = req.value;
            $crate::routes::settings_io::modify_settings_blocking(&state, move |s| {
                s.$field = value;
            })
            .await;
            axum::Json(serde_json::json!({ "value": value }))
        }
    };
}

/// Bool in settings plus a matching `AppState` atomic; getter reads the atomic.
#[macro_export]
macro_rules! settings_bool_atomic {
    ($get:ident, $set:ident, field: $field:ident, atomic: $atomic:ident) => {
        pub(crate) async fn $get(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
        ) -> axum::Json<serde_json::Value> {
            axum::Json(serde_json::json!({
                "value": state.$atomic.load(std::sync::atomic::Ordering::Relaxed)
            }))
        }

        pub(crate) async fn $set(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
            axum::Json(req): axum::Json<$crate::routes::settings::BoolValueRequest>,
        ) -> axum::Json<serde_json::Value> {
            let value = req.value;
            $crate::routes::settings_io::modify_settings_blocking(&state, move |s| {
                s.$field = value;
            })
            .await;
            state.$atomic.store(value, std::sync::atomic::Ordering::Relaxed);
            axum::Json(serde_json::json!({ "value": value }))
        }
    };
}

/// String field, JSON `{"value": …}` / setter `{"ok": true}`.
#[macro_export]
macro_rules! settings_string {
    ($get:ident, $set:ident => $field:ident) => {
        pub(crate) async fn $get(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
        ) -> axum::Json<serde_json::Value> {
            axum::Json(serde_json::json!({
                "value": $crate::routes::settings_io::load_user_settings(&state).$field
            }))
        }

        pub(crate) async fn $set(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
            axum::Json(req): axum::Json<$crate::routes::settings::StringValueRequest>,
        ) -> axum::Json<serde_json::Value> {
            let value = req.value;
            $crate::routes::settings_io::modify_settings_blocking(&state, move |s| {
                s.$field = value;
            })
            .await;
            axum::Json(serde_json::json!({ "ok": true }))
        }
    };
}

/// Bool field stored in `UserSettings`, JSON `{"value": …}` / `{"ok": true, "value": …}`.
#[macro_export]
macro_rules! settings_bool {
    ($get:ident, $set:ident => $field:ident) => {
        pub(crate) async fn $get(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
        ) -> axum::Json<serde_json::Value> {
            axum::Json(serde_json::json!({
                "value": $crate::routes::settings_io::load_user_settings(&state).$field
            }))
        }

        pub(crate) async fn $set(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
            axum::Json(req): axum::Json<$crate::routes::settings::BoolValueRequest>,
        ) -> axum::Json<serde_json::Value> {
            let value = req.value;
            $crate::routes::settings_io::modify_settings_blocking(&state, move |s| {
                s.$field = value;
            })
            .await;
            axum::Json(serde_json::json!({ "ok": true, "value": value }))
        }
    };
}

/// GET handler returning a config struct field.
#[macro_export]
macro_rules! settings_struct_get {
    ($ty:ty, $get:ident => $field:ident) => {
        pub(crate) async fn $get(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
        ) -> axum::Json<$ty> {
            axum::Json($crate::routes::settings_io::load_user_settings(&state).$field)
        }
    };
}

/// Whole config struct as request/response body.
#[macro_export]
macro_rules! settings_struct {
    ($ty:ty, $get:ident, $set:ident => $field:ident) => {
        pub(crate) async fn $get(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
        ) -> axum::Json<$ty> {
            axum::Json($crate::routes::settings_io::load_user_settings(&state).$field)
        }

        pub(crate) async fn $set(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
            $crate::routes::settings_handlers::ConfigBody(config): $crate::routes::settings_handlers::ConfigBody<$ty>,
        ) -> axum::Json<serde_json::Value> {
            $crate::routes::settings_io::patch_settings_ok(&state, move |s| {
                s.$field = config;
            })
            .await
        }
    };
}

/// Bool field at a nested path (`settings.llm.tools.foo`).
#[macro_export]
macro_rules! settings_nested_bool {
    ($get:ident, $set:ident => $($path:ident).+) => {
        pub(crate) async fn $get(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
        ) -> axum::Json<serde_json::Value> {
            let settings = $crate::routes::settings_io::load_user_settings(&state);
            axum::Json(serde_json::json!({ "value": settings.$($path).+ }))
        }

        pub(crate) async fn $set(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
            axum::Json(req): axum::Json<$crate::routes::settings::BoolValueRequest>,
        ) -> axum::Json<serde_json::Value> {
            let value = req.value;
            $crate::routes::settings_io::modify_settings_blocking(&state, move |s| {
                s.$($path).+ = value;
            })
            .await;
            axum::Json(serde_json::json!({ "ok": true, "value": value }))
        }
    };
}

/// `u64` scalar in settings (device routes).
#[macro_export]
macro_rules! settings_u64 {
    ($get:ident, $set:ident => $field:ident) => {
        pub(crate) async fn $get(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
        ) -> axum::Json<serde_json::Value> {
            axum::Json(serde_json::json!({
                "value": $crate::routes::settings_io::load_user_settings(&state).$field
            }))
        }

        pub(crate) async fn $set(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
            axum::Json(req): axum::Json<$crate::routes::settings::U64ValueRequest>,
        ) -> axum::Json<serde_json::Value> {
            let value = req.value;
            $crate::routes::settings_io::modify_settings_blocking(&state, move |s| {
                s.$field = value;
            })
            .await;
            axum::Json(serde_json::json!({ "ok": true, "value": value }))
        }
    };
}

/// `u64` field at a nested path.
#[macro_export]
macro_rules! settings_nested_u64 {
    ($get:ident, $set:ident => $($path:ident).+) => {
        pub(crate) async fn $get(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
        ) -> axum::Json<serde_json::Value> {
            let settings = $crate::routes::settings_io::load_user_settings(&state);
            axum::Json(serde_json::json!({ "value": settings.$($path).+ }))
        }

        pub(crate) async fn $set(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
            axum::Json(req): axum::Json<$crate::routes::settings::U64ValueRequest>,
        ) -> axum::Json<serde_json::Value> {
            let value = req.value;
            $crate::routes::settings_io::modify_settings_blocking(&state, move |s| {
                s.$($path).+ = value;
            })
            .await;
            axum::Json(serde_json::json!({ "ok": true, "value": value }))
        }
    };
}

/// `u64` scalar in settings (UI routes).
#[macro_export]
macro_rules! settings_u64_ui {
    ($get:ident, $set:ident => $field:ident) => {
        pub(crate) async fn $get(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
        ) -> axum::Json<serde_json::Value> {
            axum::Json(serde_json::json!({
                "value": $crate::routes::settings_io::load_user_settings(&state).$field
            }))
        }

        pub(crate) async fn $set(
            axum::extract::State(state): axum::extract::State<$crate::state::AppState>,
            axum::Json(req): axum::Json<$crate::routes::settings::U64ValueRequest>,
        ) -> axum::Json<serde_json::Value> {
            let value = req.value;
            $crate::routes::settings_io::modify_settings_blocking(&state, move |s| {
                s.$field = value;
            })
            .await;
            axum::Json(serde_json::json!({ "ok": true, "value": value }))
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use tower::ServiceExt;

    #[derive(Debug, serde::Deserialize, PartialEq, Default)]
    #[serde(default)]
    struct Conf {
        a: u32,
        b: String,
    }

    #[test]
    fn bare_and_wrapped_bodies_read_the_same() {
        let want = Conf { a: 3, b: "x".into() };
        assert_eq!(
            unwrap_config::<Conf>(serde_json::json!({ "a": 3, "b": "x" })).unwrap(),
            want
        );
        assert_eq!(
            unwrap_config::<Conf>(serde_json::json!({ "config": { "a": 3, "b": "x" } })).unwrap(),
            want
        );
    }

    /// Through the daemon's own router, as the web app sends it: the sleep
    /// schedule is saved (it used to be reset to the defaults), and a body of
    /// the wrong shape is refused rather than saved.
    #[tokio::test]
    async fn the_web_apps_config_body_saves_through_the_router() {
        let td = tempfile::TempDir::new().unwrap();
        let state = crate::state::AppState::new_for_tests("t".into(), td.path().to_path_buf());
        let app = crate::routes::settings::router().with_state(state);
        let post = |body: serde_json::Value| {
            axum::http::Request::builder()
                .method("POST")
                .uri("/settings/sleep-config")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        let get = || {
            axum::http::Request::builder()
                .uri("/settings/sleep-config")
                .body(Body::empty())
                .unwrap()
        };
        let read = |r: axum::response::Response| async move {
            let bytes = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
        };

        let r = app
            .clone()
            .oneshot(post(serde_json::json!({
                "config": { "bedtime": "21:30", "wake_time": "05:30", "preset": "early_bird" }
            })))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let now = read(app.clone().oneshot(get()).await.unwrap()).await;
        assert_eq!(now["bedtime"], "21:30", "{now}");
        assert_eq!(now["preset"], "early_bird");

        let r = app
            .clone()
            .oneshot(post(serde_json::json!({ "preset": 7 })))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let now = read(app.oneshot(get()).await.unwrap()).await;
        assert_eq!(now["bedtime"], "21:30", "a refused body changes nothing");
    }
}
