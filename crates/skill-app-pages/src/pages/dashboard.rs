// SPDX-License-Identifier: GPL-3.0-only
//! `/`: the daemon, the device and its signal, at a glance — and while
//! the device streams, what the brain is doing: the scores, the bands, the
//! heart, and how focus and relaxation have moved in the last minutes
//! (`/v1/activity/latest-bands`, ~4 Hz in the daemon, read each poll).

use crate::prelude::*;
use std::collections::VecDeque;

use threers::ui::view::adaptive_grid;

use crate::daemon::{Connection, Snapshot, polled};

/// A card: a title, a light, and label/value rows. Derived from a
/// [`Snapshot`] alone, so it can be checked without a window.
#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub title: String,
    pub tone: Tone,
    pub headline: String,
    pub rows: Vec<(String, String)>,
    /// Each channel, its quality in words, and how good that is.
    pub channels: Vec<(String, String, Tone)>,
}

impl Card {
    fn row(&mut self, label: &str, value: impl Into<String>) {
        self.rows.push((label.to_string(), value.into()));
    }
}

/// The headset, from the daemon's status.
fn device(s: &skill_daemon_common::StatusResponse) -> Device {
    let tone = match s.state.as_str() {
        "connected" | "streaming" => Tone::Good,
        "connecting" | "scanning" => Tone::Warn,
        _ if s.device_error.is_some() => Tone::Bad,
        _ => Tone::Idle,
    };
    let name = s
        .device_name
        .clone()
        .or_else(|| s.target_display_name.clone())
        .unwrap_or_else(|| t("app.dash.noDevice"));
    let detail = [
        Some(s.device_kind.clone()).filter(|k| !k.is_empty()),
        s.device_id.clone(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let note = if let Some(e) = &s.device_error {
        Some(e.clone())
    } else {
        (s.retry_attempt > 0).then(|| {
            tf(
                "app.dash.retryIn",
                &[
                    ("attempt", &s.retry_attempt.to_string()),
                    ("secs", &s.retry_countdown_secs.to_string()),
                ],
            )
        })
    };
    Device {
        photo: crate::photos::for_device(&name),
        name,
        tone,
        idle: !matches!(tone, Tone::Good | Tone::Warn),
        state: state_name(&s.state),
        detail,
        battery: (s.battery > 0.0).then_some(s.battery),
        note,
    }
}

/// The light and words for the daemon's connection, as the sidebar and the
/// dashboard show them.
pub fn connection_summary(snap: &Snapshot) -> (Tone, String) {
    // "Engine" and its states, as the web app's status pill words them.
    let engine = t("daemon.titlePrefix");
    match &snap.connection {
        Connection::Connecting => (Tone::Idle, format!("{engine} · {}", t("daemon.stateConnecting"))),
        Connection::Connected => (
            Tone::Good,
            match &snap.version {
                Some(v) => format!("{engine} {}", v.daemon_version),
                None => engine,
            },
        ),
        Connection::Unauthorized(_) => (Tone::Bad, format!("{engine} · {}", t("daemon.stateError"))),
        Connection::Incompatible { daemon } => (Tone::Warn, format!("{engine} · {} {daemon}", t("daemon.protocol"))),
        Connection::Unreachable(_) => (Tone::Bad, format!("{engine} · {}", t("daemon.stateDisconnected"))),
    }
}

/// Above every page while the engine can't be used: what is wrong and what
/// happens next, so a page waiting on it isn't left saying "Loading…".
/// Nothing while connecting (a moment at start) or connected.
pub fn engine_banner(snap: &Snapshot) -> Vec<El> {
    use threers::ui::view::vstack;
    let (tone, title, detail) = match &snap.connection {
        Connection::Connecting | Connection::Connected => return vec![],
        Connection::Unreachable(e) => (
            Tone::Bad,
            t("daemon.stateChangeDisconnected"),
            match crate::daemon::said(e) {
                // In words of its own.
                said if said != *e && !said.eq_ignore_ascii_case(e) => said,
                _ => tf("daemon.unreachable", &[("error", e)]),
            },
        ),
        Connection::Unauthorized(e) => (Tone::Bad, t("daemon.authFailed"), e.clone()),
        Connection::Incompatible { daemon } => (
            Tone::Warn,
            tf("app.engine.incompatible", &[("daemon", &daemon.to_string())]),
            String::new(),
        ),
    };
    let [r, g, b, _] = tone.color();
    let wash = |a: f32| widgets::css_rgba([r, g, b, a]);
    let mut words = vec![text(title).bold().wraps()];
    if !detail.is_empty() {
        words.push(note_el(detail, Token::SecondaryText));
    }
    vec![
        hstack(
            widgets::Space::M,
            [
                dot_el(tone),
                vstack(widgets::Space::XXS, words)
                    .alignment(threers::ui::view::HorizontalAlignment::Leading)
                    .fill_width(),
            ],
        )
        .padding(widgets::Space::M)
        .corner_radius(8.0)
        // As threers' callouts: a little of its colour, and a line of it.
        .fixed_color("background", &wash(0.1))
        .fixed_color("border-color", &wash(0.45))
        .css("border: 1px solid; margin: 16px 32px 0")
        .semantics(Semantics::new(Role::Status).live().label(t("daemon.connection"))),
    ]
}

/// The scores shown, 0–100: the snapshot's field and its name's i18n key.
const SCORES: [(&str, &str); 7] = [
    ("focus", "app.dash.focus"),
    ("relaxation", "dashboard.relaxation"),
    ("engagement", "dashboard.engagement"),
    ("meditation", "dashboard.meditation"),
    ("mood", "dashboard.mood"),
    ("cognitive_load", "dashboard.cognitiveLoad"),
    ("drowsiness", "dashboard.drowsiness"),
];

/// The bands, as relative powers averaged over the channels in use.
const BANDS: [(&str, &str); 5] = [
    ("rel_delta", "sd.delta"),
    ("rel_theta", "sd.theta"),
    ("rel_alpha", "sd.alpha"),
    ("rel_beta", "sd.beta"),
    ("rel_gamma", "sd.gamma"),
];

/// The scores drawn as trends.
const TRENDS: [&str; 2] = ["focus", "relaxation"];

/// The scores averaged over the recording so far, on the Now card.
const SO_FAR: [(&str, &str); 3] = [
    ("focus", "app.dash.focus"),
    ("relaxation", "dashboard.relaxation"),
    ("mood", "dashboard.mood"),
];

/// How many readings a trend keeps (a poll each ~1.5 s: a few minutes).
const TREND_LEN: usize = 160;

/// What the screen keeps between polls: recent readings of the trends.
#[derive(Debug, Default)]
pub struct State {
    trends: [VecDeque<f32>; 2],
    /// This recording's readings so far, summed, and how many: per [`SO_FAR`].
    so_far: [(f64, u32); 3],
    last: Option<f64>,
    /// The device connected, and since when.
    since: Option<(String, std::time::Instant)>,
    /// A question about the recordings, being typed.
    pub ask: String,
    /// The dropdown under it, best first (`/v1/llm/suggest-related/stream`):
    /// questions with the words typed at once, then by meaning; nothing
    /// typed, the most asked and some to start with.
    pub related: Vec<Suggestion>,
    /// Which list it is: `quick` (by the words) or `meaning`.
    pub related_kind: String,
    /// The one picked with the arrow keys.
    pub related_at: Option<usize>,
    /// Escape put them away (until the next keystroke).
    pub hide_related: bool,
}

pub use super::ask_dropdown::Suggestion;

/// The dropdown's stream, by its tag.
pub const T_RELATED: &str = "live.related";

impl State {
    /// The questions for what is in the box now, streamed: the quick list
    /// at once, the list by meaning after it (the stream's events for older
    /// text are dropped).
    fn ask_related(&self) -> Vec<crate::daemon::Request> {
        vec![super::ask_dropdown::stream(&self.ask, T_RELATED)]
    }

    /// The box changed: the dropdown follows it, on each keystroke.
    pub fn typed(&mut self, v: String) -> Vec<crate::daemon::Request> {
        self.ask = v;
        self.hide_related = false;
        self.related_at = None;
        self.ask_related()
    }

    /// The box got the keyboard: the dropdown opens (with nothing typed, the
    /// most asked questions and some to start with).
    pub fn focused(&mut self) -> Vec<crate::daemon::Request> {
        self.hide_related = false;
        self.ask_related()
    }

    /// An event of the dropdown's stream.
    pub fn streamed(&mut self, s: &crate::daemon::Streamed) {
        let crate::daemon::StreamEvent::Data(v) = &s.event else {
            return;
        };
        if s.tag != T_RELATED {
            return;
        }
        // (the one picked stays picked, when it is still there)
        let picked = self
            .related_at
            .and_then(|i| self.related.get(i))
            .map(|q| q.text.clone());
        let mut d = super::ask_dropdown::Dropdown {
            list: std::mem::take(&mut self.related),
            kind: std::mem::take(&mut self.related_kind),
        };
        d.take(v, &self.ask);
        self.related = d.list;
        self.related_kind = d.kind;
        self.related_at = picked.and_then(|p| self.related.iter().position(|q| q.text == p));
    }

    /// The questions shown under the box (none once put away).
    pub fn shown_related(&self) -> &[Suggestion] {
        if self.hide_related { &[] } else { &self.related }
    }

    /// Up / Down: the next or the one before; up from the first, none.
    pub fn step_related(&mut self, down: bool) {
        let n = self.shown_related().len();
        if n == 0 {
            return;
        }
        self.related_at = match (self.related_at, down) {
            (None, true) => Some(0),
            (Some(i), true) => Some((i + 1).min(n - 1)),
            (Some(0) | None, false) => None,
            (Some(i), false) => Some(i - 1),
        };
    }

    /// The one picked, else the first (Tab's).
    pub fn picked_related(&self) -> Option<String> {
        let shown = self.shown_related();
        shown.get(self.related_at.unwrap_or(0)).map(|q| q.text.clone())
    }

    /// Where the session is: when the device connected, for how long it records.
    pub fn observe_status(&mut self, s: Option<&skill_daemon_common::StatusResponse>) {
        let on = s.filter(|s| matches!(s.state.as_str(), "connected" | "streaming"));
        let name = on.map(|s| s.device_name.clone().unwrap_or_default());
        match (name, &self.since) {
            (Some(n), Some((was, _))) if *was == n => {}
            (Some(n), _) => {
                self.since = Some((n, std::time::Instant::now()));
                self.so_far = Default::default();
            }
            (None, _) => self.since = None,
        }
    }

    /// A poll's live reading (`latest-bands`): each trend takes its score,
    /// once per reading (a poll may see the same one twice).
    pub fn observe(&mut self, bands: Option<&Value>) {
        let Some(b) = bands.filter(|b| b.is_object()) else {
            return;
        };
        let at = b["timestamp"].as_f64();
        if at.is_some() && at == self.last {
            return;
        }
        // Another recording's: a line of its own.
        const GAP: f64 = 15.0;
        if at.zip(self.last).is_some_and(|(a, b)| (a - b).abs() > GAP) {
            self.trends.iter_mut().for_each(|t| t.clear());
            self.so_far = Default::default();
        }
        self.last = at;
        for (trend, key) in self.trends.iter_mut().zip(TRENDS) {
            if let Some(v) = b[key].as_f64() {
                trend.push_back(v as f32);
                if trend.len() > TREND_LEN {
                    trend.pop_front();
                }
            }
        }
        for ((sum, n), (key, _)) in self.so_far.iter_mut().zip(SO_FAR) {
            if let Some(v) = b[key].as_f64().filter(|v| v.is_finite()) {
                *sum += v;
                *n += 1;
            }
        }
    }
}

/// What the brain is doing, while the device streams.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Live {
    /// One word for the state of mind now, and a sentence on it.
    pub summary: Option<(String, String)>,
    /// Which scores these are.
    pub keys: Vec<&'static str>,
    /// Each score's name and value, 0–100.
    pub scores: Vec<(String, f64)>,
    /// Each band's name and share of the power, 0–1.
    pub bands: Vec<(String, f64)>,
    /// Heart rate and variability, when the device has a PPG sensor.
    pub heart: Vec<(String, String)>,
    /// The trends' names and recent readings.
    pub trends: Vec<(String, Vec<f32>)>,
}

/// The screen: the cards, and the live readings while there are any.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    /// Another NeuroSkill's engine answers (its version), and whether it is
    /// being stopped for this app's own.
    pub foreign_engine: Option<(String, bool)>,
    /// The app stopped on a mistake last time: its report's path.
    pub crashed: Option<String>,
    pub cards: Vec<Card>,
    pub live: Option<Live>,
    /// The headset, for the column at the top (as the web app's).
    pub device: Option<Device>,
    /// What is happening now, and the one thing to do.
    pub now: super::live_now::Now,
    /// What there is to connect to and let go of.
    pub list: super::live_devices::Model,
    /// The question box's suggestions, and the one picked.
    pub related: Vec<Suggestion>,
    pub related_at: Option<usize>,
    /// Something is typed, so how likely each is means something (with
    /// nothing typed they are offered, not guessed at).
    pub related_likely: bool,
}

