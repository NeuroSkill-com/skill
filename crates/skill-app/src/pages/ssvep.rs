// SPDX-License-Identifier: GPL-3.0-only
//! SSVEP / cVEP: select by looking. SSVEP targets flicker at different
//! frequencies; cVEP targets flash one binary code, each shifted by its own
//! lag. The daemon (`ssvep.rs`) records the EEG and says which target is
//! looked at (`SsvepScores`, `SsvepSelect`), turning pages and typing as the
//! layout says; this screen draws the stimulus. A port of src/routes/ssvep;
//! its layout editor is still the Tauri app's.
//!
//! The flicker is drawn every frame without rebuilding the page: the
//! targets are tagged ([`TARGET`] in their description), and the shell sets
//! their brightness from [`brightness`] before each frame while a run is
//! drawing ([`State::animating`]).

use serde_json::{Value, json};
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{button, hstack, inset_group, text, title_bar};
use threers::ui::{NodeId, Role, Semantics, Ui};

use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::{t, tf};
use crate::pages::Action;
use crate::widgets::{self, El, act, choices_el, setting_el, small_el};

/// The description that marks a stimulus target; its index follows.
pub const TARGET: &str = "ssvep-target:";
const T_LAYOUTS: &str = "ssvep.layouts";
const T_STATUS: &str = "ssvep.status";

#[derive(Debug, Default)]
pub struct State {
    pub layouts: Option<Value>,
    pub layout: Option<String>,
    /// The run, as the daemon last said (`SsvepRun`).
    pub run: Option<Value>,
    pub scores: Option<Value>,
    pub error: Option<String>,
    /// The waveform chosen for the next run (`sine` / `square`); the
    /// layout's paradigm's own when none.
    pub waveform: Option<&'static str>,
    /// cVEP: the run whose code is being drawn, and when drawing began (unix ms).
    cvep_t0: Option<(u64, f64)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Layout(String),
    Waveform(&'static str),
    Start,
    Stop,
    Pause(bool),
}

pub fn on_enter() -> Vec<Request> {
    vec![
        Request::get("/v1/ssvep/layouts", T_LAYOUTS),
        Request::get("/v1/ssvep/status", T_STATUS),
    ]
}

fn post(path: &str, body: Value) -> Request {
    Request::post(path, body).then(vec![Fetch::get("/v1/ssvep/status", T_STATUS)])
}

/// A target's brightness (0–1) at `now_ms` (unix ms) in `run`; `None` while
/// nothing is drawn (baseline, paused). SSVEP: the target's frequency, as a
/// sine or a square wave. cVEP: the code's bit at the target's lag, from
/// `t0_ms`: fully on or off (square), or eased from the bit before with a
/// raised cosine (sine).
pub fn brightness(run: &Value, i: usize, now_ms: f64, t0_ms: f64) -> Option<f32> {
    use std::f64::consts::PI;
    let phase = run["phase"].as_str().unwrap_or("");
    if phase != "running" && phase != "calibration" {
        return None;
    }
    let cvep = run["paradigm"] == "cvep";
    // A run that names none: each paradigm's own (SSVEP sine, cVEP square).
    let sine = run["waveform"].as_str().map_or(!cvep, |w| w == "sine");
    if cvep {
        let code: Vec<u64> = run["code"].as_array()?.iter().filter_map(Value::as_u64).collect();
        if code.is_empty() {
            return None;
        }
        let rate = run["bit_rate_hz"].as_f64().unwrap_or(60.0);
        let at = (now_ms - t0_ms) / 1000.0 * rate;
        let lag = if phase == "calibration" {
            0
        } else {
            run["lags"][i].as_i64().unwrap_or(0)
        };
        let n = code.len() as i64;
        let bit = |k: i64| code[((k - lag) % n + n) as usize % n as usize] as f64;
        let k = at.floor() as i64;
        let now = bit(k);
        if !sine {
            return Some(now as f32);
        }
        let before = bit(k - 1);
        let ease = 0.5 * (1.0 - (PI * (at - k as f64)).cos());
        return Some((before + (now - before) * ease) as f32);
    }
    let f = run["frequencies"][i].as_f64()?;
    let wave = (2.0 * PI * f * now_ms / 1000.0).sin();
    Some(if sine {
        0.5 * (1.0 + wave)
    } else if wave >= 0.0 {
        1.0
    } else {
        0.0
    } as f32)
}

impl State {
    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        match msg {
            Msg::Layout(id) => {
                self.layout = Some(id);
                vec![]
            }
            Msg::Waveform(w) => {
                self.waveform = Some(w);
                vec![]
            }
            Msg::Start => {
                self.error = None;
                self.cvep_t0 = None;
                let mut body = json!({});
                if let Some(id) = &self.layout {
                    body["layoutId"] = json!(id);
                }
                if let Some(w) = self.waveform {
                    body["waveform"] = json!(w);
                }
                vec![post("/v1/ssvep/start", body)]
            }
            Msg::Stop => vec![post("/v1/ssvep/stop", json!({}))],
            Msg::Pause(paused) => vec![post("/v1/ssvep/pause", json!({ "paused": paused }))],
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched], error: Option<&str>) {
        for f in fetched {
            match f {
                Fetched::Json { tag: T_LAYOUTS, value } => {
                    if self.layout.is_none() {
                        self.layout = value["layouts"][0]["id"].as_str().map(str::to_string);
                    }
                    self.layouts = Some(value.clone());
                }
                Fetched::Json { tag: T_STATUS, value } => {
                    self.run = value.get("run").filter(|r| r.is_object()).cloned();
                }
                _ => {}
            }
        }
        // The daemon's words, without the route they came from.
        if let Some(e) = error.filter(|e| e.contains("/v1/ssvep")) {
            self.error = Some(e.split_once(": ").map_or(e, |(_, why)| why).to_string());
        }
    }

