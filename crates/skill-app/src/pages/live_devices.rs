// SPDX-License-Identifier: GPL-3.0-only
//! Live's list of devices: what is connected, what is in range and what was
//! found, each with the one thing to do about it.

use serde_json::{Value, json};
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{
    HorizontalAlignment, VerticalAlignment, adaptive_grid, button, hstack, icon, inset_group, spacer, text,
    toggle_with, vstack,
};
use threers::ui::{Role, Semantics};

use crate::daemon::{Request, Snapshot, polled};
use crate::i18n::{t, tf};
use crate::pages::settings::devices::{Standing, StatusNow, standing, status_now};
use crate::pages::{Action, Route, settings};
use crate::shell::Shell;
use crate::widgets::{self, El, Tone, dot_el, muted_el, small_el};

/// What a row's button does.
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    Connect {
        id: String,
        pair: bool,
    },
    /// Instead of the device the session is on.
    Switch {
        id: String,
        pair: bool,
    },
    /// Ends the session (or the attempt at one).
    Disconnect,
    /// No more tries at one that failed.
    GiveUp,
    /// Recorded alongside, or let go; the session goes on.
    Alongside {
        name: String,
        on: bool,
    },
}

impl Act {
    fn requests(&self) -> Vec<Request> {
        let start = |path: &str, id: &str, pair: bool| {
            let mut out = vec![];
            if pair {
                out.push(Request::post("/v1/devices/pair", json!({ "id": id })));
            }
            out.push(Request::post(path, json!({ "target": id })));
            out
        };
        match self {
            Act::Connect { id, pair } => start("/v1/control/start-session", id, *pair),
            Act::Switch { id, pair } => start("/v1/control/switch-session", id, *pair),
            // (and not tried again)
            Act::Disconnect | Act::GiveUp => ["/v1/control/cancel-session", "/v1/control/cancel-retry"]
                .map(|p| Request::post(p, json!({})))
                .into(),
            Act::Alongside { name, on } => {
                vec![Request::post(
                    "/v1/control/companion",
                    json!({ "name": name, "on": on }),
                )]
            }
        }
    }

    fn label(&self) -> String {
        t(match self {
            Act::Connect { pair: true, .. } => "app.live.pairConnect",
            Act::Connect { .. } | Act::Alongside { on: true, .. } => "lsl.connect",
            Act::Switch { .. } => "app.live.switch",
            Act::Disconnect | Act::Alongside { on: false, .. } => "app.devices.disconnect",
            Act::GiveUp => "common.cancel",
        })
    }

