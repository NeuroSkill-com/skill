// SPDX-License-Identifier: GPL-3.0-only
//! Settings → LSL: Lab Streaming Layer streams on the network — the
//! session streaming now, scanning for streams (every 10 s while
//! auto-connect is on), pairing them for auto-connect, connecting or
//! switching to one or recording it in the background, how long a silent
//! stream may last, the virtual test source, and the rlsl-iroh remote sink.
//! A port of LslTab.svelte.

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{HorizontalAlignment, button, inset_group, text, vstack};

use super::Msg as SettingsMsg;
use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::{t, tf};
use crate::pages::{Action, Route};
use crate::widgets::{
    self, El, Tone, act, choices_el, dot_el, flow_el, muted_el, note_el, row_el, small_el, toggle_el,
};

const DISCOVER: &str = "/v1/lsl/discover";
const CONFIG: &str = "/v1/lsl/config";
const IDLE: &str = "/v1/lsl/idle-timeout";
const VIRTUAL: &str = "/v1/lsl/virtual-source/running";
const IROH: &str = "/v1/lsl/iroh/status";
const TAGS: [&str; 5] = [DISCOVER, CONFIG, IDLE, VIRTUAL, IROH];
const AUTO_SCAN: Duration = Duration::from_secs(10);
/// The silences a stream may last before it stops (`None`: never).
const IDLE_CHOICES: [Option<u64>; 6] = [None, Some(10), Some(15), Some(30), Some(60), Some(120)];

#[derive(Debug, Default)]
pub struct State {
    /// What the daemon said, by path.
    pub values: std::collections::BTreeMap<&'static str, Value>,
    pub scanning: bool,
    pub last_scan: Option<Instant>,
    /// The stream being connected to.
    pub connecting: Option<String>,
    pub copied: bool,
    /// A session streams now (connecting switches it), as last polled.
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Scan,
    AutoConnect(bool),
    Idle(Option<u64>),
    /// Pair it (if not yet) and connect — or switch to it when a session runs.
    Connect(Value),
    Background(String),
    Pair(Value),
    Unpair(String),
    Virtual(bool),
    Iroh(bool),
    CopyEndpoint,
}

pub fn on_enter() -> Vec<Request> {
    TAGS.iter().map(|&p| Request::get(p, p)).collect()
}

fn session(target: &str, switch: bool) -> Request {
    let path = if switch {
        "/v1/control/switch-session"
    } else {
        "/v1/control/start-session"
    };
    Request::post(path, json!({ "target": target }))
}

fn pair(stream: &Value) -> Request {
    Request::post(
        "/v1/lsl/pair",
        json!({
            "sourceId": stream["source_id"],
            "name": stream["name"],
            "streamType": stream["stream_type"],
            "channels": stream["channels"],
            "sampleRate": stream["sample_rate"],
        }),
    )
    .then([Fetch::get(CONFIG, CONFIG)])
}

impl State {
    fn on(&self, path: &str, key: &str) -> bool {
        self.values.get(path).is_some_and(|v| v[key] == true)
    }

    fn paired(&self, source_id: &str) -> bool {
        self.values
            .get(CONFIG)
            .and_then(|c| c["paired_streams"].as_array())
            .is_some_and(|p| p.iter().any(|s| s["source_id"] == source_id))
    }

