// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Calibration: the calibration profiles — which one runs, and
//! making, editing and deleting them (their actions, how long each lasts,
//! the break between them, how many rounds, whether calibration opens at
//! launch). A port of CalibrationTab.svelte; running a calibration is the
//! Calibration screen's.

use serde_json::{Value, json};
use threers::ui::binding::Binding;
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{Edge, HorizontalAlignment, button, hstack, inset_group, text, text_field, vstack};

use super::Msg as SettingsMsg;
use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::{t, tf};
use crate::pages::{Action, Route};
use crate::shell::Shell;
use crate::widgets::{self, El, act, end_row_el, muted_el, note_el, number_el, setting_el, toggle_el};

pub const PROFILES_PATH: &str = "/v1/calibration/profiles";
const T_PROFILES: &str = "cal.profiles";
const T_ACTIVE: &str = "cal.active";
const T_CREATED: &str = "cal.created";

#[derive(Debug, Default)]
pub struct State {
    pub profiles: Option<Vec<Value>>,
    pub active: String,
    /// The profile being made or edited (its text bound to the fields).
    pub editing: Option<Value>,
    pub is_new: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Select(String),
    New,
    Edit(String),
    Cancel,
    Save,
    Delete(String),
    AddAction,
    RemoveAction(usize),
    MoveUp(usize),
    Duration(usize, i64),
    Break(i64),
    Loops(i64),
    AutoStart(bool),
}

fn reads() -> Vec<Fetch> {
    vec![
        Fetch::get(PROFILES_PATH, T_PROFILES),
        Fetch::get("/v1/calibration/active-profile", T_ACTIVE),
    ]
}

pub fn on_enter() -> Vec<Request> {
    reads().into_iter().map(Request::Fetch).collect()
}

fn post(path: &str, body: Value, tag: Option<&'static str>) -> Request {
    Request::post(path, body).tagged(tag).then(reads())
}

/// A new profile as the web tab starts one: two actions, the defaults.
pub fn blank() -> Value {
    json!({
        "id": "",
        "name": "",
        "actions": [
            { "label": "Eyes Open", "duration_secs": 10 },
            { "label": "Eyes Closed", "duration_secs": 10 },
        ],
        "break_duration_secs": 5,
        "loop_count": 3,
        "auto_start": false,
        "last_calibration_utc": null,
    })
}

/// The whole run: every round's actions and a break after each.
pub fn total_secs(p: &Value) -> i64 {
    let n = |k: &str| p.get(k).and_then(Value::as_i64).unwrap_or(0);
    let actions = p
        .get("actions")
        .and_then(Value::as_array)
        .map_or(&[][..], |a| a.as_slice());
    let per_round: i64 = actions.iter().filter_map(|a| a["duration_secs"].as_i64()).sum();
    n("loop_count") * per_round + n("loop_count") * actions.len() as i64 * n("break_duration_secs")
}

impl State {
    fn actions_mut(&mut self) -> Option<&mut Vec<Value>> {
        self.editing.as_mut()?.get_mut("actions")?.as_array_mut()
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        match msg {
            Msg::Select(id) => {
                self.active = id.clone();
                return vec![post("/v1/calibration/active", json!({ "id": id }), None)];
            }
            Msg::New => {
                self.editing = Some(blank());
                self.is_new = true;
            }
            Msg::Edit(id) => {
                self.editing = self.profiles.iter().flatten().find(|p| p["id"] == id.as_str()).cloned();
                self.is_new = false;
            }
            Msg::Cancel => self.editing = None,
            Msg::Save => {
                let Some(p) = &self.editing else { return vec![] };
                let named = p["name"].as_str().is_some_and(|n| !n.trim().is_empty());
                let has_actions = p["actions"].as_array().is_some_and(|a| !a.is_empty());
                if !named || !has_actions {
                    return vec![];
                }
                let body = json!({ "profile": p });
                let req = if self.is_new {
                    // The new one becomes the one that runs, as on the web tab.
                    post(PROFILES_PATH, body, Some(T_CREATED))
                } else {
                    post("/v1/calibration/profiles/update", body, None)
                };
                self.editing = None;
                return vec![req];
            }
            Msg::Delete(id) => {
                // The last profile stays (the daemon refuses too).
                if self.profiles.as_ref().is_some_and(|p| p.len() > 1) {
                    return vec![post("/v1/calibration/profiles/delete", json!({ "id": id }), None)];
                }
            }
            Msg::AddAction => {
                if let Some(a) = self.actions_mut() {
                    a.push(json!({ "label": "", "duration_secs": 10 }));
                }
            }
            Msg::RemoveAction(i) => {
                if let Some(a) = self.actions_mut().filter(|a| a.len() > 1 && i < a.len()) {
                    a.remove(i);
                }
            }
            Msg::MoveUp(i) => {
                if let Some(a) = self.actions_mut().filter(|a| i > 0 && i < a.len()) {
                    a.swap(i - 1, i);
                }
            }
            Msg::Duration(i, secs) => {
                if let Some(a) = self.actions_mut().and_then(|a| a.get_mut(i)) {
                    a["duration_secs"] = json!(secs.clamp(1, 600));
                }
            }
            Msg::Break(secs) => set(&mut self.editing, "break_duration_secs", json!(secs.clamp(0, 300))),
            Msg::Loops(n) => set(&mut self.editing, "loop_count", json!(n.clamp(1, 50))),
            Msg::AutoStart(on) => set(&mut self.editing, "auto_start", json!(on)),
        }
        vec![]
    }

