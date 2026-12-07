// SPDX-License-Identifier: GPL-3.0-only
//! Focus timer: focus blocks and breaks (Pomodoro, deep work, short focus,
//! or custom lengths), a long break every few blocks, the start of each
//! said aloud by the daemon's voice, each finished focus block labelled
//! over the EEG it covered, and today's log. A port of src/routes/focus-timer.
//! The timer runs in the app; it keeps its settings and log for the session
//! (the web page kept them in the webview's storage).

use std::time::{Duration, Instant};

use serde_json::json;
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{button, hstack, inset_group, text, title_bar, vstack};
use threers::ui::{Role, Semantics};

use crate::daemon::Request;
use crate::i18n::t;
use crate::pages::Action;
use crate::widgets::{self, El, act, choices_el, muted_el, row_el, setting_el, stepper_el, toggle_el};

/// (name key, work, break, long break, long break every), in minutes.
const PRESETS: [(&str, i64, i64, i64, i64); 3] = [
    ("focusTimer.preset.pomodoro", 25, 5, 15, 4),
    ("focusTimer.preset.deepWork", 50, 10, 30, 2),
    ("focusTimer.preset.shortFocus", 15, 5, 15, 4),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Idle,
    Work,
    Break,
    LongBreak,
}

/// A finished block for today's log: its kind, start (unix) and length.
#[derive(Debug, Clone, PartialEq)]
pub struct Logged {
    pub phase: Phase,
    pub start_utc: i64,
    pub secs: i64,
}

#[derive(Debug)]
pub struct State {
    pub work: i64,
    pub brk: i64,
    pub long: i64,
    pub every: i64,
    pub auto_label: bool,
    pub speak: bool,
    pub phase: Phase,
    /// When the running phase ends; `None` while paused or idle.
    ends_at: Option<Instant>,
    /// What was left when paused.
    paused_left: Option<Duration>,
    phase_start_utc: i64,
    pub done: i64,
    pub log: Vec<Logged>,
}