    /// One of the daemon's events.
    pub fn event(&mut self, e: &skill_daemon_common::EventEnvelope) {
        match e.r#type.as_str() {
            "SsvepState" => {
                self.run = e.payload.get("run").filter(|r| r.is_object()).cloned();
                if let Some(err) = e.payload["error"].as_str() {
                    self.error = Some(err.to_string());
                }
                if self.run.is_none() {
                    self.scores = None;
                }
            }
            "SsvepScores" => self.scores = Some(e.payload.clone()),
            _ => {}
        }
    }

    /// Whether a run is drawing its stimulus: the app then draws every frame.
    pub fn animating(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|r| matches!(r["phase"].as_str(), Some("running" | "calibration")))
    }

    /// Each target's brightness at `now_ms`; for cVEP the first frame of a
    /// run's code is reported to the daemon (returned), as the web page does.
    pub fn frame(&mut self, now_ms: f64, targets: usize) -> (Vec<Option<f32>>, Vec<Request>) {
        let Some(run) = &self.run else {
            return (vec![None; targets], vec![]);
        };
        let mut out = vec![];
        let mut t0 = now_ms;
        if run["paradigm"] == "cvep" && self.animating() {
            let id = run["run_id"].as_u64().unwrap_or(0);
            match self.cvep_t0 {
                Some((rid, at)) if rid == id => t0 = at,
                _ => {
                    self.cvep_t0 = Some((id, now_ms));
                    out.push(Request::post(
                        "/v1/ssvep/stimulus",
                        json!({ "runId": id, "t0UnixMs": now_ms }),
                    ));
                }
            }
        } else if !self.animating() {
            // A resume is a new stimulus: reported again.
            self.cvep_t0 = None;
        }
        let run = self.run.as_ref().expect("checked");
        ((0..targets).map(|i| brightness(run, i, now_ms, t0)).collect(), out)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub layouts: Option<Value>,
    pub layout: Option<String>,
    /// The run without what changes every moment, so it redraws on a change
    /// of phase, page or text, not on every score.
    pub run: Option<Value>,
    pub leader: Option<i64>,
    pub error: Option<String>,
    pub waveform: Option<&'static str>,
    /// An EEG device is streaming: a run can start.
    pub streaming: bool,
}

pub fn model(s: &State, streaming: bool) -> Model {
    Model {
        streaming,
        layouts: s.layouts.clone(),
        layout: s.layout.clone(),
        run: s.run.clone(),
        leader: s.scores.as_ref().and_then(|v| v["leader"].as_i64()),
        error: s.error.clone(),
        waveform: s.waveform,
    }
}

fn msg(m: Msg) -> Action {
    Action::Ssvep(m)
}

pub fn view(m: &Model) -> Vec<El> {
    let mut els = vec![title_bar(crate::pages::Route::Ssvep.title(), "", [])];
    if let Some(e) = &m.error {
        els.push(widgets::error_el(e.as_str()));
    }
    match &m.run {
        Some(run) => els.extend(running(run, m.leader)),
        None => els.extend(choose(m)),
    }
    els
}