/// The headset as the status column shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub name: String,
    pub tone: Tone,
    pub state: String,
    /// Nothing connected, nor on its way.
    pub idle: bool,
    /// Its kind and id, under its name.
    pub detail: String,
    pub battery: Option<f32>,
    /// A retry under way, or what went wrong.
    pub note: Option<String>,
    /// Its photo's file (see [`crate::photos`]).
    pub photo: Option<&'static str>,
}

pub fn model(s: &State, snap: &Snapshot, auto_off: &[String]) -> Model {
    let list = super::live_devices::model(snap, auto_off);
    // (none while no sensor touches the skin: they would be noise)
    let live = snap
        .read(polled::LATEST_BANDS)
        .and_then(|b| live(s, b))
        .filter(|_| !worn_off(snap));
    Model {
        foreign_engine: None,
        crashed: None,
        cards: cards(snap),
        device: snap.status.as_ref().map(device),
        now: {
            let known: Vec<(String, String, bool)> = (list.mine.iter())
                .filter_map(|r| r.auto.as_ref().map(|(id, _)| (id.clone(), r.name.clone(), r.ready)))
                .collect();
            let mut now = super::live_now::model(
                snap.status.as_ref(),
                s.since.as_ref().map(|(_, at)| at.elapsed()),
                &known,
            );
            // The state of mind, and how focus has gone lately, on the card.
            if let Some(l) = &live {
                now.mind = l.summary.clone();
                now.focus = s.trends[0].iter().copied().collect();
                // (a few readings in: an average of one is the reading)
                now.so_far = (s.so_far.iter().zip(SO_FAR))
                    .filter(|((_, n), _)| *n >= 5)
                    .map(|((sum, n), (key, name))| (key, t(name), sum / f64::from(*n)))
                    .collect();
            }
            now
        },
        live,
        list,
        related: s.shown_related().to_vec(),
        related_at: s.related_at,
        related_likely: s.ask.trim().chars().count() >= 3,
    }
}

