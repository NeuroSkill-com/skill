// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Permissions: the OS privacy permissions the app uses, whether
//! it holds each, and the button that grants it (the settings pane, or the
//! OS's own prompt for calendar and location). A port of
//! PermissionsTab.svelte; its platform matrix is still the Tauri app's.
//!
//! The daemon answers (`/v1/permissions`) for its process — this app, since
//! the daemon runs inside it. Checking runs `osascript` and
//! `system_profiler`, so instead of polling it is read on opening the tab
//! and again when the app comes back to the front (after a visit to System
//! Settings).

use serde_json::json;
use skill_daemon_common::PermissionStatus;
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{Edge, HorizontalAlignment, button, hstack, inset_group, text, vstack};

use super::Msg as SettingsMsg;
use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::t;
use crate::pages::Action;
use crate::widgets::{self, El, Tone, act, dot_el, end_row_el, muted_el};

pub const PATH: &str = "/v1/permissions";
const TAG: &str = "perm.status";

#[derive(Debug, Default)]
pub struct State {
    pub status: Option<PermissionStatus>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    /// Open a settings pane (`skill_permissions::Pane`'s wire name).
    Open(&'static str),
    /// Ask the OS: `calendar` or `location`.
    Request(&'static str),
    Refresh,
}

pub fn read() -> Request {
    Request::get(PATH, TAG)
}

pub fn on_enter() -> Vec<Request> {
    vec![read()]
}

fn call(path: &str, body: serde_json::Value) -> Request {
    Request::post(path, body).then(vec![Fetch::get(PATH, TAG)])
}

impl State {
    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        match msg {
            Msg::Open(pane) => vec![call("/v1/permissions/open", json!({ "pane": pane }))],
            Msg::Request(kind) => vec![call("/v1/permissions/request", json!({ "kind": kind }))],
            Msg::Refresh => vec![read()],
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched]) {
        for f in fetched {
            if let Fetched::Json { tag: TAG, value } = f
                && let Ok(s) = serde_json::from_value(value.clone())
            {
                self.status = Some(s);
            }
        }
    }
}

pub type Model = Option<PermissionStatus>;

pub fn model(s: &State) -> Model {
    s.status.clone()
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Permissions(m))
}

/// Where a permission stands, as the row says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Granted,
    NotGranted,
    /// The OS asks when it is first needed (and no check exists).
    SystemManaged,
    NotRequired,
    Unknown,
}

impl Standing {
    fn of(granted: bool) -> Self {
        if granted {
            Standing::Granted
        } else {
            Standing::NotGranted
        }
    }

    fn of_auth(s: &str) -> Self {
        match s {
            "authorized" => Standing::Granted,
            "denied" | "restricted" => Standing::NotGranted,
            "not_determined" => Standing::SystemManaged,
            _ => Standing::Unknown,
        }
    }

    fn label(self) -> String {
        t(match self {
            Standing::Granted => "perm.granted",
            Standing::NotGranted => "perm.denied",
            Standing::SystemManaged => "perm.systemManaged",
            Standing::NotRequired => "perm.notRequired",
            Standing::Unknown => "perm.unknown",
        })
    }

    fn tone(self) -> Tone {
        match self {
            Standing::Granted | Standing::NotRequired => Tone::Good,
            Standing::NotGranted => Tone::Bad,
            _ => Tone::Warn,
        }
    }
}

/// One permission's row.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// Its name's and description's i18n keys.
    pub name: &'static str,
    pub desc: &'static str,
    pub standing: Standing,
    /// The button: its label's key and what it does.
    pub button: Option<(&'static str, Msg)>,
}

