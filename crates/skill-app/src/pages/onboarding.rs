// SPDX-License-Identifier: GPL-3.0-only
//! First-run setup: welcome (with the medical disclaimer to acknowledge),
//! Bluetooth on, finding and connecting the headset, fitting it until the
//! channels read well, where the tray icon is, done. A port of the core path
//! of src/routes/onboarding; its optional steps (calibration, models,
//! permissions, extensions) are the native screens and Settings tabs, which
//! Done links to.
//!
//! Opened at start while the daemon says setup is needed
//! (`/v1/ui/onboarding`); Finish records it (`/v1/ui/onboarding/complete`),
//! which also fetches the community skills.

use serde_json::{Value, json};
use skill_daemon_common::StatusResponse;
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{Edge, Font, HorizontalAlignment, button, hstack, inset_group, spacer, text, vstack};
use threers::ui::{Role, Semantics};

use crate::daemon::{Fetched, Request};
use crate::i18n::{t, tf};
use crate::pages::{Action, Route};
use crate::widgets::{self, El, Tone, act, dot_el, flow_el, toggle_el};

pub const STATUS_PATH: &str = "/v1/ui/onboarding";
pub const STATUS_TAG: &str = "onboarding.status";
const BT_TAG: &str = "onboarding.bt";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Welcome,
    EnableBluetooth,
    Bluetooth,
    Fit,
    Tray,
    Done,
}

impl Step {
    pub const ALL: [Step; 6] = [
        Step::Welcome,
        Step::EnableBluetooth,
        Step::Bluetooth,
        Step::Fit,
        Step::Tray,
        Step::Done,
    ];

    fn index(self) -> usize {
        Step::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }
}

#[derive(Debug)]
pub struct State {
    pub step: Step,
    pub disclaimer_ack: bool,
    /// The Bluetooth adapter is on (`None`: not checked yet).
    pub bluetooth: Option<bool>,
    /// Set up before, at an older version of the wizard.
    pub returning: bool,
    /// The last step change was Next (not Back).
    pub forward: bool,
}