fn choose(m: &Model) -> Vec<El> {
    let Some(layouts) = m.layouts.as_ref().and_then(|l| l["layouts"].as_array()) else {
        return vec![widgets::loading_el()];
    };
    let mut c: Vec<El> = layouts
        .iter()
        .map(|l| {
            let id = l["id"].as_str().unwrap_or("").to_string();
            let on = m.layout.as_deref() == Some(&id);
            let name = l["name"].as_str().unwrap_or("").to_string();
            let targets: Vec<&str> = l["pages"][0]["targets"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x["label"].as_str())
                .collect();
            widgets::choice(
                hstack(
                    widgets::Space::M,
                    [
                        text(name.clone()).bold().css("width: 180px; flex-shrink: 0"),
                        text(if l["paradigm"] == "cvep" { "cVEP" } else { "SSVEP" })
                            .css("font-size: 11px; width: 50px; flex-shrink: 0")
                            .modify(widgets::accent_text),
                        small_el(targets.join("  ")).fill_width(),
                    ],
                ),
                name,
                on,
                Some(msg(Msg::Layout(id))),
            )
        })
        .collect();
    // The waveform: chosen, or the chosen layout's paradigm's own.
    let cvep = layouts
        .iter()
        .find(|l| m.layout.as_deref() == l["id"].as_str())
        .is_some_and(|l| l["paradigm"] == "cvep");
    let now = m.waveform.unwrap_or(if cvep { "square" } else { "sine" });
    let shapes = [("sine", "app.ssvep.sine"), ("square", "app.ssvep.square")];
    c.push(setting_el(
        &t("app.ssvep.waveform"),
        None,
        &t("app.ssvep.waveformDesc"),
        choices_el(
            shapes.iter().map(|(w, k)| (t(k), msg(Msg::Waveform(w)))).collect(),
            shapes.iter().position(|(w, _)| *w == now),
        ),
    ));
    // A run needs EEG: say so before Start, not after.
    if !m.streaming {
        c.push(widgets::connect_el(t("ssvep.noDevice")));
    }
    c.push(
        button(t("ssvep.start"), act(msg(Msg::Start)))
            .button_style(ButtonKind::Primary)
            .disabled(!m.streaming),
    );
    vec![inset_group(t("ssvep.layout"), c)]
}

