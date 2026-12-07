// SPDX-License-Identifier: GPL-3.0-only
//! Calibration: run a calibration profile — its actions in turn with a
//! break between, for its rounds — while the daemon records and labels each
//! stretch. The daemon runs it (`/v1/calibration/session/*`) and says where
//! it is through its events (`calibration-phase`); the lines it wants spoken
//! (`calibration-tts`) are spoken by its own voice, which the shell asks for.
//! A port of src/routes/calibration. Profiles are made in Settings →
//! Calibration.

use serde_json::{Value, json};
use skill_daemon_common::EventEnvelope;
use threers::ui::components::ButtonKind;
use threers::ui::view::{HorizontalAlignment, button, hstack, inset_group, text, title_bar, vstack};
use threers::ui::{Role, Semantics};

use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::{t, tf};
use crate::pages::{Action, Route};
use crate::widgets::{self, El, act, muted_el};

const T_PROFILES: &str = "calrun.profiles";
const T_ACTIVE: &str = "calrun.active";
const T_STATUS: &str = "calrun.status";
const T_STARTED: &str = "calrun.started";

#[derive(Debug, Default)]
pub struct State {
    pub profiles: Option<Vec<Value>>,
    pub active: String,
    /// Where the session is, as the daemon last said.
    pub phase: Option<Value>,
    pub error: Option<String>,
    /// Asked to start, and nothing heard of it yet.
    pub starting: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Select(String),
    Start,
    Cancel,
}

fn reads() -> Vec<Fetch> {
    vec![
        Fetch::get("/v1/calibration/profiles", T_PROFILES),
        Fetch::get("/v1/calibration/active-profile", T_ACTIVE),
        Fetch::get("/v1/calibration/session/status", T_STATUS),
    ]
}

pub fn on_enter() -> Vec<Request> {
    reads().into_iter().map(Request::Fetch).collect()
}

fn post(path: &str, body: Value, tag: Option<&'static str>) -> Request {
    Request::post(path, body)
        .tagged(tag)
        .then(vec![Fetch::get("/v1/calibration/session/status", T_STATUS)])
}

fn running(phase: Option<&Value>) -> bool {
    phase.is_some_and(|p| p["running"] == true)
}

impl State {
    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        match msg {
            Msg::Select(id) => {
                if running(self.phase.as_ref()) {
                    return vec![];
                }
                self.active = id.clone();
                vec![post("/v1/calibration/active", json!({ "id": id }), None)]
            }
            Msg::Start => {
                if self.starting || running(self.phase.as_ref()) || self.active.is_empty() {
                    return vec![];
                }
                self.error = None;
                self.starting = true;
                vec![post(
                    "/v1/calibration/session/start",
                    json!({ "profile_id": self.active }),
                    Some(T_STARTED),
                )]
            }
            Msg::Cancel => {
                self.starting = false;
                vec![post("/v1/calibration/session/cancel", json!({}), None)]
            }
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched]) {
        for f in fetched {
            match f {
                Fetched::Json { tag: T_PROFILES, value } => self.profiles = value.as_array().cloned(),
                Fetched::Json { tag: T_ACTIVE, value } => {
                    self.active = value["id"].as_str().unwrap_or("").to_string();
                }
                Fetched::Json { tag: T_STATUS, value } => self.phase = Some(value.clone()),
                Fetched::Called {
                    tag: T_STARTED,
                    response,
                } if response["ok"] == false => {
                    self.starting = false;
                    self.error = response["error"].as_str().map(str::to_string);
                }
                _ => {}
            }
        }
    }

    /// A daemon event; returns what it calls for (reading the profiles again
    /// once a session ends: one is now calibrated).
    pub fn event(&mut self, e: &EventEnvelope) -> Vec<Request> {
        match e.r#type.as_str() {
            "calibration-phase" => {
                let was = running(self.phase.as_ref());
                self.phase = Some(e.payload.clone());
                self.starting = false;
                if was && !running(self.phase.as_ref()) {
                    return vec![Request::Fetch(Fetch::get("/v1/calibration/profiles", T_PROFILES))];
                }
                vec![]
            }
            "calibration-cancelled" | "calibration-completed" => {
                self.starting = false;
                reads().into_iter().map(Request::Fetch).collect()
            }
            _ => vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub profiles: Option<Vec<Value>>,
    pub active: String,
    pub phase: Option<Value>,
    pub error: Option<String>,
    /// Asked to start; it is announced before its first countdown.
    pub starting: bool,
    /// A device is streaming (calibration records from it).
    pub streaming: bool,
}

pub fn model(s: &State, streaming: bool) -> Model {
    Model {
        profiles: s.profiles.clone(),
        active: s.active.clone(),
        phase: s.phase.clone(),
        error: s.error.clone(),
        starting: s.starting,
        streaming,
    }
}

fn msg(m: Msg) -> Action {
    Action::CalibrationRun(m)
}