    fn scan(&mut self) -> Vec<Request> {
        self.scanning = true;
        vec![Request::get(DISCOVER, DISCOVER)]
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        self.copied = false;
        match msg {
            Msg::Scan => self.scan(),
            Msg::AutoConnect(on) => {
                if let Some(c) = self.values.get_mut(CONFIG) {
                    c["auto_connect"] = json!(on);
                }
                vec![Request::post("/v1/lsl/auto-connect", json!({ "enabled": on }))]
            }
            Msg::Idle(secs) => {
                self.values.insert(IDLE, json!({ "secs": secs }));
                vec![Request::post(IDLE, json!({ "secs": secs }))]
            }
            Msg::Connect(stream) => {
                let name = stream["name"].as_str().unwrap_or("").to_string();
                self.connecting = Some(name.clone());
                let mut sent = vec![];
                if !self.paired(stream["source_id"].as_str().unwrap_or("")) {
                    sent.push(pair(&stream));
                }
                sent.push(session(&format!("lsl:{name}"), self.active));
                sent
            }
            Msg::Background(name) => {
                self.connecting = Some(name.clone());
                vec![session(&format!("lsl:{name}"), false)]
            }
            Msg::Pair(stream) => vec![pair(&stream)],
            Msg::Unpair(id) => {
                vec![Request::post("/v1/lsl/unpair", json!({ "sourceId": id })).then([Fetch::get(CONFIG, CONFIG)])]
            }
            Msg::Virtual(on) => {
                let path = if on {
                    "/v1/lsl/virtual-source/start"
                } else {
                    "/v1/lsl/virtual-source/stop"
                };
                // Then look again: the stream is there, or gone.
                self.scanning = true;
                vec![
                    Request::post(path, json!({})).then([Fetch::get(VIRTUAL, VIRTUAL), Fetch::get(DISCOVER, DISCOVER)]),
                ]
            }
            Msg::Iroh(on) => {
                let (path, session) = if on {
                    ("/v1/lsl/iroh/start", session("lsl-iroh", false))
                } else {
                    (
                        "/v1/lsl/iroh/stop",
                        Request::post("/v1/control/cancel-session", json!({})),
                    )
                };
                vec![Request::post(path, json!({})).then([Fetch::get(IROH, IROH)]), session]
            }
            Msg::CopyEndpoint => {
                self.copied = self
                    .values
                    .get(IROH)
                    .and_then(|v| v["endpoint_id"].as_str())
                    .is_some_and(crate::desktop::copy);
                vec![]
            }
        }
    }

    /// The next automatic scan, while auto-connect is on.
    pub fn deadline(&self) -> Option<Instant> {
        if !self.on(CONFIG, "auto_connect") || self.scanning {
            return None;
        }
        Some(self.last_scan.map_or_else(Instant::now, |at| at + AUTO_SCAN))
    }

    pub fn tick(&mut self, now: Instant) -> Vec<Request> {
        let due = self.last_scan.is_none_or(|at| now >= at + AUTO_SCAN);
        if self.deadline().is_some() && due {
            self.scan()
        } else {
            vec![]
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched]) {
        for f in fetched {
            if let Fetched::Json { tag, value } = f
                && let Some(&path) = TAGS.iter().find(|p| **p == *tag)
            {
                if path == DISCOVER {
                    self.scanning = false;
                    self.last_scan = Some(Instant::now());
                }
                self.values.insert(path, value.clone());
            }
        }
    }

