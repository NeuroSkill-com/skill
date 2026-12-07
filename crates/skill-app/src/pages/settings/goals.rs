// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Goals: the daily recording goal (and the last 30 days against
//! it), and Do Not Disturb automation — focus mode on while EEG focus stays
//! high, off again after it drops — with its live status. A port of
//! GoalsTab.svelte.

use serde_json::{Value, json};
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{Edge, HorizontalAlignment, button, hstack, inset_group, text, vstack};
use threers::ui::{Role, Semantics};

use super::{Msg as SettingsMsg, TabData};
use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::{t, tf};
use crate::pages::Action;
use crate::widgets::{
    self, El, Tone, act, choices_el, color, dot_el, muted_el, note_el, number_el, setting_el, toggle_el,
};

pub const GOAL_PATH: &str = "/v1/ui/daily-goal";
const GOAL: &str = "settings.goals.goal";
const HISTORY: &str = "settings.goals.history";
pub const DND_PATH: &str = "/v1/settings/dnd/config";
pub const DND: &str = "settings.goals.dnd";
const MODES: &str = "settings.goals.modes";
/// The daemon's cap on the goal, in minutes.
pub const MAX_GOAL: i64 = 480;
const DEFAULT_MODE: &str = "com.apple.donotdisturb.mode.default";

/// The daily goals offered, in minutes.
pub const GOAL_PRESETS: [i64; 6] = [15, 30, 60, 120, 240, 480];
const DURATIONS: [(&str, i64); 4] = [
    ("dnd.durationPreset30", 30),
    ("dnd.durationPreset60", 60),
    ("dnd.durationPreset120", 120),
    ("dnd.durationPreset300", 300),
];
const EXIT_MINUTES: [i64; 7] = [1, 2, 5, 10, 15, 30, 60];
const LOOKBACK_SECS: [i64; 5] = [30, 60, 120, 300, 600];

