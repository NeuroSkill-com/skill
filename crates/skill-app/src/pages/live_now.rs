// SPDX-License-Identifier: GPL-3.0-only
//! The top of Live: what is happening now, in one line, and the one thing to
//! do about it. While a device connects, the steps it is through; while it
//! records, its electrodes on a head and how to fix the ones that read badly;
//! with no device yet, how to set one up.

use std::time::Duration;

use serde_json::json;
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{El as ViewEl, HorizontalAlignment, VerticalAlignment, button, hstack, text, vstack};
use threers::ui::{Role, Semantics};

use skill_daemon_common::StatusResponse;

use crate::daemon::Request;
use crate::i18n::{t, tf};
use crate::pages::{Action, Route, settings};
use crate::shell::Shell;
use crate::widgets::{self, El, Tone, dot_el, muted_el};

/// Where the session is, as the steps name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Nothing connected, nor on its way.
    Idle,
    Looking,
    Connecting,
    /// Connected; the electrodes not yet read (or not yet well).
    Checking,
    Recording,
}

/// The steps a connection goes through, in order.
const STEPS: [(Phase, &str); 4] = [
    (Phase::Looking, "app.now.step.looking"),
    (Phase::Connecting, "app.now.step.connecting"),
    (Phase::Checking, "app.now.step.checking"),
    (Phase::Recording, "app.now.step.recording"),
];

/// How long a new connection is said to be checking its signal, at most.
const CHECKING_FOR: Duration = Duration::from_secs(15);

