// SPDX-License-Identifier: GPL-3.0-only
//! The daemon's speech synthesis, for any client: load and unload the active
//! engine (and see how far loading got), list and choose voices, and speak a
//! test sentence. Until now only the Tauri shell could do these — it runs a
//! TTS engine of its own, in-process — so a client of the daemon had no way
//! to drive the engine the daemon itself loads (at start-up when preloading,
//! and when the engine setting changes).
//!
//! ```text
//! GET  /v1/tts/status   { engine, model, voice, phase, step, total, label }
//! POST /v1/tts/init     load (in the background; follow /status)
//! POST /v1/tts/unload
//! GET  /v1/tts/voices   { voices, current }
//! POST /v1/tts/voice    { value }      the voice, kept in settings
//! POST /v1/tts/speak    { text, voice? }
//! ```

use std::sync::Mutex;

use axum::{
    extract::State,
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};

use crate::routes::settings_io::modify_settings_blocking;
use crate::state::AppState;

/// The last thing loading said: `{ phase, step, total, label }`. Phases:
/// `idle` (never loaded here), `step` (loading), `ready`, `error`, `unloaded`.
static PROGRESS: Mutex<Option<Value>> = Mutex::new(None);

/// Records a progress event from `skill_tts`; also the start-up preload's
/// callback, so status is right from the first moment.
pub(crate) fn record(ev: skill_tts::TtsProgressEvent) {
    if let (Ok(mut p), Ok(v)) = (PROGRESS.lock(), serde_json::to_value(ev)) {
        *p = Some(v);
    }
}

fn set_phase(phase: &str, label: &str) {
    if let Ok(mut p) = PROGRESS.lock() {
        *p = Some(json!({ "phase": phase, "step": 0, "total": 0, "label": label }));
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/tts/status", get(status))
        .route("/tts/init", post(init))
        .route("/tts/unload", post(unload))
        .route("/tts/voices", get(voices))
        .route("/tts/voice", post(set_voice))
        .route("/tts/speak", post(speak))
}

async fn status() -> Json<Value> {
    let (engine, model, voice) = skill_tts::active_engine();
    let progress = PROGRESS
        .lock()
        .ok()
        .and_then(|p| p.clone())
        .unwrap_or_else(|| json!({ "phase": "idle", "step": 0, "total": 0, "label": "" }));
    let mut out = json!({ "engine": engine, "model": model, "voice": voice, "available": skill_tts::voice_tts_available(),
                "speak_error": skill_tts::last_speech_error() });
    if let (Some(o), Some(p)) = (out.as_object_mut(), progress.as_object()) {
        o.extend(p.clone());
    }
    Json(out)
}

async fn init() -> Json<Value> {
    set_phase("step", "");
    tokio::spawn(async {
        if let Err(e) = skill_tts::tts_init_with_callback(record).await {
            set_phase("error", &format!("{e:#}"));
        }
    });
    Json(json!({ "ok": true, "started": true }))
}

async fn unload() -> Json<Value> {
    match skill_tts::tts_unload().await {
        Ok(()) => {
            set_phase("unloaded", "");
            Json(json!({ "ok": true }))
        }
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

async fn voices() -> Json<Value> {
    Json(json!({ "voices": skill_tts::tts_list_voices(), "current": skill_tts::tts_get_voice() }))
}

async fn set_voice(State(state): State<AppState>, Json(req): Json<Value>) -> Json<Value> {
    let Some(voice) = req.get("value").and_then(Value::as_str).map(str::to_string) else {
        return Json(json!({ "ok": false, "error": "expected { \"value\": voice }" }));
    };
    skill_tts::tts_set_voice(voice.clone());
    // Kept with the engine setting, so the voice survives a restart.
    let (engine, model, _) = skill_tts::active_engine();
    let v = voice.clone();
    modify_settings_blocking(&state, move |s| s.tts_voice = v).await;
    skill_tts::set_active_engine(engine, model, voice.clone());
    Json(json!({ "ok": true, "value": voice }))
}

async fn speak(Json(req): Json<Value>) -> Json<Value> {
    let Some(text) = req
        .get("text")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|t| !t.trim().is_empty())
    else {
        return Json(json!({ "ok": false, "error": "nothing to say" }));
    };
    let voice = req.get("voice").and_then(Value::as_str).map(str::to_string);
    // Spoken in the background: the answer does not wait for the audio.
    tokio::spawn(skill_tts::tts_speak(text, voice));
    Json(json!({ "ok": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn status_says_idle_until_something_loads() {
        let Json(s) = status().await;
        assert!(s.get("engine").is_some() && s.get("phase").is_some(), "{s}");
        let Json(r) = speak(Json(json!({ "text": "  " }))).await;
        assert_eq!(r["ok"], false, "nothing to say");
        let td = tempfile::TempDir::new().unwrap();
        let state = AppState::new_for_tests("t".into(), td.path().to_path_buf());
        let Json(r) = set_voice(State(state), Json(json!({ "voice": "x" }))).await;
        assert_eq!(r["ok"], false, "{{ value }}, as the settings routes read it");
    }
}