    /// The session as polled: connected (or given up on) ends "connecting".
    pub fn observe(&mut self, state: Option<&str>) {
        self.active = matches!(state, Some("connected" | "connecting" | "scanning"));
        if matches!(state, Some("connected" | "disconnected")) {
            self.connecting = None;
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub values: std::collections::BTreeMap<&'static str, Value>,
    pub scanning: bool,
    pub last_scan_secs: Option<u64>,
    pub connecting: Option<String>,
    pub copied: bool,
    /// The session: state, kind, name, samples, channels.
    pub session: Option<(String, String, String, u64, Vec<String>)>,
}

pub fn model(s: &State, status: Option<&skill_daemon_common::StatusResponse>) -> Model {
    Model {
        values: s.values.clone(),
        scanning: s.scanning,
        // Whole tens of seconds, so the page is not rebuilt every second.
        last_scan_secs: s.last_scan.map(|at| at.elapsed().as_secs() / 10 * 10),
        connecting: s.connecting.clone(),
        copied: s.copied,
        session: status.map(|st| {
            (
                st.state.clone(),
                st.device_kind.clone(),
                st.device_name.clone().unwrap_or_default(),
                st.sample_count,
                st.channel_names.clone(),
            )
        }),
    }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Lsl(m))
}

fn rate(hz: f64) -> String {
    if hz.fract() == 0.0 {
        format!("{hz:.0}")
    } else {
        crate::format::decimal(hz, 1)
    }
}

pub fn view(m: &Model) -> Vec<El> {
    let config = m.value(CONFIG);
    let mut els: Vec<El> = session_section(m).into_iter().collect();
    els.extend([
        auto_connect(&config),
        idle(m),
        virtual_source(m),
        streams_section(m, &config),
        remote_sink(m),
    ]);
    els
}

/// A state with its dot, and the button that changes it.
fn status(on: bool, said: String, (label, kind): (String, ButtonKind), change: Action) -> El {
    flow_el([
        dot_el(if on { Tone::Good } else { Tone::Idle }),
        text(said).fill_width(),
        button(label, act(change)).button_style(kind),
    ])
}

/// The session now, if there is one.
fn session_section(m: &Model) -> Option<El> {
    let (state, _, name, samples, channels) = m.session.as_ref().filter(|_| m.active())?;
    let lsl_active = m.lsl_active();
    let what = t(if state != "connected" {
        "lsl.connecting"
    } else {
        "lsl.streaming"
    });
    let mut c = vec![row_el(name, &format!("{what} · {samples}"))];
    if lsl_active && !channels.is_empty() {
        c.push(small_el(channels.join(" · ")));
    } else if !lsl_active {
        c.push(small_el(t("lsl.switchHint")));
    }
    let title = t(if lsl_active {
        "lsl.sessionActive"
    } else {
        "lsl.otherSessionActive"
    });
    Some(inset_group(title, c))
}

/// Auto-connect and the paired streams.
fn auto_connect(config: &Value) -> El {
    let auto = config["auto_connect"] == true;
    let mut c = vec![toggle_el(
        &t("lsl.autoConnectToggle"),
        &t("lsl.autoConnectDesc"),
        auto,
        msg(Msg::AutoConnect(!auto)),
    )];
    let paired = config["paired_streams"].as_array().cloned().unwrap_or_default();
    if !paired.is_empty() {
        c.push(small_el(format!("{} ({})", t("lsl.pairedStreams"), paired.len())));
        for p in &paired {
            let id = p["source_id"].as_str().unwrap_or("").to_string();
            c.push(flow_el([
                text(p["name"].as_str().unwrap_or("")).fill_width(),
                small_el(id.clone()),
                button(t("lsl.unpair"), act(msg(Msg::Unpair(id)))).button_style(ButtonKind::DestructivePlain),
            ]));
        }
    }
    inset_group(t("lsl.autoConnect"), c)
}

/// How long without samples ends a session.
fn idle(m: &Model) -> El {
    let secs = m.values.get(IDLE).map(|v| v["secs"].as_u64());
    let opts = IDLE_CHOICES
        .iter()
        .map(|s| {
            let label = match s {
                None => t("lsl.idleTimeoutDisabled"),
                Some(s) if s % 60 == 0 && *s > 60 => crate::format::minutes(s / 60),
                Some(s) => tf("app.unit.seconds", &[("n", &s.to_string())]),
            };
            (label, msg(Msg::Idle(*s)))
        })
        .collect();
    let chosen = secs.and_then(|s| IDLE_CHOICES.iter().position(|c| *c == s));
    inset_group(
        t("lsl.idleTimeout"),
        [muted_el(t("lsl.idleTimeoutDesc")), choices_el(opts, chosen)],
    )
}

/// The virtual test source.
fn virtual_source(m: &Model) -> El {
    let running = m.value(VIRTUAL)["running"] == true;
    let toggle_label = if running {
        (t("chat.btn.stop"), ButtonKind::Secondary)
    } else {
        (t("chat.btn.start"), ButtonKind::Primary)
    };
    let said = t(if running {
        "app.lsl.streaming"
    } else {
        "app.lsl.stopped"
    });
    inset_group(
        t("app.lsl.virtualSource"),
        [
            status(running, said, toggle_label, msg(Msg::Virtual(!running))),
            small_el(t("app.lsl.virtualDesc")),
            button(
                Route::VirtualDevices.title(),
                act(Action::Navigate(Route::VirtualDevices)),
            )
            .button_style(ButtonKind::Plain),
        ],
    )
}

/// The streams on the network.
fn streams_section(m: &Model, config: &Value) -> El {
    let auto = config["auto_connect"] == true;
    let paired = config["paired_streams"].as_array().cloned().unwrap_or_default();
    let active = m.active();
    let scan_label = t(if m.scanning { "lsl.scanning" } else { "lsl.scanButton" });
    let mut scan = vec![button(scan_label, act(msg(Msg::Scan))).disabled(m.scanning)];
    if let Some(secs) = m.last_scan_secs {
        scan.push(small_el(if secs < 10 {
            t("lsl.lastScanJustNow")
        } else {
            format!("{secs}s+")
        }));
    }
    if auto {
        scan.push(note_el(t("lsl.autoScanning"), Token::Text).modify(widgets::accent_text));
    }
    let mut c = vec![flow_el(scan)];
    let mut streams = m.value(DISCOVER).as_array().cloned().unwrap_or_default();
    let is_paired = |s: &Value| paired.iter().any(|p| p["source_id"] == s["source_id"]);
    streams.sort_by_key(|s| (!is_paired(s), s["name"].as_str().unwrap_or("").to_string()));
    if streams.is_empty() {
        if m.scanning {
            c.push(small_el(t("lsl.scanningNetwork")));
        } else if m.values.contains_key(DISCOVER) {
            c.push(muted_el(t("lsl.noStreams")));
            c.push(small_el(t("lsl.noStreamsHint")));
        }
    }
    for s in &streams {
        let name = s["name"].as_str().unwrap_or("").to_string();
        let on = is_paired(s);
        let mut head = vec![text(name.clone()).bold()];
        if on {
            head.push(note_el(t("lsl.paired"), Token::Success));
        }
        let mut detail = format!(
            "{} · {} ch · {} Hz",
            s["stream_type"].as_str().unwrap_or(""),
            s["channels"].as_u64().unwrap_or(0),
            rate(s["sample_rate"].as_f64().unwrap_or(0.0))
        );
        if let Some(h) = s["hostname"].as_str().filter(|h| !h.is_empty()) {
            detail.push_str(&format!(" · {h}"));
        }
        let mut row = vec![
            vstack(widgets::Space::XXS, [flow_el(head), small_el(detail)])
                .alignment(HorizontalAlignment::Leading)
                .fill_width(),
        ];
        let pair = if on {
            let id = s["source_id"].as_str().unwrap_or("").to_string();
            button(t("lsl.unpair"), act(msg(Msg::Unpair(id))))
        } else {
            button(t("lsl.pair"), act(msg(Msg::Pair(s.clone()))))
        };
        row.push(pair.button_style(ButtonKind::Plain));
        if active {
            row.push(button(t("lsl.background"), act(msg(Msg::Background(name.clone())))));
        }
        let connecting = m.connecting.as_deref() == Some(name.as_str());
        let label = match () {
            _ if connecting => t("lsl.connecting"),
            _ if active => t("lsl.switchTo"),
            _ if on => t("lsl.connect"),
            _ => t("lsl.pairAndConnect"),
        };
        row.push(
            button(label, act(msg(Msg::Connect(s.clone()))))
                .button_style(ButtonKind::Primary)
                .disabled(connecting),
        );
        c.push(flow_el(row));
    }
    inset_group(t("lsl.localStreams"), c)
}

/// The rlsl-iroh remote sink.
fn remote_sink(m: &Model) -> El {
    let iroh = m.value(IROH);
    let running = iroh["running"] == true;
    let said = t(if running { "lsl.irohRunning" } else { "lsl.irohStopped" });
    let toggle_label = if running {
        (t("lsl.irohStop"), ButtonKind::Secondary)
    } else {
        (t("lsl.irohStart"), ButtonKind::Primary)
    };
    let mut c = vec![
        muted_el(t("lsl.irohDesc")),
        status(running, said, toggle_label, msg(Msg::Iroh(!running))),
    ];
    if let Some(id) = iroh["endpoint_id"].as_str() {
        let copy = t(if m.copied { "lsl.irohCopied" } else { "lsl.irohCopy" });
        c.push(flow_el([
            small_el(format!("{}: {id}", t("lsl.irohEndpointId"))),
            button(copy, act(msg(Msg::CopyEndpoint))),
        ]));
        c.push(small_el(t("lsl.irohEndpointIdHint")));
    }
    inset_group(t("lsl.irohRemote"), c)
}

impl Model {
    fn value(&self, path: &str) -> Value {
        self.values.get(path).cloned().unwrap_or_default()
    }