#[derive(Debug, Default)]
pub struct State {
    pub goal: Option<i64>,
    /// `(day, minutes)`, oldest first.
    pub history: Option<Vec<(String, f64)>>,
    pub dnd: TabData,
    pub modes: Option<Vec<Value>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Goal(i64),
    /// A DND config field, saved at once.
    Dnd(&'static str, Value),
    TurnOff,
    OpenFullDiskAccess,
}

pub fn on_enter() -> Vec<Request> {
    vec![
        Request::get(GOAL_PATH, GOAL),
        history(),
        Request::get(DND_PATH, DND),
        Request::get("/v1/settings/dnd/focus-modes", MODES),
    ]
}

fn history() -> Request {
    Request::Fetch(history_fetch())
}

fn history_fetch() -> Fetch {
    Fetch::post("/v1/history/daily-recording-mins", json!({ "days": 30 }), HISTORY)
}

impl State {
    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        match msg {
            Msg::Goal(m) => {
                let m = m.clamp(5, MAX_GOAL);
                self.goal = Some(m);
                // `{ value }`, as the daemon reads it.
                vec![Request::post(GOAL_PATH, json!({ "value": m })).then([history_fetch()])]
            }
            Msg::Dnd(key, v) => {
                let Some(cfg) = self.dnd.value.as_mut().and_then(Value::as_object_mut) else {
                    return vec![];
                };
                cfg.insert(key.into(), v);
                vec![Request::post(DND_PATH, Value::Object(cfg.clone()))]
            }
            // Only ever off: turning on is the EEG's to decide.
            Msg::TurnOff => vec![Request::post("/v1/settings/dnd/test", json!({ "enabled": false }))],
            Msg::OpenFullDiskAccess => vec![Request::post("/v1/settings/dnd/open-full-disk-access", json!({}))],
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched]) {
        for f in fetched {
            match f {
                Fetched::Json { tag: GOAL, value } => {
                    self.goal = value.get("value").and_then(Value::as_i64).filter(|v| *v > 0);
                }
                Fetched::Json { tag: HISTORY, value } => {
                    self.history = value.as_array().map(|days| {
                        days.iter()
                            .filter_map(|d| Some((d.get("day")?.as_str()?.to_string(), d.get("minutes")?.as_f64()?)))
                            .collect()
                    });
                }
                Fetched::Json { tag: DND, value } => {
                    self.dnd = TabData {
                        value: Some(value.clone()),
                        dirty: false,
                    }
                }
                Fetched::Json { tag: MODES, value } => self.modes = value.as_array().cloned(),
                _ => {}
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub goal: Option<i64>,
    pub history: Option<Vec<(String, f64)>>,
    pub dnd: Option<Value>,
    pub modes: Option<Vec<Value>>,
    pub status: Option<Value>,
    pub mac: bool,
}

pub fn model(s: &State, status: Option<&Value>) -> Model {
    Model {
        goal: s.goal,
        history: s.history.clone(),
        dnd: s.dnd.value.clone(),
        modes: s.modes.clone(),
        status: status.cloned(),
        mac: cfg!(target_os = "macos"),
    }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Goals(m))
}

/// The bar colour for a day: goal met, halfway, some, none.
pub fn day_tone(minutes: f64, goal: f64) -> Tone {
    match minutes / goal.max(1.0) {
        r if r >= 1.0 => Tone::Good,
        r if r >= 0.5 => Tone::Warn,
        r if r > 0.0 => Tone::Bad,
        _ => Tone::Idle,
    }
}

/// A day's bar: green for the goal met, else the accent, deeper the nearer
/// (some progress is no fault, to be in red).
fn day_colour(tone: Tone) -> threers::ui::Rgba {
    match tone {
        Tone::Good => color::GOOD(),
        Tone::Warn => color::RAMP(3),
        Tone::Bad => color::RAMP(1),
        Tone::Idle => color::TRACK(),
    }
}

fn duration_label(m: i64) -> String {
    crate::format::span(m.max(0) as u64)
}

pub fn view(m: &Model) -> Vec<El> {
    let goal = m.goal.unwrap_or(60);
    vec![goal_section(m, goal), days_section(m, goal), dnd_section(m)]
}

/// A setting by its keys (`desc` may be empty).
fn setting(name: &str, value: Option<&str>, desc: &str, control: El) -> El {
    setting_el(&t(name), value, &widgets::t_opt(desc), control)
}

/// The daily goal and how much of it is done.
fn goal_section(m: &Model, goal: i64) -> El {
    let key = chrono::Local::now().format("%Y-%m-%d").to_string();
    let today = m
        .history
        .iter()
        .flatten()
        .find(|(day, _)| *day == key)
        .map_or(0.0, |(_, mins)| *mins);
    let done = today / goal.max(1) as f64;
    inset_group(
        t("goals.title"),
        [
            hstack(
                widgets::Space::L,
                [
                    threers::ui::view::gauge(done as f32, t("goals.title"), format!("{:.0}%", done * 100.0), 96.0),
                    vstack(
                        2.0,
                        [
                            text(crate::format::minutes(today.round() as i64)).css("font-size: 22px; font-weight: 700"),
                            muted_el(format!("/ {}", duration_label(goal))),
                        ],
                    )
                    .alignment(HorizontalAlignment::Leading),
                ],
            ),
            setting(
                "goals.targetMinutes",
                None,
                "",
                number_el(goal, &crate::format::minutes(goal), (5, 5, MAX_GOAL), |v| {
                    msg(Msg::Goal(v))
                }),
            ),
            setting(
                "goals.presets",
                None,
                "",
                choices_el(
                    GOAL_PRESETS
                        .iter()
                        .map(|v| (duration_label(*v), msg(Msg::Goal(*v))))
                        .collect(),
                    GOAL_PRESETS.iter().position(|v| *v == goal),
                ),
            ),
        ],
    )
}

/// The last 30 days against it.
fn days_section(m: &Model, goal: i64) -> El {
    let chart = match &m.history {
        None => vec![widgets::loading_el()],
        Some(days) if days.iter().all(|(_, v)| *v <= 0.0) => vec![muted_el(t("goals.noData"))],
        Some(days) => {
            let top = days.iter().map(|(_, v)| *v).fold(goal as f64, f64::max).max(1.0);
            // The goal, as a line across the bars.
            let line = El::div(&format!(
                "position: absolute; left: 0; right: 0; height: 1px; bottom: {}%",
                goal as f64 / top * 100.0
            ))
            .background(Token::SecondaryText);
            let bars = days.iter().map(|(day, mins)| {
                let tone = day_tone(*mins, goal as f64);
                let colour = day_colour(tone);
                El::div(&format!(
                    "flex-grow: 1; border-radius: 2px; min-height: 2px; height: {}%",
                    *mins / top * 100.0
                ))
                .fixed_color("background", &widgets::css_rgba(colour))
                .semantics(
                    Semantics::new(Role::StaticText)
                        .label(format!("{day}: {}", crate::format::minutes(format!("{mins:.0}")))),
                )
            });
            let legend = [
                (Tone::Good, "goals.legendGoalMet"),
                (Tone::Warn, "goals.legendHalfway"),
                (Tone::Bad, "goals.legendSomeProgress"),
            ]
            .map(|(tone, key)| {
                let dot = El::div("width: 8px; height: 8px; border-radius: 4px; flex-shrink: 0")
                    .fixed_color("background", &widgets::css_rgba(day_colour(tone)));
                hstack(widgets::Space::XS, [dot, text(t(key)).foreground(Token::SecondaryText)])
            });
            vec![
                hstack(4.0, std::iter::once(line).chain(bars))
                    .css("position: relative; align-items: flex-end; height: 120px")
                    .fill_width()
                    .semantics(Semantics::new(Role::Image).label(t("goals.chartTitle"))),
                hstack(widgets::Space::L, legend).css("font-size: 12px"),
            ]
        }
    };
    inset_group(t("goals.chartTitle"), chart)
}

/// Do Not Disturb while engagement lasts.
fn dnd_section(m: &Model) -> El {
    let mut c = vec![muted_el(t("dnd.sectionDesc"))];
    let Some(cfg) = &m.dnd else {
        c.push(widgets::loading_el());
        return inset_group(t("dnd.section"), c);
    };
    let b = |k: &str| cfg.get(k).and_then(Value::as_bool).unwrap_or(false);
    let n = |k: &str| cfg.get(k).and_then(Value::as_i64).unwrap_or(0);
    let enabled = b("enabled");
    c.extend(status_line(enabled, m.status.as_ref()));
    c.push(toggle_el(
        &t("dnd.enabled"),
        &t("dnd.enabledDesc"),
        enabled,
        msg(Msg::Dnd("enabled", json!(!enabled))),
    ));
    let threshold = cfg
        .get("focus_threshold")
        .and_then(Value::as_f64)
        .unwrap_or(60.0)
        .round() as i64;
    c.push(setting(
        "dnd.threshold",
        None,
        "dnd.thresholdDesc",
        number_el(threshold, &threshold.to_string(), (5, 0, 100), |v| {
            msg(Msg::Dnd("focus_threshold", json!(v)))
        }),
    ));
    let chips = |title: &str, desc: &str, key: &'static str, opts: Vec<(String, i64)>| {
        let now = n(key);
        let selected = opts.iter().position(|(_, v)| *v == now);
        let opts = opts
            .into_iter()
            .map(|(l, v)| (l, msg(Msg::Dnd(key, json!(v)))))
            .collect();
        setting(title, None, desc, choices_el(opts, selected))
    };
    c.push(chips(
        "dnd.duration",
        "dnd.durationDesc",
        "duration_secs",
        DURATIONS.iter().map(|(k, v)| (t(k), *v)).collect(),
    ));
    c.push(chips(
        "dnd.exitDuration",
        "dnd.exitDurationDesc",
        "exit_duration_secs",
        EXIT_MINUTES
            .iter()
            .map(|m| (tf("dnd.exitDurationValue", &[("min", &m.to_string())]), m * 60))
            .collect(),
    ));
    c.push(chips(
        "dnd.focusLookback",
        "dnd.focusLookbackDesc",
        "focus_lookback_secs",
        LOOKBACK_SECS
            .iter()
            .map(|s| {
                let label = if *s < 60 {
                    tf("dnd.focusLookbackValue", &[("secs", &s.to_string())])
                } else {
                    tf("dnd.focusLookbackValue_min", &[("min", &(s / 60).to_string())])
                };
                (label, *s)
            })
            .collect(),
    ));
    // The focus mode to turn on: the OS's list, or plain Do Not Disturb.
    let mode = cfg
        .get("focus_mode_identifier")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_MODE);
    let mut modes: Vec<(String, String)> = m
        .modes
        .iter()
        .flatten()
        .filter_map(|v| {
            Some((
                v.get("name")?.as_str()?.to_string(),
                v.get("identifier")?.as_str()?.to_string(),
            ))
        })
        .collect();
    if modes.is_empty() {
        modes.push((t("app.goals.dnd"), DEFAULT_MODE.into()));
    }
    let selected = modes.iter().position(|(_, id)| id == mode);
    let opts = modes
        .into_iter()
        .map(|(name, id)| (name, msg(Msg::Dnd("focus_mode_identifier", json!(id)))))
        .collect();
    c.push(setting(
        "dnd.focusMode",
        None,
        "dnd.focusModeDesc",
        choices_el(opts, selected),
    ));
    for (key, label, desc) in [
        ("exit_notification", "dnd.exitNotification", "dnd.exitNotificationDesc"),
        ("grayscale", "dnd.grayscale", "dnd.grayscaleDesc"),
    ] {
        if key == "grayscale" && !m.mac {
            continue;
        }
        let on = b(key);
        c.push(toggle_el(&t(label), &t(desc), on, msg(Msg::Dnd(key, json!(!on)))));
    }
    let snr = cfg.get("snr_exit_db").and_then(Value::as_f64).unwrap_or(0.0).round() as i64;
    c.push(setting(
        "dnd.snrExitThreshold",
        None,
        "dnd.snrExitThresholdDesc",
        number_el(snr, &format!("{snr} dB"), (1, -10, 20), |v| {
            msg(Msg::Dnd("snr_exit_db", json!(v)))
        }),
    ));
    if m.mac {
        c.push(muted_el(t("dnd.requiresMacOS")));
    }
    inset_group(t("dnd.section"), c)
}