/// The live readings in a `latest-bands` snapshot (`None` before the first).
fn live(s: &State, b: &Value) -> Option<Live> {
    if !b.is_object() {
        return None;
    }
    let keys = SCORES
        .iter()
        .filter(|(k, _)| b[*k].is_f64() || b[*k].is_number())
        .map(|(k, _)| *k)
        .collect();
    let scores: Vec<(String, f64)> = SCORES
        .iter()
        .filter_map(|(k, name)| b[*k].as_f64().map(|v| (t(name), v)))
        .collect();
    // The channels in use, their relative powers averaged.
    let excluded: Vec<u64> = b["excluded_channels"]
        .as_array()
        .map_or(vec![], |a| a.iter().filter_map(Value::as_u64).collect());
    let channels: Vec<&Value> = b["channels"].as_array().map_or(vec![], |a| {
        a.iter()
            .enumerate()
            .filter(|(i, _)| !excluded.contains(&(*i as u64)))
            .map(|(_, c)| c)
            .collect()
    });
    let bands = if channels.is_empty() {
        vec![]
    } else {
        BANDS
            .iter()
            .map(|(k, name)| {
                let sum: f64 = channels.iter().filter_map(|c| c[*k].as_f64()).sum();
                (t(name), sum / channels.len() as f64)
            })
            .collect()
    };
    let mut heart = vec![];
    if let Some(hr) = b["hr"].as_f64() {
        heart.push((t("dashboard.hr"), format!("{hr:.0} bpm")));
    }
    if let Some(v) = b["rmssd"].as_f64() {
        heart.push((t("dashboard.rmssd"), format!("{} ms", crate::format::decimal(v, 0))));
    }
    if let Some(v) = b["stress_index"].as_f64() {
        heart.push((t("dashboard.stressIndex"), crate::format::decimal(v, 0)));
    }
    let names = [t("app.dash.focus"), t("dashboard.relaxation")];
    let trends = names
        .into_iter()
        .zip(&s.trends)
        .filter(|(_, v)| v.len() >= 2)
        .map(|(name, v)| (name, v.iter().copied().collect()))
        .collect();
    (!scores.is_empty() || !bands.is_empty()).then_some(Live {
        summary: summary(b),
        keys,
        scores,
        bands,
        heart,
        trends,
    })
}