/// The rows, in the web tab's order.
pub fn rows(s: &PermissionStatus) -> Vec<Row> {
    let mac = cfg!(target_os = "macos");
    let on_mac = |st: Standing| if mac { st } else { Standing::NotRequired };
    // Calendar and location: the OS prompt first, the settings pane after.
    let ask = |status: &str, kind: &'static str, pane: &'static str, request: &'static str, open: &'static str| {
        if status == "not_determined" {
            (request, Msg::Request(kind))
        } else {
            (open, Msg::Open(pane))
        }
    };
    vec![
        Row {
            name: "perm.bluetooth",
            desc: "perm.bluetoothDesc",
            standing: if s.bluetooth_powered {
                Standing::Granted
            } else {
                Standing::NotGranted
            },
            button: Some(("perm.openBluetoothSettings", Msg::Open("bluetooth"))),
        },
        Row {
            name: "perm.accessibility",
            desc: "perm.accessibilityDesc",
            standing: on_mac(Standing::of(s.accessibility)),
            button: mac.then_some(("perm.openAccessibilitySettings", Msg::Open("accessibility"))),
        },
        Row {
            name: "perm.screenRecording",
            desc: "perm.screenRecordingDesc",
            standing: on_mac(Standing::of(s.screen_recording)),
            button: mac.then_some(("perm.openScreenRecordingSettings", Msg::Open("screen_recording"))),
        },
        Row {
            name: "perm.notifications",
            desc: "perm.notificationsDesc",
            standing: on_mac(Standing::SystemManaged),
            button: mac.then_some(("perm.openNotificationsSettings", Msg::Open("notifications"))),
        },
        Row {
            name: "perm.calendar",
            desc: "perm.calendarDesc",
            standing: on_mac(Standing::of_auth(&s.calendar)),
            button: mac.then(|| {
                ask(
                    &s.calendar,
                    "calendar",
                    "calendars",
                    "perm.requestCalendarPermission",
                    "perm.openCalendarSettings",
                )
            }),
        },
        Row {
            name: "perm.location",
            desc: "perm.locationDesc",
            standing: on_mac(Standing::of_auth(&s.location)),
            button: mac.then(|| {
                ask(
                    &s.location,
                    "location",
                    "location",
                    "perm.requestLocationPermission",
                    "perm.openLocationSettings",
                )
            }),
        },
        Row {
            name: "perm.fullDiskAccess",
            desc: "perm.fullDiskAccessDesc",
            standing: on_mac(Standing::SystemManaged),
            button: mac.then_some(("perm.openFullDiskAccessSettings", Msg::Open("full_disk_access"))),
        },
    ]
}

pub fn view(m: &Model) -> Vec<El> {
    let mut els = vec![];
    let Some(s) = m else {
        els.push(widgets::loading_el());
        return els;
    };
    let mut features = vec![];
    for Row {
        name,
        desc,
        standing,
        button: action,
    } in rows(s)
    {
        let head = hstack(
            widgets::Space::S,
            [
                text(t(name)).bold(),
                dot_el(standing.tone()),
                text(standing.label())
                    .css("font-size: 12px")
                    .foreground(Token::SecondaryText),
            ],
        )
        .css("flex-wrap: wrap")
        .fill_width();
        let mut row = vec![
            vstack(widgets::Space::XXS, [head, muted_el(t(desc))])
                .alignment(HorizontalAlignment::Leading)
                .fill_width()
                // In a narrow window the button goes under it.
                .css("flex-basis: 320px"),
        ];
        if let Some((label, a)) = action {
            row.push(button(t(label), act(msg(a))));
        }
        features.push(
            hstack(widgets::Space::M, row)
                .css("flex-wrap: wrap")
                .fill_width()
                .padding_edges(Edge::Vertical, widgets::Space::XXS)
                .as_row(),
        );
    }
    if s.location != "authorized" && cfg!(target_os = "macos") {
        features.push(muted_el(t("perm.locationFallback")));
    }
    features.push(end_row_el([
        button(t("common.retry"), act(msg(Msg::Refresh))).button_style(ButtonKind::Plain)
    ]));
    els.push(inset_group(t("perm.feature"), features));
    els.push(muted_el(t("perm.privacyNote")));
    els
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(s: &PermissionStatus, name: &str) -> Row {
        rows(s).into_iter().find(|r| r.name == name).unwrap()
    }

    #[test]
    fn calendar_and_location_ask_first_then_open_settings() {
        let mut s = PermissionStatus {
            calendar: "not_determined".into(),
            location: "denied".into(),
            ..PermissionStatus::default()
        };
        if cfg!(target_os = "macos") {
            assert_eq!(find(&s, "perm.calendar").button.unwrap().1, Msg::Request("calendar"));
            assert_eq!(find(&s, "perm.location").button.unwrap().1, Msg::Open("location"));
            assert_eq!(find(&s, "perm.location").standing, Standing::NotGranted);
            s.calendar = "authorized".into();
            assert_eq!(find(&s, "perm.calendar").standing, Standing::Granted);
        } else {
            let rest = rows(&s).into_iter().filter(|r| r.name != "perm.bluetooth");
            assert!(rest.into_iter().all(|r| r.standing == Standing::NotRequired));
        }
    }

    #[test]
    fn every_pane_named_is_one_the_daemon_knows() {
        for row in rows(&PermissionStatus::default()) {
            if let Some((_, Msg::Open(pane))) = row.button {
                serde_json::from_value::<skill_permissions::Pane>(json!(pane))
                    .unwrap_or_else(|e| panic!("{pane}: {e}"));
            }
        }
    }
}
