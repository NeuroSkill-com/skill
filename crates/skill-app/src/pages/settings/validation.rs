// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Validation: when the app may ask the research questionnaires
//! (flow and quiet hours), and each channel — the Karolinska Sleepiness
//! Scale, NASA-TLX, the Psychomotor Vigilance Task, the EEG fatigue index —
//! on or off and how often; a Calibration Week preset; how many answers the
//! last week has. A port of ValidationTab.svelte over `/v1/validation/*`:
//! each change PATCHes the one field and the daemon answers the whole
//! config.

use std::time::Instant;

use serde_json::{Value, json};
use threers::ui::binding::Binding;
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{
    Edge, HorizontalAlignment, button, hstack, inset_group, live_text, slider, spacer, text, vstack,
};
use threers::ui::{Role, Semantics};

use super::pvt::{self, Feedback, Phase, Pvt};
use crate::shell::Shell;

use super::Msg as SettingsMsg;
use crate::daemon::{Fetched, Request};
use crate::i18n::{t, tf};
use crate::pages::Action;
use crate::widgets::{self, El, act, color, end_row_el, muted_el, number_el, row_el, setting_el, toggle_el, warn_el};

const CONFIG: &str = "/v1/validation/config";
const TAG: &str = "validation.config";
const RESULTS_TAG: &str = "validation.results";
const WEEK: i64 = 7 * 86_400;

/// Calibration Week: every channel on, asking often, for a week.
fn calibration_week() -> Value {
    json!({
        "kss": { "enabled": true, "max_per_day": 8, "min_interval_min": 60, "trigger_random": true, "random_weight": 0.5 },
        "tlx": { "enabled": true, "max_per_day": 6, "min_task_min": 20, "end_of_day": true },
        "pvt": { "enabled": true, "weekly_reminder": true },
        "eeg_fatigue": { "enabled": true },
    })
}

#[derive(Debug, Default)]
pub struct State {
    pub config: Option<Value>,
    pub kss_this_week: usize,
    /// The reaction-time task, while its panel is open.
    pub pvt: Option<Pvt>,
    /// The workload form's six scales (0–100), while it is open.
    pub tlx: Option<[f32; 6]>,
}

/// NASA-TLX's scales: the daemon's name, the label's key, and whether high
/// is good (performance).
pub const TLX: [(&str, &str, bool); 6] = [
    ("mental", "validation.tlx.mental", false),
    ("physical", "validation.tlx.physical", false),
    ("temporal", "validation.tlx.temporal", false),
    ("performance", "validation.tlx.performance", true),
    ("effort", "validation.tlx.effort", false),
    ("frustration", "validation.tlx.frustration", false),
];

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    /// A field of the config, as a patch (`{ "kss": { "enabled": true } }`).
    Patch(Value),
    CalibrationWeek,
    PvtOpen,
    PvtStart,
    /// A click on the task, or a key.
    PvtRespond,
    PvtClose,
    TlxOpen,
    TlxSubmit,
    TlxClose,
}

pub fn on_enter() -> Vec<Request> {
    let since = chrono::Utc::now().timestamp() - WEEK;
    vec![
        Request::get(CONFIG, TAG),
        Request::get(format!("/v1/validation/results?since={since}"), RESULTS_TAG),
    ]
}