/// Whether the device's EEG reads nothing at all (it is not on the head).
fn worn_off(snap: &Snapshot) -> bool {
    snap.status.as_ref().is_some_and(|s| {
        !s.channel_quality.is_empty() && s.channel_quality.iter().all(|q| !matches!(q.as_str(), "good" | "fair"))
    })
}

/// The state of mind in one word and a sentence, from the scores (0–100).
fn summary(b: &Value) -> Option<(String, String)> {
    let at = |k: &str| b[k].as_f64();
    let (focus, calm) = (at("focus")?, at("relaxation").unwrap_or(0.0));
    let (tired, load) = (at("drowsiness").unwrap_or(0.0), at("cognitive_load").unwrap_or(0.0));
    Some(mind(focus, calm, tired, load))
}

/// A state of mind in one word and a sentence, from scores of 0–100: how
/// focused, calm, tired and loaded. Live's now, a recording's on average.
pub fn mind(focus: f64, calm: f64, tired: f64, load: f64) -> (String, String) {
    let key = match () {
        () if tired >= 60.0 => "drowsy",
        () if load >= 70.0 => "load",
        () if focus >= 60.0 && calm >= 50.0 => "flow",
        () if focus >= 60.0 => "focused",
        () if calm >= 60.0 => "calm",
        () => "steady",
    };
    (t(&format!("app.mind.{key}")), t(&format!("app.mind.{key}Said")))
}

/// A device state in words (`connected` → "Connected"); one without a
/// name, as it is.
fn state_name(state: &str) -> String {
    let key = match state {
        "connected" | "streaming" => "dashboard.connected",
        "disconnected" => "dashboard.disconnected",
        "scanning" => "dashboard.scanning",
        "connecting" => "dashboard.connecting",
        "bt_off" => "dashboard.bluetoothUnavailable",
        other => return other.replace('_', " "),
    };
    t(key)
}