    pub fn receive(&mut self, fetched: &[Fetched]) -> Vec<Request> {
        let mut out = vec![];
        for f in fetched {
            match f {
                Fetched::Json { tag: T_PROFILES, value } => self.profiles = value.as_array().cloned(),
                Fetched::Json { tag: T_ACTIVE, value } => {
                    self.active = value.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                }
                Fetched::Called {
                    tag: T_CREATED,
                    response,
                } => {
                    if let Some(id) = response.get("id").and_then(Value::as_str) {
                        out.extend(self.update(Msg::Select(id.to_string())));
                    }
                }
                _ => {}
            }
        }
        out
    }
}

fn set(p: &mut Option<Value>, key: &str, v: Value) {
    if let Some(p) = p.as_mut() {
        p[key] = v;
    }
}

/// What the form shows that is not typed text (the text lives in the fields).
#[derive(Debug, Clone, PartialEq)]
pub struct Form {
    pub is_new: bool,
    pub durations: Vec<i64>,
    pub break_secs: i64,
    pub loops: i64,
    pub auto_start: bool,
    pub total: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub profiles: Option<Vec<Value>>,
    pub active: String,
    pub form: Option<Form>,
}

pub fn model(s: &State) -> Model {
    let form = s.editing.as_ref().map(|p| Form {
        is_new: s.is_new,
        durations: p["actions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|a| a["duration_secs"].as_i64().unwrap_or(10))
            .collect(),
        break_secs: p["break_duration_secs"].as_i64().unwrap_or(5),
        loops: p["loop_count"].as_i64().unwrap_or(3),
        auto_start: p["auto_start"].as_bool().unwrap_or(false),
        total: total_secs(p),
    });
    // The profiles list is the daemon's, unless a form is open over it.
    Model {
        profiles: s.profiles.clone(),
        active: s.active.clone(),
        form,
    }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Calibration(m))
}

pub fn view(m: &Model) -> Vec<El> {
    match &m.form {
        Some(form) => vec![editor(form)],
        None => vec![profiles(m)],
    }
}