/// `patch` laid over `config`, objects merged field by field.
fn merge(config: &mut Value, patch: &Value) {
    match (config, patch) {
        (Value::Object(c), Value::Object(p)) => {
            for (k, v) in p {
                merge(c.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (c, p) => *c = p.clone(),
    }
}

impl State {
    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        let now = Instant::now();
        let patch = match msg {
            Msg::Patch(p) => p,
            Msg::CalibrationWeek => calibration_week(),
            Msg::PvtOpen => {
                self.pvt = Some(Pvt::default());
                return vec![];
            }
            Msg::PvtStart => {
                self.pvt.get_or_insert_default().start(now);
                return vec![];
            }
            Msg::PvtRespond => {
                if let Some(p) = &mut self.pvt {
                    p.respond(now);
                }
                return vec![];
            }
            Msg::PvtClose => {
                self.pvt = None;
                return vec![];
            }
            Msg::TlxOpen => {
                self.tlx = Some([50.0; 6]);
                return vec![];
            }
            Msg::TlxClose => {
                self.tlx = None;
                return vec![];
            }
            Msg::TlxSubmit => {
                let Some(scales) = self.tlx.take() else {
                    return vec![];
                };
                let mut body = json!({ "task_kind": "manual", "task_duration_secs": null, "surface": "native", "prompt_id": null });
                for ((name, _, _), v) in TLX.iter().zip(scales) {
                    body[*name] = json!(v.round() as i64);
                }
                return vec![Request::post("/v1/validation/tlx", body)];
            }
        };
        // Shown at once; the daemon's answer (the config as it took it) follows.
        if let Some(c) = &mut self.config {
            merge(c, &patch);
        }
        vec![Request::patch(CONFIG, patch).tagged(TAG)]
    }

    /// While the task runs: a dot, the clock, the end.
    pub fn deadline(&self, now: Instant) -> Option<Instant> {
        self.pvt.as_ref().and_then(|p| p.deadline(now))
    }

    pub fn tick(&mut self, now: Instant) -> Vec<Request> {
        self.pvt.as_mut().and_then(|p| p.tick(now)).into_iter().collect()
    }

    /// Keys go to the task while it runs.
    pub fn pvt_running(&self) -> bool {
        self.pvt.as_ref().is_some_and(Pvt::running)
    }

    pub fn receive(&mut self, fetched: &[Fetched]) {
        for f in fetched {
            match f {
                Fetched::Json { tag: TAG, value }
                | Fetched::Called {
                    tag: TAG,
                    response: value,
                } => {
                    if value.is_object() {
                        self.config = Some(value.clone());
                    }
                }
                Fetched::Json {
                    tag: RESULTS_TAG,
                    value,
                } => self.kss_this_week = value["kss"].as_array().map_or(0, Vec::len),
                _ => {}
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub config: Option<Value>,
    pub kss_this_week: usize,
    pub fatigue: Option<f64>,
    pub pvt: Option<PvtModel>,
    /// The form is open (its values live in the shell, under the sliders).
    pub tlx: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PvtModel {
    pub phase: Phase,
    pub feedback: Feedback,
    pub dot: bool,
    pub elapsed_secs: u64,
    pub result: Option<(pvt::Stats, usize)>,
}

/// `fatigue`: `/v1/validation/fatigue-index`, polled while the tab shows.
pub fn model(s: &State, fatigue: Option<&Value>) -> Model {
    Model {
        config: s.config.clone(),
        kss_this_week: s.kss_this_week,
        fatigue: fatigue.and_then(|f| f["fatigue_idx"].as_f64()),
        pvt: s.pvt.as_ref().map(|p| PvtModel {
            phase: p.phase,
            feedback: p.feedback,
            dot: p.dot(),
            elapsed_secs: p.elapsed(Instant::now()).as_secs(),
            result: p.result.clone(),
        }),
        tlx: s.tlx.is_some(),
    }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Validation(m))
}

/// The value at `at` (`["kss", "enabled"]`).
fn get<'a>(cfg: &'a Value, at: &[&str]) -> &'a Value {
    at.iter().fold(cfg, |v, k| &v[*k])
}

/// `{ "kss": { "enabled": value } }` for `["kss", "enabled"]`.
fn patch(at: &[&str], value: Value) -> Action {
    let body = at.iter().rev().fold(value, |v, k| json!({ *k: v }));
    msg(Msg::Patch(body))
}

/// A switch for the field at `at`.
fn switch(cfg: &Value, at: &[&str], key: &str, desc: Option<&str>) -> El {
    let on = get(cfg, at) == true;
    toggle_el(&t(key), &desc.map(t).unwrap_or_default(), on, patch(at, json!(!on)))
}

/// A whole number for the field at `at`, between `min` and `max`.
fn whole(cfg: &Value, at: &[&str], key: &str, range: (i64, i64, i64)) -> El {
    whole_as(cfg, at, key, range, |v| v.to_string())
}

/// An hour of the day: `09:00`.
fn hour(cfg: &Value, at: &[&str], key: &str) -> El {
    whole_as(cfg, at, key, (1, 0, 23), |v| format!("{v:02}:00"))
}

fn whole_as(cfg: &Value, at: &[&str], key: &str, (step, min, max): (i64, i64, i64), show: fn(i64) -> String) -> El {
    let v = get(cfg, at).as_i64().unwrap_or(min);
    let at: Vec<String> = at.iter().map(|s| s.to_string()).collect();
    setting_el(
        &t(key),
        None,
        "",
        number_el(v, &show(v), (step, min, max), move |n| {
            let at: Vec<&str> = at.iter().map(String::as_str).collect();
            patch(&at, json!(n))
        }),
    )
}

pub fn view(m: &Model) -> Vec<El> {
    if let Some(p) = &m.pvt {
        vec![pvt_panel(p)]
    } else if m.tlx {
        vec![tlx_form()]
    } else {
        settings(m)
    }
}

/// The settings: when to ask, each questionnaire and task, the EEG
/// estimate, the calibration week, what was answered.
fn settings(m: &Model) -> Vec<El> {
    let mut els = vec![inset_group(
        t("validation.title"),
        [warn_el(t("validation.disclaimer"))],
    )];
    let Some(cfg) = &m.config else {
        els.push(widgets::loading_el());
        return els;
    };
    els.push(inset_group(
        t("validation.master.title"),
        [
            switch(
                cfg,
                &["respect_flow"],
                "validation.master.respectFlow",
                Some("validation.master.respectFlowDesc"),
            ),
            hour(cfg, &["quiet_before_hour"], "validation.master.quietBefore"),
            hour(cfg, &["quiet_after_hour"], "validation.master.quietAfter"),
            muted_el(t("validation.master.quietDesc")),
        ],
    ));

    let mut c = vec![
        muted_el(t("validation.kss.desc")),
        switch(cfg, &["kss", "enabled"], "validation.kss.enabled", None),
    ];
    if cfg["kss"]["enabled"] == true {
        c.push(whole(
            cfg,
            &["kss", "max_per_day"],
            "validation.kss.maxPerDay",
            (1, 1, 20),
        ));
        c.push(whole(
            cfg,
            &["kss", "min_interval_min"],
            "validation.kss.minInterval",
            (5, 5, 600),
        ));
        c.push(switch(
            cfg,
            &["kss", "trigger_break_coach"],
            "validation.kss.triggerBreakCoach",
            None,
        ));
        c.push(switch(
            cfg,
            &["kss", "trigger_random"],
            "validation.kss.triggerRandom",
            Some("validation.kss.triggerRandomDesc"),
        ));
        if cfg["kss"]["trigger_random"] == true {
            // 0–1 in steps of 0.05, as hundredths.
            let w = (cfg["kss"]["random_weight"].as_f64().unwrap_or(0.0) * 100.0).round() as i64;
            c.push(setting_el(
                &t("validation.kss.randomWeight"),
                None,
                "",
                number_el(w, &crate::format::decimal(w as f64 / 100.0, 2), (5, 0, 100), |n| {
                    patch(&["kss", "random_weight"], json!(n as f64 / 100.0))
                }),
            ));
        }
    }
    els.push(inset_group(t("validation.kss.title"), c));

    let mut c = vec![
        muted_el(t("validation.tlx.desc")),
        switch(cfg, &["tlx", "enabled"], "validation.tlx.enabled", None),
    ];
    if cfg["tlx"]["enabled"] == true {
        c.push(whole(
            cfg,
            &["tlx", "max_per_day"],
            "validation.tlx.maxPerDay",
            (1, 1, 10),
        ));
        c.push(whole(
            cfg,
            &["tlx", "min_task_min"],
            "validation.tlx.minTaskMin",
            (5, 5, 300),
        ));
        c.push(switch(cfg, &["tlx", "end_of_day"], "validation.tlx.endOfDay", None));
        c.push(button(t("validation.tlx.form.title"), act(msg(Msg::TlxOpen))));
    }
    els.push(inset_group(t("validation.tlx.title"), c));

    let mut c = vec![
        muted_el(t("validation.pvt.desc")),
        switch(cfg, &["pvt", "enabled"], "validation.pvt.enabled", None),
    ];
    if cfg["pvt"]["enabled"] == true {
        c.push(switch(
            cfg,
            &["pvt", "weekly_reminder"],
            "validation.pvt.weeklyReminder",
            None,
        ));
    }
    c.push(button(t("validation.pvt.runNow"), act(msg(Msg::PvtOpen))));
    els.push(inset_group(t("validation.pvt.title"), c));

    let mut c = vec![
        muted_el(t("validation.eeg.desc")),
        switch(cfg, &["eeg_fatigue", "enabled"], "validation.eeg.enabled", None),
    ];
    if cfg["eeg_fatigue"]["enabled"] == true {
        c.push(whole(
            cfg,
            &["eeg_fatigue", "window_secs"],
            "validation.eeg.windowSecs",
            (5, 5, 300),
        ));
        let now = m
            .fatigue
            .map_or_else(|| t("validation.eeg.noHeadset"), |f| crate::format::decimal(f, 2));
        c.push(row_el(&t("validation.eeg.current"), &now));
    }
    els.push(inset_group(t("validation.eeg.title"), c));

    els.push(inset_group(
        t("validation.calibrationWeek.title"),
        [
            muted_el(t("validation.calibrationWeek.desc")),
            button(t("validation.calibrationWeek.start"), act(msg(Msg::CalibrationWeek)))
                .button_style(ButtonKind::Primary),
        ],
    ));
    let results = if m.kss_this_week > 0 {
        tf("validation.results.kssCount", &[("0", &m.kss_this_week.to_string())])
    } else {
        t("validation.results.empty")
    };
    els.push(inset_group(t("validation.results.title"), [muted_el(results)]));
    els
}

/// The task: its intro, the run (a field to click, the dot in it), the results.
fn pvt_panel(p: &PvtModel) -> El {
    let close = |kind| button(t("validation.pvt.task.cancel"), act(msg(Msg::PvtClose))).button_style(kind);
    let c = match p.phase {
        Phase::Intro => vec![
            muted_el(t("validation.pvt.task.intro")),
            hstack(
                widgets::Space::S,
                [
                    button(t("validation.pvt.task.start"), act(msg(Msg::PvtStart))).button_style(ButtonKind::Primary),
                    close(ButtonKind::Secondary),
                ],
            ),
        ],
        Phase::Running => {
            let (said, tone) = match p.feedback {
                Feedback::Go => (t("validation.pvt.task.go"), color::FOREGROUND()),
                Feedback::TooFast => (t("validation.pvt.task.tooFast"), color::WARN()),
                Feedback::None => (t("validation.pvt.task.wait"), color::MUTED()),
            };
            let dot = El::div("width: 64px; height: 64px; border-radius: 32px").fixed_color(
                "background",
                &widgets::css_rgba(if p.dot { color::BAD() } else { color::BACKGROUND() }),
            );
            vec![
                close(ButtonKind::Secondary),
                muted_el(tf(
                    "validation.pvt.task.elapsed",
                    &[
                        ("0", &p.elapsed_secs.to_string()),
                        ("1", &pvt::DURATION.as_secs().to_string()),
                    ],
                )),
                // The field to click when the dot shows.
                vstack(
                    widgets::Space::L,
                    [dot, text(said).fixed_color("color", &widgets::css_rgba(tone))],
                )
                .css("justify-content: center; height: 320px; border-radius: 12px; cursor: pointer")
                .background(Token::Background)
                .fill_width()
                .semantics(Semantics::new(Role::Button).label(t("validation.pvt.task.title")))
                .on_click(|s: &mut Shell, _| s.perform(msg(Msg::PvtRespond))),
            ]
        }
        Phase::Done => {
            let mut c = vec![];
            if let Some((s, false_starts)) = &p.result {
                let ms = |v: f64| format!("{v:.0} ms");
                c.push(row_el(&t("validation.pvt.task.meanRt"), &ms(s.mean_rt_ms)));
                c.push(row_el(&t("validation.pvt.task.medianRt"), &ms(s.median_rt_ms)));
                c.push(row_el(&t("validation.pvt.task.slowest10"), &ms(s.slowest10_rt_ms)));
                c.push(row_el(&t("validation.pvt.task.lapses"), &s.lapse_count.to_string()));
                c.push(row_el(&t("validation.pvt.task.falseStarts"), &false_starts.to_string()));
            }
            c.push(button(t("validation.pvt.task.close"), act(msg(Msg::PvtClose))).button_style(ButtonKind::Primary));
            c
        }
    };
    inset_group(t("validation.pvt.task.title"), c)
}

/// The workload form: six sliders, 0–100, each with its value beside it.
fn tlx_form() -> El {
    let mut c = vec![muted_el(t("validation.tlx.form.subtitle"))];
    for (i, (_, key, high_is_good)) in TLX.iter().enumerate() {
        let value = Binding::new(
            move |s: &Shell| s.settings.validation.tlx.map_or(50.0, |v| v[i]),
            move |s: &mut Shell, v| {
                if let Some(scales) = &mut s.settings.validation.tlx {
                    scales[i] = v;
                }
            },
        );
        let (lo, hi) = if *high_is_good {
            ("validation.tlx.failure", "validation.tlx.perfect")
        } else {
            ("validation.tlx.low", "validation.tlx.high")
        };
        c.push(
            vstack(
                widgets::Space::XS,
                [
                    hstack(
                        widgets::Space::S,
                        [
                            text(t(key)).bold().fill_width(),
                            // The number follows the slider without the page drawn again.
                            live_text(format!("tlx{i}"), move |s: &Shell| {
                                format!("{:.0}", s.settings.validation.tlx.map_or(50.0, |v| v[i]))
                            })
                            .css("font-family: monospace")
                            .foreground(Token::SecondaryText),
                        ],
                    )
                    .fill_width(),
                    muted_el(t(&format!("{key}Desc"))),
                    slider(t(key), value, 0.0..=100.0, 1.0),
                    hstack(widgets::Space::S, [muted_el(t(lo)), spacer(), muted_el(t(hi))])
                        .css("font-size: 11px")
                        .fill_width(),
                ],
            )
            .alignment(HorizontalAlignment::Leading)
            .fill_width()
            .padding_edges(Edge::Top, widgets::Space::S),
        );
    }
    c.push(end_row_el([
        button(t("common.cancel"), act(msg(Msg::TlxClose))),
        button(t("common.save"), act(msg(Msg::TlxSubmit))).button_style(ButtonKind::Primary),
    ]));
    inset_group(t("validation.tlx.form.title"), c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_patches_one_field_and_shows_at_once() {
        let mut s = State::default();
        s.receive(&[Fetched::Json {
            tag: TAG,
            value: json!({ "respect_flow": true, "kss": { "enabled": false, "max_per_day": 3 } }),
        }]);
        let sent = s.update(Msg::Patch(json!({ "kss": { "enabled": true } })));
        assert!(matches!(
            &sent[..],
            [Request::Call { method: crate::daemon::Method::Patch, path, body, .. }]
                if path == CONFIG && *body == json!({ "kss": { "enabled": true } })
        ));
        let c = s.config.as_ref().unwrap();
        assert_eq!(
            c["kss"],
            json!({ "enabled": true, "max_per_day": 3 }),
            "the rest of kss stays"
        );
        assert_eq!(c["respect_flow"], true);
    }

    #[test]
    fn the_workload_form_posts_each_scale_rounded() {
        let mut s = State::default();
        s.update(Msg::TlxOpen);
        s.tlx.as_mut().unwrap()[3] = 72.6;
        let sent = s.update(Msg::TlxSubmit);
        assert!(matches!(
            &sent[..],
            [Request::Call { path, body, .. }]
                if path == "/v1/validation/tlx" && body["performance"] == 73 && body["mental"] == 50
        ));
        assert!(s.tlx.is_none());
    }

    #[test]
    fn results_and_fatigue_are_read() {
        let mut s = State::default();
        s.receive(&[Fetched::Json {
            tag: RESULTS_TAG,
            value: json!({ "kss": [{ "id": 1 }, { "id": 2 }] }),
        }]);
        assert_eq!(s.kss_this_week, 2);
        let m = model(&s, Some(&json!({ "fatigue_idx": 0.42 })));
        assert_eq!(m.fatigue, Some(0.42));
        assert_eq!(model(&s, Some(&json!({ "fatigue_idx": null }))).fatigue, None);
    }
}