fn cards(snap: &Snapshot) -> Vec<Card> {
    let (tone, headline) = connection_summary(snap);
    let mut daemon = Card {
        title: t("daemon.connection"),
        tone,
        headline,
        rows: vec![],
        channels: vec![],
    };
    if !snap.base_url.is_empty() {
        daemon.row(&t("app.dash.address"), &snap.base_url);
    }
    if let Some(v) = &snap.version {
        daemon.row(&t("daemon.version"), &v.daemon_version);
        daemon.row(
            &t("daemon.protocol"),
            tf(
                "app.dash.appSpeaks",
                &[
                    ("daemon", &v.protocol_version.to_string()),
                    ("app", &skill_daemon_common::PROTOCOL_VERSION.to_string()),
                ],
            ),
        );
    }
    if let Some(ms) = snap.latency_ms {
        daemon.row(&t("daemon.latency"), format!("{ms} ms"));
    }
    if let Connection::Unauthorized(why) | Connection::Unreachable(why) = &snap.connection {
        daemon.row(&t("app.dash.error"), why);
    }

    vec![daemon]
}

pub fn view(m: &Model) -> Vec<El> {
    // While the device streams, what the brain is doing comes first.
    let live = m.live.as_ref().map(live_cards).unwrap_or_default();
    let streaming = !live.is_empty();
    let mut cards = live;
    // The engine says it is fine in the title bar: its card is for when it is not.
    let shown: Vec<&Card> = m
        .cards
        .iter()
        .filter(|c| !(c.title == t("daemon.connection") && c.tone == Tone::Good))
        .collect();
    let others = shown.len();
    for c in shown {
        let mut b = vec![hstack(
            widgets::Space::S,
            [dot_el(c.tone), text(c.headline.as_str()).css("font-size: 16px").bold()],
        )];
        b.extend(c.rows.iter().map(|(label, value)| row_el(label, value)));
        // A pill each, so a cap of 32 fits; those not good say what they are.
        b.extend((!c.channels.is_empty()).then(|| {
            flow_el(c.channels.iter().map(|(name, quality, tone)| {
                use threers::ui::view::{Tint, pill};
                let (tint, shown) = match tone {
                    Tone::Good => (Tint::Success, name.clone()),
                    Tone::Warn => (Tint::Warning, format!("{name} · {quality}")),
                    Tone::Bad => (Tint::Destructive, format!("{name} · {quality}")),
                    Tone::Idle => (Tint::Neutral, format!("{name} · {quality}")),
                };
                pill(shown, tint).semantics(Semantics::new(Role::StaticText).label(format!("{name}: {quality}")))
            }))
        }));
        cards.push(titled(&c.title, b));
    }
    // One alone as wide as the column.
    let cards = match cards.len() {
        1 => cards.remove(0).fill_width(),
        // In two columns, each as long as it is: the scores beside all the
        // rest, the engine's own (when shown) last of the first.
        _ if streaming => {
            let mut rest = cards.split_off(1);
            if others > 0 {
                let engine = rest.len() - others;
                cards.push(rest.remove(engine));
            }
            let column = |c: Vec<El>| {
                vstack(widgets::Space::L, c)
                    .alignment(threers::ui::view::HorizontalAlignment::Leading)
                    .css("min-width: 0")
            };
            let rest = column(std::mem::take(&mut rest));
            adaptive_grid(300.0, widgets::Space::L, [column(cards), rest])
        }
        _ => adaptive_grid(300.0, widgets::Space::L, cards),
    };
    // One column down the middle, as the web app's narrow Live window.
    vec![
        vstack(
            widgets::Space::L,
            [title_bar(crate::pages::Route::Dashboard.title(), "", [])]
                .into_iter()
                // What is happening now and what to do; a question about it;
                // what the brain is doing; then the devices, the new last.
                .chain(m.crashed.as_deref().map(crashed))
                .chain(m.foreign_engine.as_ref().map(|(v, busy)| foreign_engine(v, *busy)))
                .chain(m.device.as_ref().map(|_| super::live_now::view(&m.now)))
                .chain(m.device.as_ref().map(|_| ask(m)))
                .chain([cards])
                .chain(
                    m.device
                        .as_ref()
                        .filter(|_| !m.now.first_run)
                        .map(|_| super::live_devices::mine(&m.list)),
                )
                .chain(
                    m.device
                        .as_ref()
                        .map(|_| super::live_devices::new(&m.list, !m.now.first_run, streaming)),
                ),
        )
        .alignment(threers::ui::view::HorizontalAlignment::Leading)
        .css("align-self: center; width: 100%; max-width: 760px"),
    ]
}