/// What the one button does.
#[derive(Debug, Clone, PartialEq)]
pub enum Main {
    Stop,
    Cancel,
    Connect(String, String),
    /// Nothing known yet: Settings → Devices.
    SetUp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Now {
    pub phase: Phase,
    /// The device, by name (what is looked for, connecting or recording).
    pub name: Option<String>,
    pub photo: Option<&'static str>,
    /// How long it has recorded.
    pub for_secs: Option<u64>,
    /// The signal in words, and how good.
    pub signal: Option<(Tone, String)>,
    pub battery: Option<f32>,
    /// Its electrodes and their quality, to draw on the head.
    pub electrodes: Vec<(String, String)>,
    /// How it sits on the head.
    pub fit: super::head3d::Fit,
    /// What to do about the ones that read badly.
    pub advice: Option<String>,
    /// What went wrong, or when it tries again.
    pub note: Option<String>,
    pub main: Option<Main>,
    /// No device known yet.
    pub first_run: bool,
    /// Tried a few times and not there: what to try.
    pub stuck: bool,
    /// The state of mind now, in a word and a sentence (recording).
    pub mind: Option<(String, String)>,
    /// Focus lately, oldest first, 0–100.
    pub focus: Vec<f32>,
    /// The recording's scores so far, averaged: key, name, mean (0–100).
    pub so_far: Vec<(&'static str, String, f64)>,
    /// When the recording began (unix seconds).
    pub started: Option<i64>,
}

/// `since`: how long the device has been connected. `known`: the user's
/// devices, the likeliest first, and whether each is in range.
pub fn model(s: Option<&StatusResponse>, since: Option<Duration>, known: &[(String, String, bool)]) -> Now {
    let state = s.map_or("disconnected", |s| s.state.as_str());
    let name = s.and_then(|s| s.device_name.clone().or_else(|| s.target_display_name.clone()));
    let qualities: Vec<&str> = s.map_or(vec![], |s| s.channel_quality.iter().map(String::as_str).collect());
    let has_eeg = s.is_some_and(|s| s.eeg_channel_count > 0 || !s.channel_quality.is_empty());
    let read = qualities.iter().filter(|q| matches!(**q, "good" | "fair")).count();
    let retrying = s.is_some_and(|s| s.retry_attempt > 0);
    // How long it has recorded: from the recording's start (its file is named
    // by it), or since it was seen connected.
    let recorded = (s.and_then(|s| started(s.csv_path.as_deref()?)))
        .map(|at| Duration::from_secs((chrono::Utc::now().timestamp() - at).max(0) as u64))
        .or(since);
    let phase = match state {
        "connected" | "streaming" => {
            let early = recorded.is_none_or(|d| d < CHECKING_FOR);
            if has_eeg && (qualities.is_empty() || read == 0 && early) {
                Phase::Checking
            } else {
                Phase::Recording
            }
        }
        "connecting" => Phase::Connecting,
        "scanning" => Phase::Looking,
        _ if retrying => Phase::Looking,
        _ => Phase::Idle,
    };
    let on = matches!(phase, Phase::Checking | Phase::Recording);
    let electrodes: Vec<(String, String)> = match s {
        Some(s) if on && has_eeg => (s.channel_names.iter().enumerate())
            .map(|(i, n)| {
                let q = s.channel_quality.get(i).cloned().unwrap_or_else(|| "no_signal".into());
                (n.clone(), q)
            })
            .collect(),
        _ => vec![],
    };
    let bad: Vec<&str> = (electrodes.iter())
        .filter(|(_, q)| !matches!(q.as_str(), "good" | "fair"))
        .map(|(n, _)| n.as_str())
        .collect();
    let signal = (on && !electrodes.is_empty()).then(|| {
        let good = electrodes.iter().filter(|(_, q)| q == "good").count();
        match () {
            () if good == electrodes.len() => (Tone::Good, t("app.now.signalGood")),
            () if bad.is_empty() => (Tone::Warn, t("app.now.signalFair")),
            () => (Tone::Bad, t("app.now.signalPoor")),
        }
    });
    let note = match s {
        Some(s) if phase == Phase::Looking && s.retry_countdown_secs > 0 => {
            Some(tf("app.now.retryIn", &[("secs", &s.retry_countdown_secs.to_string())]))
        }
        Some(s) if !on => s.device_error.clone(),
        _ => None,
    };
    let here = known.iter().find(|(_, _, here)| *here);
    let main = match phase {
        Phase::Checking | Phase::Recording => Some(Main::Stop),
        Phase::Looking | Phase::Connecting => Some(Main::Cancel),
        Phase::Idle => match (here, known.first()) {
            (Some((id, name, _)), _) => Some(Main::Connect(id.clone(), name.clone())),
            (None, Some(_)) => None,
            (None, None) => Some(Main::SetUp),
        },
    };
    // Idle: the device it would connect to, or the latest.
    let name = name
        .filter(|_| phase != Phase::Idle)
        .or_else(|| here.or(known.first()).map(|(_, n, _)| n.clone()));
    Now {
        phase,
        photo: name.as_deref().and_then(crate::photos::for_device),
        for_secs: recorded.filter(|_| on).map(|d| d.as_secs()),
        signal,
        battery: s.map(|s| s.battery).filter(|b| on && *b > 0.0),
        advice: match bad.len() {
            0 => None,
            // (none reads: it is not on)
            n if n == electrodes.len() => Some(t("app.now.notWorn")),
            _ => Some(advice(s.map_or("", |s| s.device_kind.as_str()), &bad)),
        },
        fit: super::head3d::fit(
            s.map_or("", |s| s.device_kind.as_str()),
            &electrodes.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>(),
        ),
        electrodes,
        note,
        main,
        first_run: known.is_empty() && phase == Phase::Idle,
        stuck: matches!(phase, Phase::Looking | Phase::Connecting) && s.is_some_and(|s| s.retry_attempt >= 3),
        mind: None,
        focus: vec![],
        so_far: vec![],
        started: s.and_then(|s| started(s.csv_path.as_deref()?)).filter(|_| on),
        name,
    }
}

/// When a recording began, by its file's name (`exg_1795654770.csv`).
fn started(csv: &str) -> Option<i64> {
    let stem = std::path::Path::new(csv).file_stem()?.to_str()?;
    let at: i64 = stem.rsplit('_').next()?.parse().ok()?;
    (at > 1_000_000_000).then_some(at)
}

/// One plain thing to do about the `bad` of `n` electrodes.
pub fn advice_for(kind: &str, bad: &[&str], n: usize) -> String {
    match bad.len() {
        0 => String::new(),
        b if b == n => t("app.now.notWorn"),
        _ => advice(kind, bad),
    }
}

/// One plain thing to do about the electrodes that read badly.
fn advice(kind: &str, bad: &[&str]) -> String {
    let up = |c: &&str| c.to_ascii_uppercase();
    let ears = bad.iter().any(|c| matches!(up(c).as_str(), "TP9" | "TP10"));
    let forehead = bad.iter().any(|c| up(c).starts_with("FP") || up(c).starts_with("AF"));
    t(match () {
        () if forehead && (kind == "muse" || kind.is_empty()) => "app.now.fixForehead",
        () if ears => "app.now.fixEars",
        () if forehead => "app.now.fixForeheadCap",
        () => "app.now.fixOther",
    })
}

impl Main {
    fn label(&self) -> String {
        match self {
            Main::Stop => t("app.now.stop"),
            Main::Cancel => t("common.cancel"),
            Main::Connect(_, name) => tf("app.now.connectTo", &[("name", name)]),
            Main::SetUp => t("app.live.all"),
        }
    }

    fn run(&self, s: &mut Shell) {
        let post = |p: &str, body| Action::Daemon(Request::post(p, body));
        match self {
            Main::Stop | Main::Cancel => {
                for p in ["/v1/control/cancel-session", "/v1/control/cancel-retry"] {
                    s.perform(post(p, json!({})));
                }
            }
            Main::Connect(id, _) => s.perform(post("/v1/control/start-session", json!({ "target": id }))),
            Main::SetUp => {
                s.settings_msg(settings::Msg::Tab(settings::Tab::Devices));
                s.navigate(Route::Settings);
            }
        }
    }
}

pub fn view(n: &Now) -> El {
    if n.first_run {
        return first_run();
    }
    let (tone, said) = match n.phase {
        Phase::Recording => (Tone::Good, t("app.now.recording")),
        Phase::Checking => (Tone::Warn, t("app.now.checking")),
        Phase::Connecting => (Tone::Warn, t("app.now.connecting")),
        Phase::Looking => (Tone::Warn, t("app.now.looking")),
        Phase::Idle => (Tone::Idle, t("app.now.idle")),
    };
    // "Recording · Muse S · 12m 05s · Signal good"
    let mut line = vec![];
    line.extend(n.name.clone());
    // ("since 14:05 · 12m 05s": when it began, so it can be found in History)
    line.extend(n.started.map(|at| {
        let clock = chrono::DateTime::from_timestamp(at, 0)
            .map(|d| d.with_timezone(&chrono::Local).format("%H:%M").to_string())
            .unwrap_or_default();
        tf("app.now.since", &[("time", &clock)])
    }));
    line.extend(n.for_secs.map(crate::format::elapsed));
    line.extend(n.signal.as_ref().map(|(_, s)| s.clone()));
    line.extend(n.battery.map(|b| format!("{} {b:.0}%", t("app.dash.battery"))));
    let mut words = vec![
        hstack(
            widgets::Space::S,
            [
                dot_el(tone),
                text(said.as_str()).css("font-size: 22px; font-weight: 700"),
            ],
        )
        .vertical_alignment(VerticalAlignment::Center),
    ];
    if !line.is_empty() {
        words.push(
            text(line.join(" · "))
                .css("font-size: 14px")
                .foreground(Token::SecondaryText)
                .wraps(),
        );
    }
    if n.phase == Phase::Idle
        && n.main.is_none()
        && let Some(name) = &n.name
    {
        words.push(muted_el(tf("app.now.switchOn", &[("name", name)])));
    }
    let mut top = vec![];
    top.extend(n.photo.and_then(|f| widgets::photo_tile(f, 64.0)));
    top.push(
        vstack(widgets::Space::XXS, words)
            .alignment(HorizontalAlignment::Leading)
            .fill_width()
            .css("flex-basis: 220px; min-width: 0")
            .semantics(
                Semantics::new(Role::Status)
                    .label(format!("{said} {}", line.join(", ")))
                    .live(),
            ),
    );
    if let Some(m) = n.main.clone() {
        let primary = matches!(m, Main::Connect(..) | Main::SetUp);
        top.push(
            button(m.label(), move |s: &mut Shell| m.run(s))
                .button_style(if primary {
                    ButtonKind::Primary
                } else {
                    ButtonKind::Secondary
                })
                .css("flex-shrink: 0"),
        );
    }
    let mut parts = vec![
        hstack(widgets::Space::L, top)
            .vertical_alignment(VerticalAlignment::Center)
            .css("flex-wrap: wrap; row-gap: 10px")
            .fill_width(),
    ];
    if matches!(n.phase, Phase::Looking | Phase::Connecting | Phase::Checking) {
        parts.push(steps(n.phase));
    }
    parts.extend(n.note.as_ref().map(|e| muted_el(e.as_str())));
    if n.stuck {
        // What most often keeps a headset away, the likeliest first.
        let mut tips = vec![text(t("app.now.stuck")).bold()];
        tips.extend(
            [
                "app.now.tipOn",
                "app.now.tipNear",
                "app.now.tipPhone",
                "app.now.tipBluetooth",
            ]
            .map(|k| text(format!("• {}", t(k))).wraps()),
        );
        parts.push(
            vstack(widgets::Space::XXS, tips)
                .alignment(HorizontalAlignment::Leading)
                .fill_width()
                .semantics(Semantics::new(Role::Region).label(t("app.now.stuck"))),
        );
    }
    if !n.electrodes.is_empty() {
        let coloured = (n.electrodes.iter())
            .map(|(name, q)| (name.clone(), super::help_electrodes::tone(q)))
            .collect();
        let head = super::head3d::view(t("electrode.title"), n.fit, coloured, 240.0, super::head3d::angle())
            .unwrap_or_else(|| super::help_electrodes::head(&n.electrodes, 190.0).0);
        let fix = match &n.advice {
            Some(a) => vstack(
                widgets::Space::XS,
                [text(t("app.now.toFix")).bold(), text(a.as_str()).wraps()],
            ),
            // Settled: the state of mind, and which way focus has gone.
            None if n.mind.is_some() && n.for_secs.is_some_and(|s| s >= 60) => {
                let (word, said) = n.mind.clone().unwrap_or_default();
                let mut v = vec![
                    text(word.as_str()).css("font-size: 20px; font-weight: 700"),
                    text(said.as_str()).wraps().foreground(Token::SecondaryText),
                ];
                if n.focus.len() >= 20 {
                    v.push(
                        text(t(direction(&n.focus)))
                            .css("font-size: 13px; margin-top: 6px")
                            .wraps(),
                    );
                    // (its line is the Trend card's, below)
                }
                // How the recording has gone so far, on average.
                if !n.so_far.is_empty() {
                    let cells = n.so_far.iter().map(|(key, name, mean)| {
                        hstack(
                            widgets::Space::XS,
                            [
                                text(String::new()).css(&format!(
                                    "width: 8px; height: 8px; border-radius: 4px; background: {}",
                                    widgets::css_rgba(widgets::color::METRIC(key))
                                )),
                                widgets::small_el(name.as_str()),
                                text(format!("{mean:.0}")).css("font-size: 13px; font-weight: 600"),
                            ],
                        )
                        .vertical_alignment(VerticalAlignment::Center)
                    });
                    v.push(
                        vstack(
                            widgets::Space::XXS,
                            [
                                widgets::small_el(t("app.now.soFar")),
                                hstack(widgets::Space::M, cells).css("flex-wrap: wrap; row-gap: 4px"),
                            ],
                        )
                        .alignment(HorizontalAlignment::Leading)
                        .css("margin-top: 8px"),
                    );
                }
                vstack(widgets::Space::XS, v).semantics(Semantics::new(Role::Region).label(word.as_str()))
            }
            None => vstack(
                widgets::Space::XS,
                [text(t("app.now.allTouch")).bold(), muted_el(t("app.now.allTouchHint"))],
            ),
        };
        parts.push(
            hstack(
                widgets::Space::L,
                [
                    head,
                    fix.alignment(HorizontalAlignment::Leading)
                        .fill_width()
                        .css("flex-basis: 200px; min-width: 0"),
                ],
            )
            .vertical_alignment(VerticalAlignment::Center)
            .css("flex-wrap: wrap")
            .fill_width(),
        );
    }
    card(parts, &said)
}

/// Which way `focus` has gone: its last third against its first.
fn direction(focus: &[f32]) -> &'static str {
    let third = (focus.len() / 3).max(1);
    let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len().max(1) as f32;
    let change = mean(&focus[focus.len() - third..]) - mean(&focus[..third]);
    if change > 8.0 {
        "app.now.focusRising"
    } else if change < -8.0 {
        "app.now.focusFalling"
    } else {
        "app.now.focusSteady"
    }
}

fn card(parts: Vec<El>, name: &str) -> El {
    vstack(widgets::Space::M, parts)
        .alignment(HorizontalAlignment::Leading)
        .padding(widgets::Space::L)
        .corner_radius(16.0)
        .border(Token::Border, 1.0)
        .background(Token::Surface)
        .css("align-self: stretch; min-width: 0")
        .semantics(Semantics::new(Role::Region).label(name))
}

/// Looking → Connecting → Checking signal → Recording, `at` the one under way.
fn steps(at: Phase) -> El {
    let index = STEPS.iter().position(|(p, _)| *p == at).unwrap_or(0);
    let mut row = vec![];
    for (i, (_, key)) in STEPS.iter().enumerate() {
        if i > 0 {
            row.push(
                ViewEl::div("height: 2px; flex-grow: 1; min-width: 12px; border-radius: 1px").fixed_color(
                    "background",
                    &widgets::css_rgba(if i <= index {
                        widgets::color::ACCENT()
                    } else {
                        widgets::color::TRACK()
                    }),
                ),
            );
        }
        let (mark, colour) = match i.cmp(&index) {
            std::cmp::Ordering::Less => ("✓", widgets::color::ACCENT_TEXT()),
            std::cmp::Ordering::Equal => ("●", widgets::color::ACCENT_TEXT()),
            std::cmp::Ordering::Greater => ("○", widgets::color::MUTED()),
        };
        let label = text(t(key)).css("font-size: 12px").wraps();
        let label = if i == index {
            label.bold()
        } else if i > index {
            label.foreground(Token::SecondaryText)
        } else {
            label
        };
        row.push(
            hstack(
                widgets::Space::XS,
                [
                    text(mark)
                        .fixed_color("color", &widgets::css_rgba(colour))
                        .css("font-size: 12px"),
                    label,
                ],
            )
            .vertical_alignment(VerticalAlignment::Center)
            .css("flex-shrink: 0")
            .semantics(Semantics::new(Role::StaticText).label(t(key)).selected(i == index)),
        );
    }
    hstack(widgets::Space::S, row)
        .vertical_alignment(VerticalAlignment::Center)
        .fill_width()
        .css("flex-wrap: wrap; row-gap: 6px")
}

/// No device yet: what works, and how to start.
fn first_run() -> El {
    const SHOWN: [&str; 7] = [
        "muse-s-athena.png",
        "muse-mw75.png",
        "openbci-ganglion.png",
        "idun-guardian.png",
        "emotiv-insight.png",
        "mendi-headband.png",
        "emotibit.png",
    ];
    let photos = SHOWN.iter().filter_map(|f| widgets::photo_tile(f, 52.0));
    let parts = vec![
        text(t("app.now.firstTitle")).css("font-size: 22px; font-weight: 700"),
        text(t("app.now.firstBody")).wraps(),
        hstack(widgets::Space::S, photos).css("flex-wrap: wrap; row-gap: 8px"),
        hstack(
            widgets::Space::S,
            [
                button(t("app.live.all"), |s: &mut Shell| {
                    s.settings_msg(settings::Msg::Tab(settings::Tab::Devices));
                    s.navigate(Route::Settings);
                })
                .button_style(ButtonKind::Primary),
                button(t("app.now.virtual"), |s: &mut Shell| s.navigate(Route::VirtualDevices)),
            ],
        )
        .css("flex-wrap: wrap"),
    ];
    card(parts, &t("app.now.firstTitle"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: &str, quality: &[&str]) -> StatusResponse {
        StatusResponse {
            state: state.into(),
            device_name: Some("MuseS-8734".into()),
            device_kind: "muse".into(),
            channel_names: ["TP9", "AF7", "AF8", "TP10"].map(String::from).to_vec(),
            channel_quality: quality.iter().map(|q| q.to_string()).collect(),
            eeg_channel_count: 4,
            battery: 80.0,
            ..Default::default()
        }
    }

    #[test]
    fn each_state_has_its_step_and_one_thing_to_do() {
        crate::i18n::set_language("en");
        let muse = [("ble:m".to_string(), "MuseS-8734".to_string(), true)];
        let at = |s: StatusResponse, since: u64| model(Some(&s), Some(Duration::from_secs(since)), &muse);
        let none = ["no_signal"; 4];
        assert_eq!(
            at(status("disconnected", &[]), 0).main,
            Some(Main::Connect("ble:m".into(), "MuseS-8734".into()))
        );
        assert_eq!(at(status("scanning", &[]), 0).phase, Phase::Looking);
        assert_eq!(at(status("connecting", &[]), 0).main, Some(Main::Cancel));
        // Connected, nothing read yet: checking; a while on, recording all the same.
        assert_eq!(at(status("connected", &none), 3).phase, Phase::Checking);
        assert_eq!(at(status("connected", &none), 60).phase, Phase::Recording);
        let good = at(status("connected", &["good"; 4]), 725);
        assert_eq!(
            (good.phase, good.for_secs, good.main.clone()),
            (Phase::Recording, Some(725), Some(Main::Stop))
        );
        assert_eq!(good.signal.unwrap().0, Tone::Good);
        assert!(good.advice.is_none());
        // A forehead sensor off: one plain thing to do.
        let off = at(status("connected", &["good", "poor", "good", "good"]), 60);
        assert_eq!(off.signal.unwrap().0, Tone::Bad);
        assert_eq!(off.advice.as_deref(), Some(t("app.now.fixForehead").as_str()));
        let off = at(status("connected", &none), 60);
        assert_eq!(off.advice.as_deref(), Some(t("app.now.notWorn").as_str()));
        let ears = at(status("connected", &["poor", "good", "good", "good"]), 60);
        assert_eq!(ears.advice.as_deref(), Some(t("app.now.fixEars").as_str()));
        // A retry: looking, and when.
        let mut s = status("disconnected", &[]);
        (s.retry_attempt, s.retry_countdown_secs) = (2, 4);
        let n = at(s, 0);
        assert_eq!(n.phase, Phase::Looking);
        assert!(n.note.unwrap().contains('4'));
        let mut s = status("disconnected", &[]);
        (s.retry_attempt, s.retry_countdown_secs) = (3, 4);
        assert!(at(s, 0).stuck, "a few tries in: what to try");
        // A recording long under way is recording, however recently seen.
        let mut old = status("connected", &none);
        old.csv_path = Some(format!("/x/exg_{}.csv", chrono::Utc::now().timestamp() - 3000));
        let n = model(Some(&old), Some(Duration::from_secs(2)), &muse);
        assert_eq!(n.phase, Phase::Recording);
        assert!(n.for_secs.is_some_and(|s| (2999..3010).contains(&s)));
        // Known but away: nothing to press, a word on what to do.
        let away = [("ble:m".to_string(), "MuseS-8734".to_string(), false)];
        let n = model(Some(&status("disconnected", &[])), None, &away);
        assert_eq!((n.main, n.name.as_deref()), (None, Some("MuseS-8734")));
        // None known: setting one up.
        let n = model(Some(&status("disconnected", &[])), None, &[]);
        assert!(n.first_run);
    }
}