    /// A session runs, or is about to.
    fn active(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| matches!(s.0.as_str(), "connected" | "connecting" | "scanning"))
    }

    /// … and it is of a stream.
    fn lsl_active(&self) -> bool {
        self.active() && self.session.as_ref().is_some_and(|s| s.1 == "lsl" || s.1 == "lsl-iroh")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream() -> Value {
        json!({ "name": "SkillVirtualEEG", "stream_type": "EEG", "channels": 32, "sample_rate": 256.0, "source_id": "sv1", "hostname": "mac" })
    }

    #[test]
    fn connecting_an_unpaired_stream_pairs_it_first_and_switches_when_a_session_runs() {
        let mut s = State::default();
        let sent = s.update(Msg::Connect(stream()));
        assert!(matches!(&sent[..], [
            Request::Call { path: p1, body: b1, .. },
            Request::Call { path: p2, body: b2, .. },
        ] if p1 == "/v1/lsl/pair" && b1["sourceId"] == "sv1" && b1["sampleRate"] == 256.0
            && p2 == "/v1/control/start-session" && b2["target"] == "lsl:SkillVirtualEEG"));
        s.receive(&[Fetched::Json {
            tag: CONFIG,
            value: json!({ "auto_connect": false, "paired_streams": [{ "source_id": "sv1" }] }),
        }]);
        s.observe(Some("connected"));
        let sent = s.update(Msg::Connect(stream()));
        assert!(matches!(&sent[..], [Request::Call { path, .. }] if path == "/v1/control/switch-session"));
        s.observe(Some("disconnected"));
        assert!(s.connecting.is_none() && !s.active);
    }

    #[test]
    fn auto_connect_scans_every_ten_seconds() {
        let mut s = State::default();
        assert!(s.deadline().is_none(), "off: no scans");
        s.receive(&[Fetched::Json {
            tag: CONFIG,
            value: json!({ "auto_connect": true }),
        }]);
        let now = Instant::now();
        assert_eq!(s.tick(now).len(), 1, "the first at once");
        assert!(s.deadline().is_none(), "not while one runs");
        s.receive(&[Fetched::Json {
            tag: DISCOVER,
            value: json!([stream()]),
        }]);
        assert!(s.tick(Instant::now()).is_empty());
        assert!(s.deadline().unwrap() > Instant::now() + Duration::from_secs(9));
    }

    #[test]
    fn idle_timeout_can_be_turned_off() {
        let mut s = State::default();
        let sent = s.update(Msg::Idle(None));
        assert!(matches!(&sent[..], [Request::Call { body, .. }] if body["secs"].is_null()));
    }
}