/// A question about the recordings, answered in Ask; under it, questions
/// meaning much the same (by a small embedding model, in the engine), one
/// click (or ↑↓ and Enter) to ask, Tab to take into the box, Escape to put
/// them away.
fn ask(m: &Model) -> El {
    use crate::shell::Shell;
    use threers::ui::binding::Binding;
    use threers::ui::input::{Event, Phase};
    use threers::ui::view::{button, text_field};
    let question = Binding::new(
        |s: &Shell| state(s).ask.clone(),
        |s: &mut Shell, v| {
            for r in state_mut(s).typed(v) {
                s.send(r);
            }
        },
    );
    // (Enter is the handler's, not `on_submit`'s: the field submits what is
    // typed before a key handler sees it, which asked the typed words over
    // the question picked)
    let field = text_field(t("app.live.askPlaceholder"), question)
        .fill_width()
        .after_build(|_, input, _, node| {
            input.on(node, Phase::Capture, |s: &mut Shell, _, e, cx| {
                // The keyboard in the box: its dropdown, at once.
                if matches!(e, Event::Focus) {
                    for r in state_mut(s).focused() {
                        s.send(r);
                    }
                    return;
                }
                let Event::Key { key, modifiers } = e else { return };
                let any = !state_mut(s).shown_related().is_empty();
                match key.as_str() {
                    "ArrowDown" | "ArrowUp" if any => state_mut(s).step_related(key == "ArrowDown"),
                    "Enter" if !modifiers.shift => {
                        // The question picked, else what is typed.
                        if let Some(q) = state_mut(s).related_at.and_then(|_| state_mut(s).picked_related()) {
                            state_mut(s).ask = q;
                        }
                        ask_about_data(s);
                    }
                    "Tab" if any && !modifiers.shift => {
                        if let Some(q) = state_mut(s).picked_related() {
                            state_mut(s).ask = q;
                            state_mut(s).hide_related = true;
                        }
                    }
                    "Escape" if any => state_mut(s).hide_related = true,
                    _ => return,
                }
                cx.prevent_default();
                cx.stop_propagation();
            });
        });
    let row = hstack(
        widgets::Space::S,
        [
            field,
            button(t("app.live.ask"), |s: &mut Shell| ask_about_data(s))
                .button_style(threers::ui::components::ButtonKind::Primary),
        ],
    )
    .vertical_alignment(threers::ui::view::VerticalAlignment::Center)
    .fill_width();
    let mut parts = vec![row];
    if !m.related.is_empty() {
        parts.push(related_el(&m.related, m.related_at, m.related_likely));
    }
    vstack(widgets::Space::XS, parts)
        .fill_width()
        .semantics(Semantics::new(Role::Group).label(t("app.live.ask")))
}

/// The dropdown, a row each, best first (see `ask_dropdown`); the first
/// (or picked) takes Tab, a click asks it.
fn related_el(related: &[Suggestion], at: Option<usize>, likely_shown: bool) -> El {
    use super::ask_dropdown::{RowLooks, list, row};
    let rows = related.iter().enumerate().map(|(i, q)| {
        let looks = RowLooks {
            tab: at.unwrap_or(0) == i,
            picked: at == Some(i),
            likely: likely_shown,
        };
        row(q, looks, |s: &mut crate::shell::Shell, question| {
            state_mut(s).ask = question;
            ask_about_data(s);
        })
    });
    list(rows.collect())
}

/// A card titled `title` (a region named so) of `children`.
fn titled(title: &str, children: Vec<El>) -> El {
    inset_group(title, children)
        .css("align-self: stretch")
        .semantics(Semantics::new(Role::Region).label(title))
}

/// The app stopped on a mistake last time: said, the report to show.
fn crashed(path: &str) -> El {
    let path = path.to_string();
    inset_group(
        "",
        [
            hstack(
                widgets::Space::S,
                [
                    dot_el(Tone::Warn),
                    text(t("app.crash.title")).css("font-size: 16px").bold(),
                ],
            ),
            text(t("app.crash.body")).wraps(),
            flow_el([
                threers::ui::view::button(t("app.crash.show"), move |_: &mut crate::shell::Shell| {
                    crate::files::reveal(&path);
                }),
                threers::ui::view::button(t("common.close"), |s: &mut crate::shell::Shell| {
                    s.ask_app(crate::shell::AppRequest::DismissCrash);
                })
                .button_style(threers::ui::components::ButtonKind::Plain),
            ]),
        ],
    )
    .css("align-self: stretch")
    .semantics(Semantics::new(Role::Region).label(t("app.crash.title")))
}

/// Another NeuroSkill's engine holds the address (an older app still
/// open, most likely): what that means, and taking over from it.
fn foreign_engine(version: &str, busy: bool) -> El {
    let mine = env!("CARGO_PKG_VERSION");
    let said = if version == mine {
        tf("app.engine.foreignSame", &[("version", version)])
    } else {
        tf("app.engine.foreignOther", &[("version", version), ("mine", mine)])
    };
    let act: El = if busy {
        widgets::muted_el(t("app.engine.takingOver"))
    } else {
        threers::ui::view::button(t("app.engine.takeOver"), |s: &mut crate::shell::Shell| {
            s.ask_app(crate::shell::AppRequest::TakeOverEngine);
        })
        .button_style(threers::ui::components::ButtonKind::Primary)
    };
    inset_group(
        "",
        [
            hstack(
                widgets::Space::S,
                [
                    dot_el(Tone::Warn),
                    text(t("app.engine.foreignTitle")).css("font-size: 16px").bold(),
                ],
            ),
            text(said).wraps(),
            act,
        ],
    )
    .css("align-self: stretch")
    .semantics(Semantics::new(Role::Region).label(t("app.engine.foreignTitle")))
}