impl Default for State {
    fn default() -> Self {
        let (_, work, brk, long, every) = PRESETS[0];
        State {
            work,
            brk,
            long,
            every,
            auto_label: true,
            speak: true,
            phase: Phase::Idle,
            ends_at: None,
            paused_left: None,
            phase_start_utc: 0,
            done: 0,
            log: vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Preset(usize),
    Work(i64),
    Break(i64),
    Long(i64),
    Every(i64),
    AutoLabel(bool),
    Speak(bool),
    Start,
    Pause,
    Resume,
    Stop,
    Skip,
}

impl State {
    fn minutes(&self, p: Phase) -> i64 {
        match p {
            Phase::Work => self.work,
            Phase::Break => self.brk,
            Phase::LongBreak => self.long,
            Phase::Idle => 0,
        }
    }

    fn say(&self, text: &str) -> Vec<Request> {
        if self.speak {
            vec![Request::post("/v1/tts/speak", json!({ "text": text }))]
        } else {
            vec![]
        }
    }

    fn begin(&mut self, p: Phase, now: Instant) -> Vec<Request> {
        self.phase = p;
        self.paused_left = None;
        self.ends_at = Some(now + Duration::from_secs(self.minutes(p) as u64 * 60));
        self.phase_start_utc = chrono::Utc::now().timestamp();
        let mins = self.minutes(p);
        let name = match p {
            Phase::Work => "Focus time",
            Phase::Break => "Break time",
            _ => "Long break",
        };
        self.say(&format!("{name}. {mins} minute{}.", if mins == 1 { "" } else { "s" }))
    }

    /// Seconds left in the phase at `now`.
    pub fn left(&self, now: Instant) -> u64 {
        match (self.ends_at, self.paused_left) {
            (Some(end), _) => end.saturating_duration_since(now).as_secs(),
            (None, Some(left)) => left.as_secs(),
            _ => 0,
        }
    }

    /// When the timer next wants the screen redrawn (each second while running).
    pub fn deadline(&self, now: Instant) -> Option<Instant> {
        let end = self.ends_at?;
        let left = end.saturating_duration_since(now);
        Some(now + left.min(Duration::from_millis(1000 - (left.subsec_millis() as u64).min(999))))
    }

    /// Moves on when the phase is over; returns what that asks of the daemon.
    pub fn tick(&mut self, now: Instant) -> Vec<Request> {
        let Some(end) = self.ends_at else { return vec![] };
        if now < end {
            return vec![];
        }
        let secs = self.minutes(self.phase) * 60;
        self.log.push(Logged {
            phase: self.phase,
            start_utc: self.phase_start_utc,
            secs,
        });
        let mut out = vec![];
        if self.phase == Phase::Work {
            out.extend(self.say("Time's up. Great work!"));
            self.done += 1;
            if self.auto_label {
                out.push(Request::post(
                    "/v1/labels",
                    json!({ "text": format!("{} — {}min", t("focusTimer.workPhase"), self.work), "labelStartUtc": self.phase_start_utc }),
                ));
            }
            let next = if self.done % self.every.max(1) == 0 {
                Phase::LongBreak
            } else {
                Phase::Break
            };
            out.extend(self.begin(next, now));
        } else {
            out.extend(self.say("Break over. Ready to focus?"));
            self.phase = Phase::Idle;
            self.ends_at = None;
        }
        out
    }

    pub fn update(&mut self, msg: Msg, now: Instant) -> Vec<Request> {
        let idle = self.phase == Phase::Idle;
        match msg {
            Msg::Preset(i) if idle => {
                if let Some(&(_, w, b, l, e)) = PRESETS.get(i) {
                    (self.work, self.brk, self.long, self.every) = (w, b, l, e);
                }
            }
            Msg::Work(v) if idle => self.work = v.clamp(1, 180),
            Msg::Break(v) if idle => self.brk = v.clamp(1, 60),
            Msg::Long(v) if idle => self.long = v.clamp(1, 120),
            Msg::Every(v) if idle => self.every = v.clamp(1, 10),
            Msg::AutoLabel(on) => self.auto_label = on,
            Msg::Speak(on) => self.speak = on,
            Msg::Start if idle => return self.begin(Phase::Work, now),
            Msg::Pause => {
                if let Some(end) = self.ends_at.take() {
                    self.paused_left = Some(end.saturating_duration_since(now));
                }
            }
            Msg::Resume => {
                if let Some(left) = self.paused_left.take() {
                    self.ends_at = Some(now + left);
                }
            }
            Msg::Stop => {
                self.phase = Phase::Idle;
                self.ends_at = None;
                self.paused_left = None;
            }
            // The phase ends now, as if its time were up.
            Msg::Skip if !idle => {
                self.ends_at = Some(now);
                self.paused_left = None;
                return self.tick(now);
            }
            _ => {}
        }
        vec![]
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    /// In a window of its own: the bar says what it is.
    pub own_window: bool,
    pub work: i64,
    pub brk: i64,
    pub long: i64,
    pub every: i64,
    pub auto_label: bool,
    pub speak: bool,
    pub phase: Phase,
    pub left: u64,
    pub total: u64,
    pub paused: bool,
    pub done: i64,
    pub log: Vec<Logged>,
}

pub fn model(s: &State, now: Instant) -> Model {
    Model {
        own_window: false,
        work: s.work,
        brk: s.brk,
        long: s.long,
        every: s.every,
        auto_label: s.auto_label,
        speak: s.speak,
        phase: s.phase,
        left: s.left(now),
        total: s.minutes(s.phase) as u64 * 60,
        paused: s.paused_left.is_some(),
        done: s.done,
        log: s.log.clone(),
    }
}

fn msg(m: Msg) -> Action {
    Action::FocusTimer(m)
}

pub fn view(m: &Model) -> Vec<El> {
    let idle = m.phase == Phase::Idle;
    let name = match m.phase {
        Phase::Work => t("focusTimer.workPhase"),
        Phase::Break => t("focusTimer.breakPhase"),
        Phase::LongBreak => t("focusTimer.longBreak"),
        Phase::Idle => t("focusTimer.title"),
    };
    let shown = if idle { m.work as u64 * 60 } else { m.left };
    // The ring empties as the time runs out.
    let left = if idle {
        1.0
    } else {
        m.left as f32 / m.total.max(1) as f32
    };
    let time = format!("{:02}:{:02}", shown / 60, shown % 60);
    // (idle, the phase would be the page's title again)
    let mut timer: Vec<El> = (!idle)
        .then(|| text(name.clone()).foreground(Token::SecondaryText))
        .into_iter()
        .collect();
    timer.push(threers::ui::view::gauge(left, name, time, 200.0));
    timer.push(hstack(
        widgets::Space::S,
        if idle {
            vec![button(t("focusTimer.start"), act(msg(Msg::Start))).button_style(ButtonKind::Primary)]
        } else {
            let (label, action) = if m.paused {
                (t("focusTimer.resume"), Msg::Resume)
            } else {
                (t("focusTimer.pause"), Msg::Pause)
            };
            vec![
                button(label, act(msg(action))).button_style(ButtonKind::Primary),
                button(t("app.skip"), act(msg(Msg::Skip))),
                button(t("focusTimer.stop"), act(msg(Msg::Stop))).button_style(ButtonKind::Plain),
            ]
        },
    ));

    // ── Lengths (changed only between runs) ─────────────────────────────
    let current = PRESETS
        .iter()
        .position(|&(_, w, b, l, e)| (w, b, l, e) == (m.work, m.brk, m.long, m.every));
    let mut lengths = vec![choices_el(
        PRESETS
            .iter()
            .enumerate()
            .map(|(i, (k, ..))| (t(k), msg(Msg::Preset(i))))
            .collect(),
        current,
    )];
    for (key, v, step, make) in [
        ("focusTimer.workMins", m.work, 5, Msg::Work as fn(i64) -> Msg),
        ("focusTimer.breakMins", m.brk, 1, Msg::Break),
        ("focusTimer.longBreakMins", m.long, 5, Msg::Long),
        ("focusTimer.longBreakEvery", m.every, 1, Msg::Every),
    ] {
        let (down, up) = if idle {
            widgets::step(v, step, 1, 180)
        } else {
            (None, None)
        };
        lengths.push(setting_el(
            &t(key),
            None,
            "",
            stepper_el(&v.to_string(), down.map(|x| msg(make(x))), up.map(|x| msg(make(x)))),
        ));
    }
    lengths.push(toggle_el(
        &t("focusTimer.autoLabel"),
        &t("focusTimer.autoLabelDesc"),
        m.auto_label,
        msg(Msg::AutoLabel(!m.auto_label)),
    ));
    lengths.push(toggle_el(
        &t("focusTimer.tts"),
        &t("focusTimer.ttsDesc"),
        m.speak,
        msg(Msg::Speak(!m.speak)),
    ));

    // ── Today ────────────────────────────────────────────────────────────
    let mut today = vec![];
    if m.log.is_empty() {
        today.push(muted_el(t("focusTimer.log.empty")));
    }
    let focus: i64 = m.log.iter().filter(|l| l.phase == Phase::Work).map(|l| l.secs).sum();
    if focus > 0 {
        today.push(row_el(
            &t("focusTimer.log.focusTime"),
            &crate::format::elapsed(focus as u64),
        ));
    }
    for l in m.log.iter().rev() {
        let kind = match l.phase {
            Phase::Work => t("focusTimer.log.work"),
            Phase::LongBreak => t("focusTimer.log.longBreak"),
            _ => t("focusTimer.log.break"),
        };
        let at = chrono::DateTime::from_timestamp(l.start_utc, 0)
            .map(|d| d.with_timezone(&chrono::Local).format("%H:%M").to_string())
            .unwrap_or_default();
        today.push(row_el(&format!("{at} {kind}"), &crate::format::elapsed(l.secs as u64)));
    }
    let mut page = vec![];
    if !m.own_window {
        page.push(title_bar(t("focusTimer.title"), "", []));
    }
    page.extend([
        inset_group("", [vstack(widgets::Space::M, timer).fill_width()])
            .semantics(Semantics::new(Role::Region).label(t("focusTimer.title"))),
        inset_group(t("settings.timing"), lengths),
        inset_group(t("focusTimer.log.title"), today),
    ]);
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speaks(r: &[Request]) -> Vec<String> {
        r.iter()
            .filter_map(|r| match r {
                Request::Call { path, body, .. } if path == "/v1/tts/speak" => {
                    body["text"].as_str().map(str::to_string)
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_focus_block_ends_labelled_and_a_break_follows() {
        let t0 = Instant::now();
        let mut s = State::default();
        s.update(Msg::Preset(1), t0); // deep work: 50 / 10 / 30, long break every 2
        let start = s.update(Msg::Start, t0);
        assert_eq!(speaks(&start), ["Focus time. 50 minutes."]);
        assert_eq!(s.left(t0 + Duration::from_secs(60)), 49 * 60);
        assert!(s.tick(t0 + Duration::from_secs(49 * 60)).is_empty(), "not yet");
        let done = s.tick(t0 + Duration::from_secs(50 * 60));
        assert!(
            done.iter().any(|r| matches!(r, Request::Call { path, body, .. } if path == "/v1/labels" && body["labelStartUtc"].is_i64())),
            "{done:?}"
        );
        assert_eq!(s.phase, Phase::Break);
        assert_eq!(speaks(&done), ["Time's up. Great work!", "Break time. 10 minutes."]);
        // The second block ends in a long break.
        s.update(Msg::Skip, t0);
        s.update(Msg::Start, t0);
        s.update(Msg::Skip, t0);
        assert_eq!(s.phase, Phase::LongBreak);
        s.update(Msg::Skip, t0);
        assert_eq!(s.phase, Phase::Idle, "after a break the timer waits");
        assert_eq!(s.log.len(), 4);
    }

    #[test]
    fn pausing_holds_the_time_left() {
        let t0 = Instant::now();
        let mut s = State {
            speak: false,
            ..State::default()
        };
        s.update(Msg::Start, t0);
        s.update(Msg::Pause, t0 + Duration::from_secs(60));
        assert_eq!(s.left(t0 + Duration::from_secs(600)), 24 * 60, "held while paused");
        assert!(
            s.tick(t0 + Duration::from_secs(3600)).is_empty(),
            "a paused timer does not run out"
        );
        s.update(Msg::Resume, t0 + Duration::from_secs(600));
        assert_eq!(s.left(t0 + Duration::from_secs(660)), 23 * 60);
        assert!(s.update(Msg::Work(90), t0).is_empty());
        assert_eq!(s.work, 25, "lengths are set while idle");
    }

    /// Its window closed, the timer is handed to the main one's screen: it
    /// runs on there, and ends when it would have.
    #[test]
    fn a_running_timer_handed_on_goes_on() {
        let now = Instant::now();
        let mut window = State::default();
        let _ = window.update(Msg::Start, now);
        let end = window.deadline(now);
        let mut main = std::mem::take(&mut window);
        assert!(window.ends_at.is_none(), "not left behind as well");
        assert!(end.is_some() && main.ends_at.is_some());
        let late = now + Duration::from_secs(24 * 60);
        let _ = main.tick(late);
        assert!(matches!(main.phase, Phase::Work), "still at work");
        let _ = main.tick(now + Duration::from_secs(25 * 60 + 1));
        assert!(!matches!(main.phase, Phase::Work), "over in its time");
    }
}