impl Default for State {
    fn default() -> Self {
        State {
            step: Step::Welcome,
            disclaimer_ack: false,
            bluetooth: None,
            returning: false,
            forward: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Next,
    Back,
    Acknowledge(bool),
    CheckBluetooth,
    OpenBluetooth,
    Scan,
    Pair(String),
    Finish,
}

fn bt_check() -> Request {
    Request::get("/v1/permissions", BT_TAG)
}

/// Asks the daemon whether setup is needed.
pub fn status_request() -> Request {
    Request::get(STATUS_PATH, STATUS_TAG)
}

/// Whether a `/v1/ui/onboarding` answer says to run the wizard.
pub fn needed(v: &Value) -> bool {
    v["needed"].as_bool().unwrap_or_else(|| {
        // An older daemon: compare the versions it gives.
        v["completedVersion"].as_u64().unwrap_or(0) < v["currentVersion"].as_u64().unwrap_or(0)
    })
}

impl State {
    /// What the step shown needs: Bluetooth's state on its step.
    fn entering(&self) -> Vec<Request> {
        // (on the first step too: on, its own step is passed over)
        if matches!(self.step, Step::Welcome | Step::EnableBluetooth) {
            vec![bt_check()]
        } else {
            vec![]
        }
    }

    /// Returns the requests, and whether setup is finished (leave the wizard).
    pub fn update(&mut self, msg: Msg) -> (Vec<Request>, bool) {
        match msg {
            Msg::Next => {
                if self.step == Step::Welcome && !self.disclaimer_ack {
                    return (vec![], false);
                }
                let i = self.step.index();
                self.step = Step::ALL[(i + 1).min(Step::ALL.len() - 1)];
                self.forward = true;
                // Bluetooth already on: nothing to do on its step.
                if self.step == Step::EnableBluetooth && self.bluetooth == Some(true) {
                    self.step = Step::Bluetooth;
                }
                (self.entering(), false)
            }
            Msg::Back => {
                self.step = Step::ALL[self.step.index().saturating_sub(1)];
                self.forward = false;
                if self.step == Step::EnableBluetooth && self.bluetooth == Some(true) {
                    self.step = Step::Welcome;
                }
                (self.entering(), false)
            }
            Msg::Acknowledge(on) => {
                self.disclaimer_ack = on;
                (vec![], false)
            }
            Msg::CheckBluetooth => (vec![bt_check()], false),
            Msg::OpenBluetooth => (
                vec![Request::post("/v1/permissions/open", json!({ "pane": "bluetooth" }))],
                false,
            ),
            Msg::Scan => (vec![Request::post("/v1/control/retry-connect", json!({}))], false),
            // (the daemon connects to it: paired, and there)
            Msg::Pair(id) => (vec![Request::post("/v1/devices/pair", json!({ "id": id }))], false),
            Msg::Finish => (vec![Request::post("/v1/ui/onboarding/complete", json!({}))], true),
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched]) {
        for f in fetched {
            match f {
                Fetched::Json { tag: BT_TAG, value } => {
                    self.bluetooth = value["bluetooth_powered"].as_bool();
                    // On already (the answer came after Next): on to the device.
                    if self.step == Step::EnableBluetooth && self.forward && self.bluetooth == Some(true) {
                        self.step = Step::Bluetooth;
                    }
                }
                Fetched::Json { tag: STATUS_TAG, value } => self.returning = value["isReturning"] == true,
                _ => {}
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub step: Step,
    pub disclaimer_ack: bool,
    pub bluetooth: Option<bool>,
    pub returning: bool,
    /// The device, as the daemon reports it.
    pub state: String,
    pub device_name: Option<String>,
    /// Why the last connect failed, as the daemon words it.
    pub error: Option<String>,
    pub battery: f32,
    pub channels: Vec<(String, String)>,
    /// The device's kind (`muse`, …): how it sits on the head.
    pub kind: String,
    /// Those about, the ones that advertise first.
    pub devices: Vec<Device>,
}

/// A device about, or paired before.
#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub wireless: bool,
    pub paired: bool,
}

fn devices(list: Option<&Value>) -> Vec<Device> {
    let mut out: Vec<Device> = list
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|d| {
            let id = d["id"].as_str().unwrap_or("").to_string();
            Device {
                name: d["name"].as_str().unwrap_or(&id).to_string(),
                wireless: d["transport"] == "ble",
                paired: d["is_paired"] == true,
                id,
            }
        })
        .collect();
    out.sort_by_key(|d| (!d.wireless, d.name.to_lowercase()));
    out
}

pub fn model(s: &State, status: Option<&StatusResponse>, about: Option<&Value>) -> Model {
    Model {
        devices: devices(about),
        step: s.step,
        disclaimer_ack: s.disclaimer_ack,
        bluetooth: s.bluetooth,
        returning: s.returning,
        state: status.map(|st| st.state.clone()).unwrap_or_default(),
        device_name: status.and_then(|st| st.device_name.clone()),
        error: status.and_then(|st| st.device_error.clone()),
        battery: status.map_or(0.0, |st| st.battery),
        kind: status.map(|st| st.device_kind.clone()).unwrap_or_default(),
        channels: status
            .map(|st| {
                st.channel_names
                    .iter()
                    .cloned()
                    .zip(st.channel_quality.iter().cloned())
                    .collect()
            })
            .unwrap_or_default(),
    }
}

fn msg(m: Msg) -> Action {
    Action::Onboarding(m)
}

/// Every channel reads good or fair.
fn fitted(m: &Model) -> bool {
    !m.channels.is_empty() && m.channels.iter().all(|(_, q)| q == "good" || q == "fair")
}

/// A paragraph of the wizard.
fn para(s: impl Into<String>) -> El {
    text(s).wraps()
}

/// A step's title.
fn heading(s: String) -> El {
    text(s).font(Font::Title).semantics(Semantics::new(Role::Heading(1)))
}

pub fn view(m: &Model) -> Vec<El> {
    // Where in the wizard.
    let dots = hstack(
        widgets::Space::S,
        Step::ALL.map(|s| {
            El::div("width: 28px; height: 4px; border-radius: 2px").background(if s.index() <= m.step.index() {
                Token::Accent
            } else {
                Token::Border
            })
        }),
    );
    let mut page = vec![dots];
    page.extend(match m.step {
        Step::Welcome => welcome(m),
        Step::EnableBluetooth => enable_bluetooth(m),
        Step::Bluetooth => find_headset(m),
        Step::Fit => fit(m),
        Step::Tray => tray(),
        Step::Done => done(),
    });
    page.push(buttons(m));
    vec![
        vstack(widgets::Space::L, page)
            .alignment(HorizontalAlignment::Leading)
            .css("max-width: 640px; width: 100%; align-self: center; padding-top: 24px")
            .padding_edges(Edge::Vertical, widgets::Space::S),
    ]
}

/// Back, and Next or Finish.
fn buttons(m: &Model) -> El {
    let back = if m.step == Step::Welcome {
        spacer()
    } else {
        button(t("onboarding.back"), act(msg(Msg::Back))).button_style(ButtonKind::Plain)
    };
    let forward = if m.step == Step::Done {
        button(t("onboarding.finish"), act(msg(Msg::Finish))).button_style(ButtonKind::Primary)
    } else {
        let label = t(if m.step == Step::Welcome {
            "onboarding.getStarted"
        } else {
            "onboarding.next"
        });
        button(label, act(msg(Msg::Next)))
            .button_style(ButtonKind::Primary)
            .disabled(m.step == Step::Welcome && !m.disclaimer_ack)
    };
    hstack(widgets::Space::S, [back, spacer(), forward])
        .fill_width()
        .padding_edges(Edge::Top, widgets::Space::M)
}

fn welcome(m: &Model) -> Vec<El> {
    let mut page = vec![];
    let title = if m.returning {
        "onboarding.welcomeBackTitle"
    } else {
        "onboarding.welcomeTitle"
    };
    page.push(heading(tf(title, &[("app", "NeuroSkill")])));
    page.push(para(tf("onboarding.welcomeBody", &[("app", "NeuroSkill")])));
    page.push(toggle_el(
        &tf("onboarding.disclaimerAck", &[("app", "NeuroSkill")]),
        "",
        m.disclaimer_ack,
        msg(Msg::Acknowledge(!m.disclaimer_ack)),
    ));
    page
}

fn enable_bluetooth(m: &Model) -> Vec<El> {
    let mut page = vec![];
    page.push(heading(t("onboarding.enableBluetoothTitle")));
    page.push(para(tf("onboarding.enableBluetoothBody", &[("app", "NeuroSkill")])));
    let (tone, label) = match m.bluetooth {
        Some(true) => (Tone::Good, t("perm.granted")),
        Some(false) => (Tone::Bad, t("perm.denied")),
        None => (Tone::Idle, t("app.onboarding.checkingBt")),
    };
    page.push(
        hstack(
            widgets::Space::M,
            [
                dot_el(tone),
                text(format!("{} — {label}", t("perm.bluetooth"))).fill_width(),
                button(t("perm.openBluetoothSettings"), act(msg(Msg::OpenBluetooth))),
                button(t("common.retry"), act(msg(Msg::CheckBluetooth))).button_style(ButtonKind::Plain),
            ],
        )
        .fill_width(),
    );
    page
}

fn find_headset(m: &Model) -> Vec<El> {
    let mut page = vec![];
    page.push(heading(t("onboarding.bluetoothTitle")));
    page.push(para(tf("onboarding.bluetoothBody", &[("app", "NeuroSkill")])));
    let connected = m.state == "connected";
    let scanning = m.state == "scanning";
    // Found and being connected: busy too. Shown as "ready", with the button
    // live, a connect that then failed looked like a click that did nothing
    // (github.com/NeuroSkill-com/skill#112).
    let connecting = m.state == "connecting";
    let busy = scanning || connecting;
    let failed = (!connected && !busy).then_some(m.error.as_deref()).flatten();
    let tone = if connected {
        Tone::Good
    } else if busy {
        Tone::Warn
    } else if failed.is_some() {
        Tone::Bad
    } else {
        Tone::Idle
    };
    let line = if connected {
        tf(
            "onboarding.btConnected",
            &[("name", m.device_name.as_deref().unwrap_or("Muse"))],
        )
    } else if scanning {
        t("onboarding.btScanning")
    } else if connecting {
        t("dashboard.connecting")
    } else {
        t("onboarding.btReady")
    };
    let end = if connected && m.battery > 0.0 {
        text(format!("{}: {:.0}%", t("dashboard.battery"), m.battery)).foreground(Token::SecondaryText)
    } else {
        let label = t(if scanning {
            "onboarding.btScanning"
        } else if connecting {
            "dashboard.connecting"
        } else {
            "onboarding.btScan"
        });
        // (connected: scanning again is not the next thing to do)
        button(label, act(msg(Msg::Scan)))
            .button_style(if connected {
                ButtonKind::Secondary
            } else {
                ButtonKind::Primary
            })
            .disabled(busy)
    };
    let mut rows = vec![
        hstack(widgets::Space::M, [dot_el(tone), text(line).bold().fill_width(), end])
            .fill_width()
            .semantics(Semantics::new(Role::Status).live()),
    ];
    // The daemon's own words for the failure: what to fix, or to report.
    if let Some(error) = failed {
        rows.push(
            text(error)
                .css("font-size: 12px")
                .foreground(Token::Destructive)
                .fill_width(),
        );
    }
    page.push(inset_group("", rows));
    // Every device about, each to pair: more than one can be worn.
    if !m.devices.is_empty() {
        page.push(inset_group(
            t("devices.discoveredDevices"),
            m.devices.iter().map(|d| {
                let live = connected && m.device_name.as_deref() == Some(d.name.as_str());
                let end = if d.paired {
                    text(t(if live {
                        "app.devices.connected"
                    } else {
                        "settings.paired"
                    }))
                    .css("font-size: 12px")
                    .foreground(if live { Token::Success } else { Token::SecondaryText })
                } else {
                    button(t("settings.pair"), act(msg(Msg::Pair(d.id.clone())))).button_style(ButtonKind::Primary)
                };
                let tone = if live {
                    Tone::Good
                } else if d.paired {
                    Tone::Warn
                } else {
                    Tone::Idle
                };
                let mut words = vec![text(d.name.as_str()).bold().wraps()];
                if d.name.to_lowercase().starts_with("emotibit") {
                    words.push(
                        text(t("app.devices.autoAlongside"))
                            .css("font-size: 12px")
                            .foreground(Token::SecondaryText)
                            .wraps(),
                    );
                }
                hstack(
                    widgets::Space::M,
                    [
                        dot_el(tone),
                        vstack(2.0, words).alignment(HorizontalAlignment::Leading).fill_width(),
                        end,
                    ],
                )
                .fill_width()
                .key(d.id.clone())
                .as_row()
            }),
        ));
    }
    page.push(text(t("onboarding.btInstructions")).bold());
    page.extend(["onboarding.btStep1", "onboarding.btStep2"].map(|k| para(tf(k, &[("app", "NeuroSkill")]))));
    if connected {
        page.push(text(t("onboarding.btSuccess")).bold().foreground(Token::Success));
    }
    page
}

fn fit(m: &Model) -> Vec<El> {
    let mut page = vec![];
    page.push(heading(t("onboarding.fitTitle")));
    page.push(para(t("app.onboarding.fitBody")));
    if m.state != "connected" {
        page.push(
            text(format!("⚠ {}", t("onboarding.fitNeedsBt")))
                .wraps()
                .modify(widgets::warn_tone),
        );
    } else {
        // The electrodes on the head, and one thing to do about those that
        // read badly (as Live shows them).
        let names: Vec<String> = m.channels.iter().map(|(n, _)| n.clone()).collect();
        let fit = super::head3d::fit(&m.kind, &names);
        let coloured = (m.channels.iter())
            .map(|(n, q)| (n.clone(), super::help_electrodes::tone(q)))
            .collect();
        let head = super::head3d::view(t("electrode.title"), fit, coloured, 240.0, super::head3d::angle())
            .unwrap_or_else(|| super::help_electrodes::head(&m.channels, 220.0).0);
        let said = if fitted(m) {
            text(t("onboarding.fitGood")).bold().foreground(Token::Success).wraps()
        } else {
            let bad: Vec<&str> = (m.channels.iter())
                .filter(|(_, q)| !matches!(q.as_str(), "good" | "fair"))
                .map(|(n, _)| n.as_str())
                .collect();
            text(super::live_now::advice_for(&m.kind, &bad, m.channels.len())).wraps()
        };
        page.push(inset_group(
            "",
            [hstack(
                widgets::Space::L,
                [head, said.fill_width().css("flex-basis: 200px; min-width: 0")],
            )
            .vertical_alignment(threers::ui::view::VerticalAlignment::Center)
            .css("flex-wrap: wrap")
            .fill_width()],
        ));
    }
    page
}

fn tray() -> Vec<El> {
    let mut page = vec![];
    page.push(heading(t("onboarding.trayTitle")));
    page.push(para(tf("onboarding.trayBody", &[("app", "NeuroSkill")])));
    page.push(text(t("onboarding.tray.states")).bold());
    for (tone, key) in [
        (Tone::Idle, "onboarding.tray.grey"),
        (Tone::Warn, "onboarding.tray.amber"),
        (Tone::Good, "onboarding.tray.green"),
        (Tone::Bad, "onboarding.tray.red"),
    ] {
        page.push(hstack(widgets::Space::M, [dot_el(tone), para(t(key)).fill_width()]).fill_width());
    }
    page
}

fn done() -> Vec<El> {
    let mut page = vec![];
    page.push(heading(t("onboarding.doneTitle")));
    page.push(para(tf("onboarding.doneBody", &[("app", "NeuroSkill")])));
    for key in [
        "onboarding.doneTip.tray",
        "onboarding.doneTip.shortcuts",
        "onboarding.doneTip.help",
    ] {
        page.push(para(format!("• {}", tf(key, &[("app", "NeuroSkill")]))));
    }
    page.push(inset_group(
        t("onboarding.doneOptionalTitle"),
        [
            para(t("onboarding.doneOptionalBody")),
            // The likeliest next thing first: a first calibration.
            flow_el(
                std::iter::once(button(t("app.onboarding.calibrate"), |s: &mut crate::shell::Shell| {
                    s.perform(Action::Onboarding(Msg::Finish));
                    s.perform(Action::Navigate(Route::Calibration));
                }))
                .chain(
                    [Route::Downloads, Route::Settings]
                        .map(|route| button(route.title(), act(Action::Navigate(route)))),
                ),
            ),
        ],
    ));
    page
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::Fetch;

    #[test]
    fn bluetooth_found_on_late_moves_on_but_not_when_going_back() {
        let bt = |on: bool| Fetched::Json {
            tag: BT_TAG,
            value: json!({ "bluetooth_powered": on }),
        };
        let mut s = State {
            disclaimer_ack: true,
            ..State::default()
        };
        s.update(Msg::Next);
        assert_eq!(s.step, Step::EnableBluetooth, "not known yet: shown");
        s.receive(&[bt(true)]);
        assert_eq!(s.step, Step::Bluetooth, "on: passed over");
        s.update(Msg::Back);
        assert_eq!(s.step, Step::Welcome, "back over it too");
        let mut s = State {
            disclaimer_ack: true,
            ..State::default()
        };
        s.update(Msg::Next);
        s.receive(&[bt(false)]);
        assert_eq!(s.step, Step::EnableBluetooth, "off: stays to be turned on");
    }

    #[test]
    fn the_disclaimer_gates_the_first_step() {
        let mut s = State::default();
        s.update(Msg::Next);
        assert_eq!(s.step, Step::Welcome);
        s.update(Msg::Acknowledge(true));
        let (reqs, _) = s.update(Msg::Next);
        assert_eq!(s.step, Step::EnableBluetooth);
        assert!(
            matches!(&reqs[..], [Request::Fetch(Fetch::Json { tag: BT_TAG, .. })]),
            "checks Bluetooth on arrival"
        );
        s.receive(&[Fetched::Json {
            tag: BT_TAG,
            value: json!({ "bluetooth_powered": false }),
        }]);
        assert_eq!(s.bluetooth, Some(false));
    }

    #[test]
    fn finish_records_setup_and_leaves() {
        let mut s = State {
            step: Step::Done,
            ..State::default()
        };
        let (reqs, done) = s.update(Msg::Finish);
        assert!(done);
        assert!(matches!(&reqs[..], [Request::Call { path, .. }] if path == "/v1/ui/onboarding/complete"));
        s.update(Msg::Next);
        assert_eq!(s.step, Step::Done, "no step past done");
    }

    #[test]
    fn needed_reads_both_daemon_answers() {
        assert!(needed(&json!({ "needed": true })));
        assert!(!needed(&json!({ "completedVersion": 2, "currentVersion": 2 })));
        assert!(needed(&json!({ "completedVersion": 1, "currentVersion": 2 })));
    }

    #[test]
    fn every_device_about_can_be_paired() {
        let about = json!([
            { "id": "brainvision:1", "name": "RDA", "transport": "wifi", "is_paired": false },
            { "id": "ble:m", "name": "MuseS", "transport": "ble", "is_paired": true },
            { "id": "ble:e", "name": "EmotiBit", "transport": "ble", "is_paired": false },
        ]);
        let mut s = State {
            step: Step::Bluetooth,
            ..State::default()
        };
        let m = model(&s, None, Some(&about));
        let names: Vec<&str> = m.devices.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["EmotiBit", "MuseS", "RDA"], "those that advertise first");
        assert!(m.devices[1].paired && !m.devices[0].paired);
        let (sent, leave) = s.update(Msg::Pair("ble:e".into()));
        assert!(!leave);
        assert!(
            matches!(&sent[..], [Request::Call { path, body, .. }] if path == "/v1/devices/pair" && body["id"] == "ble:e")
        );
    }

    #[test]
    fn fit_wants_every_channel_good_or_fair() {
        let mut m = model(&State::default(), None, None);
        assert!(!fitted(&m));
        m.channels = vec![("TP9".into(), "good".into()), ("AF7".into(), "fair".into())];
        assert!(fitted(&m));
        m.channels.push(("AF8".into(), "no_signal".into()));
        assert!(!fitted(&m));
    }
}