/// The live readings: the scores and the bands as bars, the heart, the trends.
fn live_cards(live: &Live) -> Vec<El> {
    let mut out = vec![];
    // (the state of mind in a word is on the Now card, above)
    let bars = |rows: &[(String, f64)], keys: &[&str], shown: &dyn Fn(f64) -> String, fraction: &dyn Fn(f64) -> f32| {
        rows.iter()
            .zip(keys)
            .flat_map(|((name, v), key)| {
                let colour = widgets::color::METRIC(key);
                [row_el(name, &shown(*v)), widgets::meter_el(fraction(*v), colour)]
            })
            .collect::<Vec<_>>()
    };
    if !live.scores.is_empty() {
        out.push(titled(
            &t("dashboard.brainState"),
            bars(&live.scores, &live.keys, &|v| format!("{v:.0}"), &|v| {
                (v / 100.0) as f32
            }),
        ));
    }
    if !live.bands.is_empty() {
        out.push(titled(
            &t("dashboard.bandPowers"),
            bars(
                &live.bands,
                &BANDS.map(|(k, _)| k),
                &|v| format!("{:.0}%", v * 100.0),
                &|v| v as f32,
            ),
        ));
    }
    if !live.heart.is_empty() {
        out.push(titled(
            &t("dashboard.ppgMetrics"),
            live.heart.iter().map(|(label, value)| row_el(label, value)).collect(),
        ));
    }
    if !live.trends.is_empty() {
        out.push(titled(
            &t("app.dash.trend"),
            live.trends
                .iter()
                .flat_map(|(name, values)| {
                    let key = SCORES.iter().find(|(_, n)| t(n) == *name).map_or("", |(k, _)| *k);
                    [
                        note_el(name.as_str(), Token::SecondaryText),
                        // (scores run 0–100: a steady one is drawn at its level)
                        widgets::trend_between_el(name.as_str(), values.clone(), 40.0, key, Some((0.0, 100.0))),
                    ]
                })
                .collect(),
        ));
    }
    out
}

page_state!();