fn running(run: &Value, leader: Option<i64>) -> Vec<El> {
    let phase = run["phase"].as_str().unwrap_or("");
    let line = match phase {
        "baseline" => tf("ssvep.baselineBody", &[("s", &run["baseline_s"].to_string())]),
        "calibration" => t("ssvep.calibrationTitle"),
        "paused" => t("ssvep.phase.paused"),
        _ => tf("ssvep.selections", &[("n", &run["selections"].to_string())]),
    };
    let paused = phase == "paused";
    let mut els = vec![
        hstack(
            widgets::Space::M,
            [
                text(line).foreground(Token::SecondaryText).fill_width(),
                button(
                    t(if paused { "ssvep.resume" } else { "ssvep.pause" }),
                    act(msg(Msg::Pause(!paused))),
                ),
                button(t("ssvep.stop"), act(msg(Msg::Stop))).button_style(ButtonKind::Plain),
            ],
        )
        .fill_width(),
    ];
    if let Some(said) = run["text"].as_str().filter(|t| !t.is_empty()) {
        els.push(text(said).css("font-size: 22px; font-family: monospace"));
    }
    // ── The targets ──────────────────────────────────────────────────────
    let page = run["page"].as_u64().unwrap_or(0) as usize;
    let targets = run["layout"]["pages"][page]["targets"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let shown = if phase == "calibration" { 1 } else { targets.len() };
    let cells = targets.iter().take(shown).enumerate().map(|(i, target)| {
        let label = target["label"].as_str().unwrap_or("");
        El::div("display: flex; align-items: center; justify-content: center; width: 160px; height: 160px; border-radius: 12px")
            .child(text(label).css("font-size: 24px").bold().foreground(Token::Accent))
            .semantics(Semantics::new(Role::Image).label(label).description(format!("{TARGET}{i}")))
            // The one the decoder leans to, outlined.
            .when(leader == Some(i as i64), |e| e.border(Token::Accent, 3.0))
    });
    els.push(
        hstack(24.0, cells)
            .css("flex-wrap: wrap; justify-content: center; padding: 24px 0")
            .fill_width(),
    );
    els
}

/// The stimulus targets on screen, in order: (index, node).
pub fn targets(ui: &Ui, root: NodeId) -> Vec<(usize, NodeId)> {
    fn walk(ui: &Ui, id: NodeId, out: &mut Vec<(usize, NodeId)>) {
        if let Some(i) = ui
            .semantics(id)
            .and_then(|s| s.description.as_deref())
            .and_then(|d| d.strip_prefix(TARGET))
            .and_then(|i| i.parse().ok())
        {
            out.push((i, id));
        }
        for &c in ui.children(id) {
            walk(ui, c, out);
        }
    }
    let mut out = vec![];
    walk(ui, root, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssvep_flickers_at_each_targets_frequency() {
        let run = json!({ "phase": "running", "paradigm": "ssvep", "frequencies": [10.0, 12.0] });
        // 10 Hz: a quarter period (25 ms) in, the sine is at its top.
        assert!((brightness(&run, 0, 25.0, 0.0).unwrap() - 1.0).abs() < 1e-4);
        assert!((brightness(&run, 0, 75.0, 0.0).unwrap()).abs() < 1e-4);
        assert!(
            brightness(&json!({ "phase": "baseline" }), 0, 0.0, 0.0).is_none(),
            "nothing in the baseline"
        );
    }

    /// A square SSVEP is fully on for the sine's top half, off for its
    /// bottom; a sine cVEP eases from the bit before to its own.
    #[test]
    fn the_waveform_shapes_both_paradigms() {
        let square = json!({ "phase": "running", "paradigm": "ssvep", "frequencies": [10.0], "waveform": "square" });
        assert_eq!(brightness(&square, 0, 10.0, 0.0), Some(1.0), "rising");
        assert_eq!(brightness(&square, 0, 60.0, 0.0), Some(0.0), "falling");
        let cvep = |w: &str| json!({ "phase": "running", "paradigm": "cvep", "code": [0, 1], "bit_rate_hz": 1.0, "lags": [0], "waveform": w });
        // Bit 1 (on) after bit 0 (off): half-way in, half lit; at its end, lit.
        let half = brightness(&cvep("sine"), 0, 1500.0, 0.0).unwrap();
        assert!((half - 0.5).abs() < 1e-4, "{half}");
        assert!(brightness(&cvep("sine"), 0, 1999.0, 0.0).unwrap() > 0.99);
        assert!(
            brightness(&cvep("sine"), 0, 1001.0, 0.0).unwrap() < 0.01,
            "from the bit before"
        );
        assert_eq!(
            brightness(&cvep("square"), 0, 1001.0, 0.0),
            Some(1.0),
            "square: at once"
        );
    }

    /// The waveform chosen goes with the run; none, the daemon's default.
    #[test]
    fn the_chosen_waveform_starts_the_run() {
        let mut s = State::default();
        let sent = s.update(Msg::Start);
        assert!(matches!(&sent[..], [Request::Call { body, .. }] if body.get("waveform").is_none()));
        s.update(Msg::Waveform("square"));
        let sent = s.update(Msg::Start);
        assert!(matches!(&sent[..], [Request::Call { body, .. }] if body["waveform"] == "square"));
    }

    #[test]
    fn cvep_shows_the_code_at_each_lag_and_reports_its_start_once() {
        let mut s = State {
            run: Some(json!({
                "run_id": 7, "phase": "running", "paradigm": "cvep",
                "code": [1, 0, 0, 1], "bit_rate_hz": 1.0, "lags": [0, 1],
            })),
            ..State::default()
        };
        let (b, sent) = s.frame(1000.0, 2);
        assert_eq!(b, [Some(1.0), Some(1.0)], "bit 0 = 1; lag 1 reads bit 3 = 1");
        assert!(
            matches!(&sent[..], [Request::Call { path, body, .. }] if path == "/v1/ssvep/stimulus" && body["runId"] == 7)
        );
        let (b, sent) = s.frame(2000.0, 2);
        assert_eq!(
            b,
            [Some(0.0), Some(1.0)],
            "a second on: bit 1 = 0; lag 1 reads bit 0 = 1"
        );
        assert!(sent.is_empty(), "reported once per run");
    }
}
