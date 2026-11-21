// SPDX-License-Identifier: GPL-3.0-only
//! SSVEP routes. The run itself is `crate::ssvep`.
//!
//! | | |
//! |---|---|
//! | `GET  /ssvep/status` | `{running, run}`: the run going, or `null` |
//! | `POST /ssvep/start` | start a run: `{layoutId \| layout, baselineS?}` |
//! | `POST /ssvep/stop` | end the run |
//! | `POST /ssvep/pause` | `{paused}`: stimulus off / back on |
//! | `POST /ssvep/stimulus` | cVEP: `{runId, t0UnixMs}`, when the page started drawing the code |
//! | `GET  /ssvep/layouts` | built-in and the user's layouts, detector settings |
//! | `POST /ssvep/layouts` | replace the user's layouts: `{layouts}` |
//!
//! Replies carry `ok`; `ok: false` comes with an `error`.

use axum::{
    extract::State,
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use skill_settings::ssvep::{SsvepLayout, SsvepSettings};

use crate::routes::settings_io::{load_user_settings, modify_settings_blocking};
use crate::ssvep::{self, StartRequest};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/ssvep/status", get(status))
        .route("/ssvep/start", post(start))
        .route("/ssvep/stop", post(stop))
        .route("/ssvep/pause", post(pause))
        .route("/ssvep/stimulus", post(stimulus))
        .route("/ssvep/layouts", get(get_layouts).post(set_layouts))
}

fn fail(error: impl std::fmt::Display) -> Json<Value> {
    Json(json!({ "ok": false, "error": error.to_string() }))
}

async fn status(State(state): State<AppState>) -> Json<Value> {
    let mut v = ssvep::status(&state);
    v["ok"] = true.into();
    Json(v)
}

async fn start(State(state): State<AppState>, Json(req): Json<StartRequest>) -> Json<Value> {
    match ssvep::start(&state, req) {
        Ok(run) => Json(json!({ "ok": true, "run": run })),
        Err(e) => fail(e),
    }
}

async fn stop(State(state): State<AppState>) -> Json<Value> {
    Json(json!({ "ok": true, "stopped": ssvep::stop(&state, "stopped") }))
}

#[derive(Deserialize)]
struct PauseRequest {
    paused: bool,
}

async fn pause(State(state): State<AppState>, Json(req): Json<PauseRequest>) -> Json<Value> {
    match ssvep::set_paused(&state, req.paused) {
        Ok(()) => Json(json!({ "ok": true })),
        Err(e) => fail(e),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StimulusRequest {
    run_id: u64,
    t0_unix_ms: f64,
}

async fn stimulus(State(state): State<AppState>, Json(req): Json<StimulusRequest>) -> Json<Value> {
    match ssvep::set_stimulus(&state, req.run_id, req.t0_unix_ms) {
        Ok(()) => Json(json!({ "ok": true })),
        Err(e) => fail(e),
    }
}

fn layouts_reply(settings: &SsvepSettings) -> Json<Value> {
    Json(json!({
        "ok": true,
        "layouts": settings.all_layouts(),
        "detector": settings.detector,
        "baselineS": settings.baseline_s,
        "cvep": settings.cvep,
        "calibrationS": settings.calibration_s,
    }))
}

async fn get_layouts(State(state): State<AppState>) -> Json<Value> {
    layouts_reply(&load_user_settings(&state).ssvep)
}

#[derive(Deserialize)]
struct SetLayouts {
    layouts: Vec<SsvepLayout>,
}

async fn set_layouts(State(state): State<AppState>, Json(req): Json<SetLayouts>) -> Json<Value> {
    let mut layouts = req.layouts;
    for l in &mut layouts {
        l.builtin = false;
    }
    if let Err(e) = load_user_settings(&state).ssvep.validate_layouts(&layouts) {
        return fail(e);
    }
    let saved = modify_settings_blocking(&state, move |s| {
        s.ssvep.layouts = layouts;
        s.ssvep.clone()
    })
    .await;
    layouts_reply(&saved)
}