/// Live's question about the recordings: asked in a new conversation in
/// Ask, which it opens.
pub fn ask_about_data(s: &mut Shell) {
    let question = std::mem::take(&mut state_mut(s).ask).trim().to_string();
    state_mut(s).related.clear();
    state_mut(s).related_at = None;
    if question.is_empty() {
        return;
    }
    s.msg(crate::pages::chat::Msg::NewChat);
    crate::pages::chat::state_mut(s).draft = question;
    s.msg(crate::pages::chat::Msg::Send);
    s.navigate(Route::Chat);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::test_support::connected;

    fn related(kind: &str, draft: &str, list: &[(&str, &str, u32, f32)]) -> crate::daemon::Streamed {
        crate::daemon::Streamed {
            tag: T_RELATED,
            event: crate::daemon::StreamEvent::Data(serde_json::json!({
                "kind": kind,
                "draft": draft,
                "suggestions": list
                    .iter()
                    .map(|(t, s, n, l)| serde_json::json!({ "text": t, "source": s, "times": n, "likely": l }))
                    .collect::<Vec<_>>(),
            })),
        }
    }

    /// The recording's averages: from its fifth reading, each reading once,
    /// and begun again for another recording.
    #[test]
    fn the_recording_is_averaged_so_far() {
        let mut s = State::default();
        for (i, f) in [10.0, 20.0, 30.0, 40.0, 50.0, 50.0].iter().enumerate() {
            s.observe(Some(
                &serde_json::json!({ "timestamp": i as f64, "focus": f, "mood": 60.0 }),
            ));
        }
        s.observe(Some(&serde_json::json!({ "timestamp": 5.0, "focus": 99.0 })));
        assert_eq!(s.so_far[0], (200.0, 6), "the same reading once");
        assert_eq!(s.so_far[1].1, 0, "no relaxation read");
        s.observe(Some(&serde_json::json!({ "timestamp": 500.0, "focus": 70.0 })));
        assert_eq!(s.so_far[0], (70.0, 1), "another recording begins again");
    }

    /// The dropdown streams: the words' matches, then by meaning (which
    /// replaces them, unless it found nothing); events for older text are
    /// dropped; focus opens it with nothing typed; the arrows pick, Escape
    /// puts it away.
    #[test]
    fn the_ask_box_dropdown_streams_its_tiers() {
        let mut s = State::default();
        let sent = s.focused();
        assert!(format!("{sent:?}").contains("suggest-related/stream"), "{sent:?}");
        s.streamed(&related(
            "quick",
            "",
            &[
                ("Why can't I focus?", "history", 4, 0.7),
                ("Summarize my day.", "idea", 0, 0.3),
            ],
        ));
        assert_eq!(s.shown_related().len(), 2, "the most asked, before anything is typed");
        assert_eq!(s.shown_related()[0].times, 4);

        s.typed("am I conc".into());
        s.streamed(&related("quick", "am I con", &[("stale", "bank", 0, 1.0)]));
        assert_eq!(
            s.shown_related()[0].text,
            "Why can't I focus?",
            "older text's events are dropped"
        );
        s.streamed(&related("quick", "am I conc", &[("How focused am I?", "bank", 0, 1.0)]));
        assert_eq!(s.related_kind, "quick");
        s.streamed(&related("warming", "am I conc", &[]));
        assert_eq!(s.shown_related().len(), 1, "the quick list stays while the model loads");
        s.streamed(&related(
            "meaning",
            "am I conc",
            &[
                ("How focused am I right now?", "idea", 0, 0.6),
                ("How focused was I today?", "history", 2, 0.4),
            ],
        ));
        assert_eq!(s.related_kind, "meaning");
        assert_eq!(s.shown_related().len(), 2);
        assert!((s.shown_related()[0].likely - 0.6).abs() < 1e-6);
        s.streamed(&related("meaning", "am I conc", &[]));
        assert_eq!(s.shown_related().len(), 2, "nothing by meaning: what there is stays");

        assert_eq!(
            s.picked_related().as_deref(),
            Some("How focused am I right now?"),
            "Tab's: the first"
        );
        for _ in 0..3 {
            s.step_related(true);
        }
        assert_eq!(s.related_at, Some(1), "stops at the last");
        s.step_related(false);
        s.step_related(false);
        assert_eq!(s.related_at, None, "up from the first: none");
        s.hide_related = true;
        assert!(s.shown_related().is_empty());
        s.typed("am I conce".into());
        assert!(!s.hide_related, "the next keystroke shows them again");
    }

    /// While the device streams: the scores, the bands averaged over the
    /// channels in use, the heart when there is a PPG, and the trends, a
    /// reading once however often it is polled.
    #[test]
    fn the_live_readings_while_streaming() {
        crate::i18n::set_language("en");
        let reading = |at: f64, focus: f64| {
            serde_json::json!({
                "timestamp": at,
                "focus": focus, "relaxation": 40.0, "mood": 55.5,
                "excluded_channels": [2],
                "channels": [
                    { "rel_delta": 0.2, "rel_theta": 0.2, "rel_alpha": 0.4, "rel_beta": 0.1, "rel_gamma": 0.1 },
                    { "rel_delta": 0.4, "rel_theta": 0.2, "rel_alpha": 0.2, "rel_beta": 0.1, "rel_gamma": 0.1 },
                    { "rel_delta": 1.0, "rel_theta": 0.0, "rel_alpha": 0.0, "rel_beta": 0.0, "rel_gamma": 0.0 },
                ],
                "hr": 61.4,
            })
        };
        let mut s = State::default();
        let mut snap = connected();
        for (at, focus) in [(1.0, 70.0), (1.0, 70.0), (2.0, 72.0)] {
            snap.reads.insert(polled::LATEST_BANDS, reading(at, focus));
            s.observe(snap.read(polled::LATEST_BANDS));
        }
        let live = model(&s, &snap, &[]).live.expect("live");
        assert_eq!(live.scores[0], ("Focus".to_string(), 72.0));
        assert!(live.scores.iter().any(|(n, v)| n == "Mood" && *v == 55.5));
        // α over the two channels in use, not the excluded third.
        let alpha = live.bands.iter().find(|(n, _)| n.contains("Alpha")).unwrap().1;
        assert!((alpha - 0.3).abs() < 1e-9, "{alpha}");
        assert_eq!(live.heart, [("Heart Rate".to_string(), "61 bpm".to_string())]);
        // Three polls, two readings: one point each.
        assert_eq!(live.trends[0], ("Focus".to_string(), vec![70.0, 72.0]));
        // Long after, it is another recording's.
        s.observe(Some(&reading(100.0, 10.0)));
        s.observe(Some(&reading(101.0, 11.0)));
        assert_eq!(s.trends[0], [10.0, 11.0]);
        // Before any reading, no live cards.
        assert!(model(&State::default(), &connected(), &[]).live.is_none());
    }

    #[test]
    fn cards_follow_the_daemon() {
        crate::i18n::set_language("en");
        let shown = cards(&connected());
        assert_eq!(
            shown.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(),
            ["Engine"],
            "the headset and its signal are the card above them"
        );
        assert_eq!(shown[0].tone, Tone::Good);
        let d = device(connected().status.as_ref().unwrap());
        assert_eq!(
            (d.name.as_str(), d.tone, d.photo),
            ("Muse S", Tone::Good, Some("muse-s-gen1.png"))
        );

        let down = Snapshot {
            connection: Connection::Unreachable("connection refused".into()),
            ..Snapshot::default()
        };
        let shown = cards(&down);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].tone, Tone::Bad);
        assert!(
            shown[0]
                .rows
                .iter()
                .any(|(l, v)| l == "Error" && v == "connection refused")
        );
    }
}