/// The profiles, the active one outlined; each to choose, edit or delete.
fn profiles(m: &Model) -> El {
    let Some(profiles) = &m.profiles else {
        return inset_group(t("calibration.profiles"), [widgets::loading_el()]);
    };
    let mut rows: Vec<El> = profiles
        .iter()
        .map(|p| {
            let id = p["id"].as_str().unwrap_or("").to_string();
            let on = id == m.active;
            let name = p["name"].as_str().unwrap_or("");
            let labels: Vec<&str> = p["actions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|a| a["label"].as_str())
                .collect();
            let last = p["last_calibration_utc"].as_f64().map_or_else(
                || t("calibration.neverCalibrated"),
                |ts| {
                    tf(
                        "calibration.lastAtAgo",
                        &[("date", &crate::format::when(ts)), ("ago", &crate::format::ago(ts))],
                    )
                },
            );
            let mut row = vec![
                vstack(
                    widgets::Space::XXS,
                    [
                        text(name).bold(),
                        muted_el(format!(
                            "{} · {} · {}s {}",
                            labels.join(" → "),
                            tf("settings.nLoops", &[("n", &p["loop_count"].to_string())]),
                            p["break_duration_secs"],
                            t("calibration.breakLabel")
                        )),
                        note_el(last, Token::SecondaryText),
                    ],
                )
                .alignment(HorizontalAlignment::Leading)
                .fill_width(),
                button(t("calibration.editProfile"), act(msg(Msg::Edit(id.clone())))),
            ];
            if profiles.len() > 1 {
                row.push(
                    button(t("history.delete"), act(msg(Msg::Delete(id.clone()))))
                        .button_style(ButtonKind::DestructivePlain),
                );
            }
            widgets::choice(
                hstack(widgets::Space::M, row),
                name,
                on,
                Some(msg(Msg::Select(id.clone()))),
            )
        })
        .collect();
    rows.push(hstack(
        widgets::Space::S,
        [
            button(t("calibration.newProfile"), act(msg(Msg::New))),
            button(t("settings.openCalibration"), act(Action::Navigate(Route::Calibration)))
                .button_style(ButtonKind::Primary),
        ],
    ));
    inset_group(t("calibration.profiles"), rows)
}

/// A profile's form: its name, its actions (each a label and a length, to
/// move up or take out), the break, the loops, starting by itself.
fn editor(f: &Form) -> El {
    let title = t(if f.is_new {
        "calibration.newProfile"
    } else {
        "calibration.editProfile"
    });
    let name = Binding::new(
        |s: &Shell| {
            s.settings
                .calibration
                .editing
                .as_ref()
                .and_then(|p| p["name"].as_str())
                .unwrap_or("")
                .to_string()
        },
        |s: &mut Shell, v| set(&mut s.settings.calibration.editing, "name", json!(v)),
    );
    let mut c = vec![
        text(t("calibration.profileName")).bold(),
        text_field(t("calibration.profileNamePlaceholder"), name),
        text(t("settings.actionLabels"))
            .bold()
            .padding_edges(Edge::Top, widgets::Space::S),
    ];
    for (i, secs) in f.durations.iter().enumerate() {
        let label = Binding::new(
            move |s: &Shell| {
                s.settings
                    .calibration
                    .editing
                    .as_ref()
                    .and_then(|p| p["actions"][i]["label"].as_str())
                    .unwrap_or("")
                    .to_string()
            },
            move |s: &mut Shell, v| {
                if let Some(a) = s
                    .settings
                    .calibration
                    .editing
                    .as_mut()
                    .and_then(|p| p["actions"].get_mut(i))
                {
                    a["label"] = json!(v);
                }
            },
        );
        let mut row = vec![
            text_field(t("calibration.actionLabel"), label).fill_width(),
            number_el(*secs, &format!("{secs}s"), (5, 5, 600), move |v| {
                msg(Msg::Duration(i, v))
            }),
        ];
        if i > 0 {
            row.push(button("↑", act(msg(Msg::MoveUp(i)))).button_style(ButtonKind::Plain));
        }
        if f.durations.len() > 1 {
            row.push(button("×", act(msg(Msg::RemoveAction(i)))).button_style(ButtonKind::DestructivePlain));
        }
        c.push(hstack(widgets::Space::S, row).fill_width().key(format!("action{i}")));
    }
    c.push(button(t("calibration.addAction"), act(msg(Msg::AddAction))).button_style(ButtonKind::Plain));
    c.push(setting_el(
        &t("settings.breakDurationSecs"),
        None,
        "",
        number_el(f.break_secs, &format!("{}s", f.break_secs), (1, 0, 300), |v| {
            msg(Msg::Break(v))
        }),
    ));
    c.push(setting_el(
        &t("settings.iterations"),
        None,
        "",
        number_el(f.loops, &f.loops.to_string(), (1, 1, 50), |v| msg(Msg::Loops(v))),
    ));
    c.push(toggle_el(
        &t("settings.autoStartOnLaunch"),
        &t("settings.autoStartDesc"),
        f.auto_start,
        msg(Msg::AutoStart(!f.auto_start)),
    ));
    c.push(muted_el(format!(
        "{} · {}",
        tf("settings.nLoops", &[("n", &f.loops.to_string())]),
        tf("settings.totalSecs", &[("n", &f.total.to_string())])
    )));
    c.push(end_row_el([
        button(t("common.cancel"), act(msg(Msg::Cancel))).button_style(ButtonKind::Plain),
        button(t("common.save"), act(msg(Msg::Save))).button_style(ButtonKind::Primary),
    ]));
    inset_group(title, c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_total_counts_every_round_and_its_breaks() {
        assert_eq!(total_secs(&blank()), 3 * 20 + 3 * 2 * 5);
    }

    #[test]
    fn a_new_profile_is_sent_wrapped_and_becomes_the_active_one() {
        let mut s = State::default();
        s.update(Msg::New);
        assert!(s.update(Msg::Save).is_empty(), "no name: not saved");
        set(&mut s.editing, "name", json!("Focus drill"));
        s.update(Msg::AddAction);
        s.update(Msg::Duration(2, 20));
        s.update(Msg::MoveUp(2));
        let sent = s.update(Msg::Save);
        let [Request::Call { path, body, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(path, PROFILES_PATH);
        assert_eq!(body["profile"]["name"], "Focus drill");
        assert_eq!(body["profile"]["actions"][1]["duration_secs"], 20, "moved up");
        let next = s.receive(&[Fetched::Called {
            tag: T_CREATED,
            response: json!({ "id": "abc" }),
        }]);
        assert!(
            matches!(&next[..], [Request::Call { path, body, .. }] if path == "/v1/calibration/active" && body["id"] == "abc")
        );
        assert_eq!(s.active, "abc");
    }

    #[test]
    fn the_last_profile_and_the_last_action_stay() {
        let mut s = State {
            profiles: Some(vec![blank()]),
            ..State::default()
        };
        assert!(s.update(Msg::Delete("x".into())).is_empty());
        s.update(Msg::New);
        s.update(Msg::RemoveAction(0));
        s.update(Msg::RemoveAction(0));
        assert_eq!(s.editing.as_ref().unwrap()["actions"].as_array().unwrap().len(), 1);
    }
}
