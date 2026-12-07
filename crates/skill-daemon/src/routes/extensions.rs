// SPDX-License-Identifier: GPL-3.0-only
//! `/v1/extensions`: which NeuroSkill editor and browser extensions are
//! installed, installing one, and letting Safari load unsigned ones
//! (`skill-extensions`). Installing builds from a source checkout and can
//! take minutes; each runs off the async runtime.

use axum::{routing::get, routing::post, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/extensions", get(status))
        .route("/extensions/install", post(install))
        .route("/extensions/safari-unsigned", post(safari_unsigned))
}

#[derive(Deserialize)]
struct Install {
    id: String,
}

/// Runs `f` on a blocking thread; a panic there is an error answer.
async fn blocking(f: impl FnOnce() -> Value + Send + 'static) -> Json<Value> {
    Json(
        tokio::task::spawn_blocking(f)
            .await
            .unwrap_or_else(|e| json!({ "ok": false, "message": e.to_string() })),
    )
}

async fn status() -> Json<Value> {
    blocking(skill_extensions::status).await
}

async fn install(Json(req): Json<Install>) -> Json<Value> {
    blocking(move || skill_extensions::install(&req.id)).await
}

async fn safari_unsigned() -> Json<Value> {
    blocking(skill_extensions::enable_safari_unsigned).await
}