pub fn view(m: &Model) -> Vec<El> {
    let mut els = vec![title_bar(Route::Calibration.title(), "", [])];
    let Some(profiles) = &m.profiles else {
        els.push(widgets::loading_el());
        return els;
    };
    let profile = profiles
        .iter()
        .find(|p| p["id"] == m.active.as_str())
        .or(profiles.first());
    let labels_of = |p: &Value| -> Vec<String> {
        p["actions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| a["label"].as_str().map(str::to_string))
            .collect()
    };

    // ── The session as it runs ───────────────────────────────────────────
    if let (true, Some(phase), Some(p)) = (running(m.phase.as_ref()), &m.phase, profile) {
        let headline = match phase["kind"].as_str().unwrap_or("") {
            "action" => labels_of(p)
                .get(phase["action_index"].as_u64().unwrap_or(0) as usize)
                .cloned()
                .unwrap_or_default(),
            "break" => t("calibration.breakLabel"),
            _ => t("calibration.ready"),
        };
        let countdown = phase["countdown"].as_u64().unwrap_or(0);
        let total = phase["total_secs"].as_u64().unwrap_or(0).max(1);
        let loops = p["loop_count"].as_u64().unwrap_or(1);
        els.push(
            inset_group(
                "",
                [vstack(
                    widgets::Space::M,
                    [
                        text(headline).css("font-size: 28px").bold(),
                        threers::ui::view::gauge(
                            countdown as f32 / total as f32,
                            t("calibration.title"),
                            format!("{countdown}s"),
                            180.0,
                        ),
                        muted_el(format!(
                            "{} · {}/{loops}",
                            phase["profile_name"].as_str().unwrap_or(""),
                            phase["loop_number"].as_u64().unwrap_or(1)
                        )),
                        button(t("common.cancel"), act(msg(Msg::Cancel))),
                    ],
                )
                .fill_width()],
            )
            .semantics(Semantics::new(Role::Status).live()),
        );
        return els;
    }
    if m.starting && m.error.is_none() {
        els.push(
            inset_group(
                "",
                [
                    text(t("calibration.ready")).css("font-size: 28px").bold(),
                    muted_el(profile.and_then(|p| p["name"].as_str()).unwrap_or("").to_string()),
                    button(t("common.cancel"), act(msg(Msg::Cancel))),
                ],
            )
            .semantics(Semantics::new(Role::Status).live()),
        );
        return els;
    }
    if let Some(e) = &m.error {
        els.push(widgets::error_el(e.as_str()));
    }
    if !m.streaming {
        els.push(widgets::connect_el(t("onboarding.fitNeedsBt")));
    }

    // ── Which profile ────────────────────────────────────────────────────
    let mut c: Vec<El> = profiles
        .iter()
        .map(|p| {
            let id = p["id"].as_str().unwrap_or("").to_string();
            let on = id == m.active;
            let name = p["name"].as_str().unwrap_or("").to_string();
            vstack(
                widgets::Space::XXS,
                [
                    text(name.clone()).bold(),
                    muted_el(format!(
                        "{} · {}",
                        labels_of(p).join(" → "),
                        tf("settings.nLoops", &[("n", &p["loop_count"].to_string())])
                    )),
                ],
            )
            .alignment(HorizontalAlignment::Leading)
            .modify(|e| widgets::choice(e, name, on, Some(msg(Msg::Select(id.clone())))))
        })
        .collect();
    c.push(hstack(
        widgets::Space::S,
        [
            button(t("calibration.startCalibration"), act(msg(Msg::Start)))
                .button_style(ButtonKind::Primary)
                .disabled(!m.streaming || profile.is_none()),
            button(t("calibration.editProfile"), act(Action::Navigate(Route::Settings)))
                .button_style(ButtonKind::Plain),
        ],
    ));
    els.push(inset_group(t("calibration.profiles"), c));
    els
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phase(running: bool) -> EventEnvelope {
        EventEnvelope {
            r#type: "calibration-phase".into(),
            ts_unix_ms: 0,
            correlation_id: None,
            payload: json!({ "kind": "action", "running": running, "countdown": 5, "total_secs": 10 }),
        }
    }

    #[test]
    fn a_run_starts_with_the_chosen_profile_and_follows_the_daemon() {
        let mut s = State::default();
        assert!(s.update(Msg::Start).is_empty(), "no profile chosen yet");
        s.update(Msg::Select("p1".into()));
        let sent = s.update(Msg::Start);
        let [Request::Call { path, body, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(path, "/v1/calibration/session/start");
        assert_eq!(body["profile_id"], "p1");
        assert!(s.event(&phase(true)).is_empty());
        assert!(s.update(Msg::Start).is_empty(), "not twice at once");
        assert!(!s.starting, "its first countdown came");
        let mut waiting = State {
            active: s.active.clone(),
            ..State::default()
        };
        waiting.update(Msg::Start);
        assert!(waiting.starting);
        assert!(waiting.update(Msg::Start).is_empty(), "nor while it is announced");
        waiting.update(Msg::Cancel);
        assert!(!waiting.starting);
        assert!(
            s.update(Msg::Select("p2".into())).is_empty(),
            "not switched while running"
        );
        let after = s.event(&phase(false));
        assert!(
            matches!(&after[..], [Request::Fetch(Fetch::Json { tag: T_PROFILES, .. })]),
            "read again when it ends"
        );
    }
}