/// Where DND stands: on, building towards it, or off — from the daemon's
/// status (polled while the tab shows); its last error, and the way to Full
/// Disk Access when macOS hides its Focus modes.
fn status_line(enabled: bool, status: Option<&Value>) -> Vec<El> {
    let f = |k: &str| status.and_then(|s| s.get(k)).and_then(Value::as_f64);
    let active = status
        .and_then(|s| s.get("dnd_active"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (tone, said) = if !enabled {
        (Tone::Idle, t("dnd.statusDisabled"))
    } else if active {
        let exit = f("exit_secs_remaining").unwrap_or(0.0).ceil() as i64;
        let said = if exit > 0 {
            let (mm, ss) = (exit / 60, exit % 60);
            if mm > 0 {
                tf(
                    "dnd.exitCountdownLong",
                    &[("min", &mm.to_string()), ("secs", &ss.to_string())],
                )
            } else {
                tf("dnd.exitCountdown", &[("secs", &ss.to_string())])
            }
        } else {
            t("dnd.statusActive")
        };
        (Tone::Good, said)
    } else if status.and_then(|s| s["streaming"].as_bool()) == Some(false) {
        (
            Tone::Idle,
            format!("{} · {}", t("dnd.statusInactive"), t("app.goals.waiting")),
        )
    } else {
        let score = f("avg_score").unwrap_or(0.0).round();
        let threshold = f("threshold").unwrap_or(60.0).round();
        (
            Tone::Warn,
            format!(
                "{} · {}",
                t("dnd.statusInactive"),
                tf(
                    "dnd.buildingScore",
                    &[("score", &score.to_string()), ("threshold", &threshold.to_string())]
                )
            ),
        )
    };
    let mut row = vec![dot_el(tone), text(said).css("font-size: 13px").fill_width()];
    if active {
        row.push(button(t("dnd.forceOffBtn"), act(msg(Msg::TurnOff))).button_style(ButtonKind::Destructive));
    }
    let mut out = vec![
        hstack(widgets::Space::S, row)
            .padding_edges(Edge::Vertical, widgets::Space::S)
            .padding_edges(Edge::Horizontal, widgets::Space::M)
            .corner_radius(8.0)
            .background(Token::Separator)
            .fill_width()
            .semantics(Semantics::new(Role::Status).live()),
    ];
    if let Some(e) = status.and_then(|s| s.get("last_error")).and_then(Value::as_str) {
        out.push(note_el(e, Token::Destructive));
    }
    // macOS keeps its Focus modes where only Full Disk Access can read them.
    if status
        .and_then(|s| s.get("focus_db_available"))
        .and_then(Value::as_bool)
        == Some(false)
    {
        out.push(button(t("app.goals.fullDiskAccess"), act(msg(Msg::OpenFullDiskAccess))));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_goal_is_sent_as_the_daemon_reads_it_and_clamped() {
        let mut s = State::default();
        let sent = s.update(Msg::Goal(9000));
        let [Request::Call { body, path, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!((path.as_str(), body), (GOAL_PATH, &json!({ "value": 480 })));
        s.receive(&[Fetched::Json {
            tag: GOAL,
            value: json!({ "value": 90 }),
        }]);
        assert_eq!(s.goal, Some(90));
    }

    #[test]
    fn dnd_edits_save_the_whole_config() {
        let mut s = State::default();
        s.receive(&[Fetched::Json {
            tag: DND,
            value: json!({ "enabled": false, "focus_threshold": 60, "future": true }),
        }]);
        let sent = s.update(Msg::Dnd("enabled", json!(true)));
        assert_eq!(
            sent,
            [Request::post(
                DND_PATH,
                json!({ "enabled": true, "focus_threshold": 60, "future": true })
            )]
        );
    }

    #[test]
    fn days_are_coloured_by_how_near_the_goal_they_came() {
        assert_eq!(day_tone(60.0, 60.0), Tone::Good);
        assert_eq!(day_tone(30.0, 60.0), Tone::Warn);
        assert_eq!(day_tone(5.0, 60.0), Tone::Bad);
        assert_eq!(day_tone(0.0, 60.0), Tone::Idle);
        crate::i18n::set_language("en");
        assert_eq!(duration_label(90), "1 h 30 min");
    }
}