    fn ends(&self) -> bool {
        matches!(self, Act::Disconnect | Act::GiveUp | Act::Alongside { on: false, .. })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub name: String,
    pub tone: Tone,
    pub said: String,
    pub detail: String,
    pub act: Option<Act>,
    /// Known and there: what its button does is the likely thing.
    pub ready: bool,
    /// When it was last there, for the known ones' order.
    pub seen: f64,
    /// Its photo's file.
    pub photo: Option<&'static str>,
    /// How it is reached (a new one's icon).
    pub bluetooth: bool,
    /// A paired one's id, and whether it is connected to unasked.
    pub auto: Option<(String, bool)>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Model {
    /// The known: connected, on its way or alongside; in range; away, the
    /// latest first.
    pub mine: Vec<Row>,
    /// Found nearby, never connected to; the nearest first.
    pub new: Vec<Row>,
    /// More than one connected, or looked for.
    pub several: bool,
}

/// The most devices found nearby, not paired, that are listed.
const MOST_FOUND: usize = 6;
/// Unseen for this long, a device is out of range.
const AWAY_S: f64 = 120.0;

pub fn model(snap: &Snapshot, auto_off: &[String]) -> Model {
    let status = snap.status.as_ref().map(status_now);
    let list = snap.read(polled::DEVICES).and_then(Value::as_array);
    let now = chrono::Utc::now().timestamp() as f64;
    let mut rows: Vec<(u8, Row)> = vec![];
    let mut listed: Vec<String> = vec![];
    for d in list.into_iter().flatten() {
        let (rank, mut r) = row(status.as_ref(), d, now);
        // (one paired: whether it is connected to when it turns up)
        let id = d["id"].as_str().unwrap_or("");
        if d["is_paired"] == true && !id.is_empty() {
            r.auto = Some((id.to_string(), !auto_off.iter().any(|o| o.eq_ignore_ascii_case(id))));
        }
        listed.push(r.name.to_lowercase());
        rows.push((rank, r));
    }
    // One the scanner does not list (virtual, over the network) is connected all the same.
    if let Some(s) = &status
        && let Some(name) = s.names.first()
        && matches!(s.state.as_str(), "connected" | "streaming" | "connecting" | "scanning")
        && !rows.iter().any(|(_, r)| r.act == Some(Act::Disconnect))
    {
        let id = s.ids.first().cloned().unwrap_or_default();
        rows.push(row(Some(s), &json!({ "id": id, "name": name, "is_paired": true }), now));
    }
    for c in status.iter().flat_map(|s| &s.companions) {
        if !listed.contains(&c.name.to_lowercase()) {
            let d = json!({ "id": "", "name": c.name, "is_paired": true });
            rows.push(row(status.as_ref(), &d, now));
        }
    }
    rows.sort_by(|(a, x), (b, y)| {
        (a.cmp(b))
            .then_with(|| y.seen.total_cmp(&x.seen))
            .then_with(|| x.name.cmp(&y.name))
    });
    let (new, mine): (Vec<_>, Vec<_>) = rows.into_iter().partition(|(rank, _)| *rank == FOUND);
    let rows = |v: Vec<(u8, Row)>| v.into_iter().map(|(_, r)| r);
    Model {
        mine: rows(mine).collect(),
        new: rows(new).take(MOST_FOUND).collect(),
        several: status
            .as_ref()
            .is_some_and(|s| s.companions.iter().any(|c| !c.released)),
    }
}

const ON: u8 = 0;
const ALONGSIDE: u8 = 1;
const HERE: u8 = 2;
const FOUND: u8 = 3;
const AWAY: u8 = 4;

fn is_wristband(name: &str) -> bool {
    name.to_lowercase().starts_with("emotibit")
}

fn row(s: Option<&StatusNow>, d: &Value, now: f64) -> (u8, Row) {
    let id = d["id"].as_str().unwrap_or("").to_string();
    let name = d["name"].as_str().unwrap_or(&id).to_string();
    let pair = d["is_paired"] != true;
    let photo = crate::photos::for_device(&name);
    let st: Standing = standing(s, d);
    let busy = s.is_some_and(|s| matches!(s.state.as_str(), "connected" | "streaming" | "connecting" | "scanning"));
    // A headset's session, which a wristband does not take over.
    let headset = busy && s.is_some_and(|s| !s.names.iter().any(|n| is_wristband(n)));
    let here = now - d["last_seen"].as_f64().unwrap_or(0.0) < AWAY_S;
    let (rank, act) = match () {
        () if st.alongside => (
            ALONGSIDE,
            Some(Act::Alongside {
                name: name.clone(),
                on: st.released,
            }),
        ),
        () if st.running => (ON, Some(Act::Disconnect)),
        () if st.tone == Tone::Bad && s.is_some_and(|s| s.retry.is_some()) => (ON, Some(Act::GiveUp)),
        // Paired since the session began: with the next one.
        () if headset && is_wristband(&name) => (if here { HERE } else { AWAY }, None),
        () if busy => (
            if pair {
                FOUND
            } else if here {
                HERE
            } else {
                AWAY
            },
            here.then_some(Act::Switch { id, pair }),
        ),
        () => (
            if pair {
                FOUND
            } else if here {
                HERE
            } else {
                AWAY
            },
            Some(Act::Connect { id, pair }),
        ),
    };
    let (tone, said, detail) = if pair {
        (Tone::Idle, transport(d), signal(d))
    } else if matches!(rank, HERE | AWAY) && st.tone == Tone::Idle {
        let seen = d["last_seen"].as_f64().unwrap_or(0.0);
        let said = t(if here {
            "app.devices.inRange"
        } else {
            "app.devices.notInRange"
        });
        let detail = match () {
            () if headset && is_wristband(&name) => t("app.live.nextSession"),
            () if here || seen <= 0.0 => String::new(),
            () => tf("app.live.lastUsed", &[("ago", &crate::format::ago(seen))]),
        };
        (Tone::Idle, said, detail)
    } else {
        (st.tone, st.said, st.detail.join(" · "))
    };
    (
        rank,
        Row {
            name,
            tone,
            said,
            detail,
            act,
            ready: matches!(rank, ALONGSIDE | HERE),
            // (a new one's: how near it is, to the nearest ten)
            seen: if pair {
                let near = d["last_rssi"].as_f64().unwrap_or(0.0);
                if near == 0.0 {
                    -200.0
                } else {
                    (near / 10.0).round() * 10.0
                }
            } else {
                d["last_seen"].as_f64().unwrap_or(0.0)
            },
            photo,
            bluetooth: d["transport"] == "ble",
            auto: None,
        },
    )
}

/// How a device found is reached.
fn transport(d: &Value) -> String {
    match d["transport"].as_str().unwrap_or("") {
        "ble" => "Bluetooth".to_string(),
        "usb_serial" => "USB".into(),
        "wifi" => "Wi-Fi".into(),
        "lsl" => "LSL".into(),
        other => other.replace('_', " "),
    }
}

/// How well it is heard, in words.
fn signal(d: &Value) -> String {
    match d["last_rssi"].as_i64().unwrap_or(0) {
        0 => String::new(),
        -60.. => t("app.live.signalStrong"),
        -78..-60 => t("app.live.signalFair"),
        _ => t("app.live.signalWeak"),
    }
}

fn region(el: El, name: &str) -> El {
    el.css("align-self: stretch")
        .semantics(Semantics::new(Role::Region).label(t(name)))
}

/// The user's own devices.
pub fn mine(m: &Model) -> El {
    let mut rows: Vec<El> = m.mine.iter().map(known).collect();
    if rows.is_empty() {
        rows.push(muted_el(t("app.live.none")));
    }
    region(inset_group(t("app.live.mine"), rows), "app.live.mine")
}

/// Those found nearby and never connected to; with `links`, All Devices
/// and Virtual Devices under them (not while the first-run card above has
/// the same two).
/// `quiet`: a device records, so with none new there is no "looking" to show
/// (only the links).
pub fn new(m: &Model, with_links: bool, quiet: bool) -> El {
    if quiet && m.new.is_empty() && with_links {
        return links();
    }
    let new = if m.new.is_empty() {
        // Looking, and what to do meanwhile.
        vstack(
            widgets::Space::XS,
            [
                text(t("app.live.looking")),
                small_el(t("app.live.lookingHint")),
                // (no bar: the scan never ends, and a bar moving for ever
                // would keep the window drawing for ever)
            ],
        )
        .alignment(HorizontalAlignment::Leading)
        .fill_width()
        .css("padding: 4px 4px 8px")
    } else {
        adaptive_grid(215.0, widgets::Space::M, m.new.iter().map(tile))
    };
    region(
        vstack(
            widgets::Space::S,
            [
                text(t("app.live.new"))
                    .css("font-size: 13px; font-weight: 600; padding: 8px 4px 0")
                    .semantics(Semantics::new(Role::Heading(2)).label(t("app.live.new"))),
                new.fill_width(),
            ]
            .into_iter()
            .chain(with_links.then(links)),
        )
        .alignment(HorizontalAlignment::Leading),
        "app.live.new",
    )
}

/// To every device, and to the virtual ones.
fn links() -> El {
    hstack(
        widgets::Space::S,
        [
            button(t("app.live.all"), |s: &mut Shell| {
                s.settings_msg(settings::Msg::Tab(settings::Tab::Devices));
                s.navigate(Route::Settings);
            })
            .button_style(ButtonKind::Secondary),
            button(Route::VirtualDevices.title(), |s: &mut Shell| {
                s.navigate(Route::VirtualDevices);
            })
            .button_style(ButtonKind::Secondary),
        ],
    )
    .css("flex-wrap: wrap")
}

/// Its photo, or an icon of how it is reached.
fn portrait(r: &Row, size: f32) -> El {
    if let Some(tile) = r.photo.and_then(|f| widgets::photo_tile(f, size)) {
        return tile;
    }
    let markup = if r.bluetooth {
        r#"<path d="m7 7 10 10-5 5V2l5 5L7 17"/>"#
    } else {
        r#"<path d="M2 12h3l2.5-7 4 14 4-10 2 3h4.5"/>"#
    };
    let box_size = size + 8.0;
    hstack(0.0, [icon(markup, size * 0.5, 1.7).foreground(Token::SecondaryText)])
        .vertical_alignment(VerticalAlignment::Center)
        .corner_radius(10.0)
        .fixed_color("background", &widgets::css_rgba(widgets::color::TRACK()))
        .css(&format!(
            "width: {box_size}px; height: {box_size}px; justify-content: center; flex-shrink: 0"
        ))
}

fn act_button(r: &Row) -> Option<El> {
    let a = r.act.as_ref()?;
    let requests = a.requests();
    let quiet = a.ends() || !r.ready || matches!(a, Act::Switch { .. });
    Some(
        button(a.label(), move |s: &mut Shell| {
            for r in &requests {
                s.perform(Action::Daemon(r.clone()));
            }
        })
        .button_style(if quiet {
            ButtonKind::Secondary
        } else {
            ButtonKind::Primary
        })
        // (the same words on every row: whose they are)
        .semantics(Semantics::new(Role::Button).label(format!("{}: {}", a.label(), r.name)))
        .css("flex-shrink: 0"),
    )
}

/// One of the user's own, in a row.
fn known(r: &Row) -> El {
    let status = hstack(
        6.0,
        [
            dot_el(r.tone),
            text(r.said.as_str())
                .css("font-size: 12px")
                .foreground(Token::SecondaryText)
                .wraps(),
        ],
    )
    .vertical_alignment(VerticalAlignment::Center);
    let mut words = vec![text(r.name.as_str()).bold().wraps(), status];
    words.extend((!r.detail.is_empty()).then(|| small_el(r.detail.as_str())));
    let mut row = vec![
        portrait(r, 36.0),
        vstack(2.0, words)
            .alignment(HorizontalAlignment::Leading)
            .fill_width()
            .css("flex-basis: 150px; min-width: 0")
            .semantics(
                Semantics::new(Role::Status)
                    .label(format!("{}: {}", r.name, r.said))
                    .live(),
            ),
    ];
    if let Some((id, on)) = &r.auto {
        let (id, on) = (id.clone(), *on);
        let name = format!("{}: {}", t("app.devices.auto"), r.name);
        row.push(
            toggle_with(name, small_el(t("app.live.auto")), on, move |s: &mut Shell, _| {
                s.perform(Action::Settings(settings::Msg::Devices(settings::devices::Msg::Auto(
                    id.clone(),
                    !on,
                ))));
            })
            .help(t(if is_wristband(&r.name) {
                "app.devices.autoAlongside"
            } else {
                "app.devices.autoDesc"
            }))
            .css("flex-shrink: 0"),
        );
    }
    row.extend(act_button(r));
    hstack(widgets::Space::M, row)
        .vertical_alignment(VerticalAlignment::Center)
        .fill_width()
        .as_row()
        .key(r.name.clone())
}

/// One never connected to, in a tile with a broken edge.
fn tile(r: &Row) -> El {
    let how = [r.said.as_str(), r.detail.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let head = hstack(
        widgets::Space::S,
        [
            portrait(r, 28.0),
            vstack(2.0, [text(r.name.as_str()).bold().wraps(), small_el(how)])
                .alignment(HorizontalAlignment::Leading)
                .fill_width()
                .css("min-width: 0"),
        ],
    )
    .vertical_alignment(VerticalAlignment::Center)
    .fill_width();
    let mut parts = vec![head, spacer()];
    parts.extend(act_button(r));
    vstack(widgets::Space::S, parts)
        .alignment(HorizontalAlignment::Leading)
        .padding(widgets::Space::M)
        .corner_radius(12.0)
        .border(Token::Border, 1.0)
        .css("border-style: dashed; min-width: 0; align-self: stretch")
        .semantics(Semantics::new(Role::Group).label(r.name.as_str()))
        .key(r.name.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::tests::connected;

    fn devices(snap: &mut Snapshot) {
        let now = chrono::Utc::now().timestamp();
        snap.reads.insert(
            polled::DEVICES,
            json!([
                { "id": "usb:x", "name": "Cyton", "last_seen": now, "is_paired": false, "transport": "usb_serial" },
                { "id": "ble:a", "name": "Away", "last_seen": now - 9000, "is_paired": true, "transport": "ble" },
                { "id": "ble:h", "name": "Here", "last_seen": now, "is_paired": true, "transport": "ble" },
                { "id": "ble:e", "name": "EmotiBit-1", "last_seen": now, "is_paired": true, "transport": "ble" },
            ]),
        );
    }

    fn acts(m: &Model) -> Vec<(&str, Option<Act>)> {
        (m.mine.iter().chain(&m.new))
            .map(|r| (r.name.as_str(), r.act.clone()))
            .collect()
    }

    #[test]
    fn with_nothing_connected_each_can_be() {
        crate::i18n::set_language("en");
        let mut snap = connected();
        let s = snap.status.as_mut().unwrap();
        (s.state, s.device_name, s.device_id) = ("disconnected".into(), None, None);
        (s.target_id, s.target_name, s.target_display_name) = (None, None, None);
        devices(&mut snap);
        let connect = |id: &str, pair| Some(Act::Connect { id: id.into(), pair });
        let m = model(&snap, &["BLE:A".into()]);
        let auto: Vec<_> = (m.mine.iter().chain(&m.new)).map(|r| r.auto.clone()).collect();
        let on = |id: &str, on| Some((id.to_string(), on));
        assert_eq!(auto, [on("ble:e", true), on("ble:h", true), on("ble:a", false), None]);
        assert_eq!(
            acts(&m),
            [
                ("EmotiBit-1", connect("ble:e", false)),
                ("Here", connect("ble:h", false)),
                ("Away", connect("ble:a", false)),
                ("Cyton", connect("usb:x", true)),
            ]
        );
        // One found is paired first.
        let paths: Vec<String> = (m.new[0].act.as_ref().unwrap().requests().iter())
            .map(|r| format!("{r:?}"))
            .collect();
        assert!(paths[0].contains("/v1/devices/pair") && paths[1].contains("/v1/control/start-session"));
    }

    #[test]
    fn one_connected_is_let_go_of_and_others_switched_to() {
        crate::i18n::set_language("en");
        let mut snap = connected();
        devices(&mut snap);
        let m = model(&snap, &[]);
        let first = &m.mine[0];
        assert_eq!((first.tone, first.act.clone()), (Tone::Good, Some(Act::Disconnect)));
        let switch = |id: &str, pair| Some(Act::Switch { id: id.into(), pair });
        assert_eq!(
            acts(&m)[1..],
            [
                // Not taking the headset's session over.
                ("EmotiBit-1", None),
                ("Here", switch("ble:h", false)),
                ("Away", None),
                ("Cyton", switch("usb:x", true)),
            ]
        );
        // The wristband alongside: let go of by itself, and asked back.
        let companion = |released: bool| skill_daemon_common::CompanionStatus {
            name: "EmotiBit-1".into(),
            connected: !released,
            released,
            ..Default::default()
        };
        for released in [false, true] {
            snap.status.as_mut().unwrap().companions = vec![companion(released)];
            let m = model(&snap, &[]);
            let r = m.mine.iter().find(|r| r.name == "EmotiBit-1").unwrap();
            let on = released;
            assert_eq!(
                r.act,
                Some(Act::Alongside {
                    name: "EmotiBit-1".into(),
                    on
                })
            );
            assert_eq!(r.tone, if released { Tone::Idle } else { Tone::Good });
        }
    }
}
