// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Devices: the headsets paired (which one connects by default,
//! forgetting one) and found nearby (pairing one), the scanner's transports,
//! the OpenBCI board and how to reach it, the cloud devices' credentials,
//! the supported-devices guide (from the daemon's catalog) and the device
//! log. A port of DevicesTab.svelte; its Oura ring sync and Emotiv Cortex
//! status are still to come.
//!
//! The device list and log are polled while the tab shows. Credentials are
//! never shown back: each says whether it is set, and a new value replaces it.

use serde_json::{Value, json};
use threers::ui::binding::Binding;
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{
    Edge, HorizontalAlignment, VerticalAlignment, button, hstack, inset_group, text, text_field, vstack,
};

use super::{Msg as SettingsMsg, TabData};
use threers::ui::{Role, Semantics};

use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::{t, tf};
use crate::pages::Action;
use crate::shell::Shell;
use crate::widgets::{self, El, Tone, act, choices_el, dot_el, muted_el, setting_el, small_el, toggle_el};

pub const SCANNER_PATH: &str = "/v1/settings/scanner-config";
pub const API_PATH: &str = "/v1/settings/device-api-config";
pub const OPENBCI_PATH: &str = "/v1/settings/openbci-config";
const T_SCANNER: &str = "dev.scanner";
const AUTO_PATH: &str = "/v1/settings/auto-connect-off";
const T_AUTO: &str = "devices.auto";
const T_API: &str = "dev.api";
const T_OPENBCI: &str = "dev.openbci";
const T_PORTS: &str = "dev.ports";
const T_DISCARD: &str = "dev.discard-unworn";
const DISCARD_PATH: &str = "/v1/settings/discard-unworn";
/// The supported-devices catalog: companies, their models, how to connect.
pub const SUPPORTED_PATH: &str = "/v1/settings/supported-devices";
const T_SUPPORTED: &str = "dev.supported";

const BOARDS: [(&str, &str); 7] = [
    ("ganglion", "Ganglion (BLE)"),
    ("ganglion_wifi", "Ganglion (WiFi)"),
    ("cyton", "Cyton (USB)"),
    ("cyton_wifi", "Cyton (WiFi)"),
    ("cyton_daisy", "Cyton + Daisy (USB)"),
    ("cyton_daisy_wifi", "Cyton + Daisy (WiFi)"),
    ("galea", "Galea"),
];
const BRAINMASTER: [(&str, &str); 4] = [
    ("atlantis4", "Atlantis 4"),
    ("atlantis2", "Atlantis 2"),
    ("discovery", "Discovery"),
    ("freedom", "Freedom"),
];
/// The credentials, in the API config: (service title key, key, label key, secret).
pub const CREDENTIALS: [(&str, &str, &str, bool); 7] = [
    (
        "settings.deviceApi.emotivTitle",
        "emotiv_client_id",
        "settings.deviceApi.clientId",
        false,
    ),
    (
        "settings.deviceApi.emotivTitle",
        "emotiv_client_secret",
        "settings.deviceApi.clientSecret",
        true,
    ),
    (
        "settings.deviceApi.idunTitle",
        "idun_api_token",
        "settings.deviceApi.apiToken",
        true,
    ),
    (
        "settings.deviceApi.neurosityTitle",
        "neurosity_device_id",
        "settings.deviceApi.neurosityDeviceId",
        false,
    ),
    (
        "settings.deviceApi.neurosityTitle",
        "neurosity_email",
        "settings.deviceApi.neurosityEmail",
        false,
    ),
    (
        "settings.deviceApi.neurosityTitle",
        "neurosity_password",
        "settings.deviceApi.neurosityPassword",
        true,
    ),
    (
        "settings.deviceApi.ouraTitle",
        "oura_access_token",
        "settings.deviceApi.ouraAccessToken",
        true,
    ),
];

#[derive(Debug, Default)]
pub struct State {
    pub scanner: TabData,
    pub api: TabData,
    pub openbci: TabData,
    pub ports: Option<Vec<String>>,
    /// A new value typed for a credential: (key, value).
    pub editing: Option<(String, String)>,
    /// The paired devices not connected to on their own.
    pub auto_off: Vec<String>,
    /// The serial port / WiFi address as typed for OpenBCI.
    pub openbci_address: String,
    /// Recordings in which the headset was never worn are deleted.
    pub discard_unworn: Option<bool>,
    /// The supported-devices catalog, as the daemon serves it.
    pub supported: Option<Value>,
    /// What the supported-devices search has typed.
    pub supported_query: String,
    /// The company whose connection steps are shown.
    pub supported_open: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Pair(String),
    Forget(String),
    /// A session on it; instead of the one there is, if there is one.
    Connect(String, bool),
    /// Recorded alongside (by name), or let go.
    Alongside(String, bool),
    Disconnect,
    /// Connect to it when it turns up, or not.
    Auto(String, bool),
    Scanner(&'static str, bool),
    Board(&'static str),
    Port(String),
    SaveAddress,
    ConnectOpenbci,
    BrainMaster(&'static str),
    EditCredential(&'static str),
    SaveCredential,
    ClearCredential(&'static str),
    CancelCredential,
    RefreshPorts,
    /// Delete recordings in which the headset was never worn, or keep them.
    DiscardUnworn(bool),
    /// Show a supported company's connection steps, or hide them.
    ToggleCompany(String),
}

/// Which paired devices are not connected to unasked (Live shows it too).
pub fn read_auto() -> Request {
    Request::Fetch(Fetch::get(AUTO_PATH, T_AUTO))
}

pub fn on_enter() -> Vec<Request> {
    [
        (SCANNER_PATH, T_SCANNER),
        (API_PATH, T_API),
        (OPENBCI_PATH, T_OPENBCI),
        (AUTO_PATH, T_AUTO),
        ("/v1/device/serial-ports", T_PORTS),
        (DISCARD_PATH, T_DISCARD),
        (SUPPORTED_PATH, T_SUPPORTED),
    ]
    .into_iter()
    .map(|(p, tag)| Request::Fetch(Fetch::get(p, tag)))
    .collect()
}

/// Sets `key` in `data`'s config and sends the whole config back.
fn save(data: &mut TabData, path: &str, key: &str, v: Value) -> Vec<Request> {
    let Some(cfg) = data.value.as_mut().and_then(Value::as_object_mut) else {
        return vec![];
    };
    cfg.insert(key.into(), v);
    vec![Request::post(path, Value::Object(cfg.clone()))]
}

impl State {
    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        match msg {
            Msg::Pair(id) => vec![Request::post("/v1/devices/pair", json!({ "id": id }))],
            Msg::DiscardUnworn(on) => {
                self.discard_unworn = Some(on);
                vec![Request::post(DISCARD_PATH, json!({ "value": on }))]
            }
            Msg::Forget(id) => vec![Request::post("/v1/devices/forget", json!({ "id": id }))],
            Msg::Connect(id, instead) => {
                let path = if instead {
                    "/v1/control/switch-session"
                } else {
                    "/v1/control/start-session"
                };
                vec![Request::post(path, json!({ "target": id }))]
            }
            Msg::Alongside(name, on) => {
                vec![Request::post(
                    "/v1/control/companion",
                    json!({ "name": name, "on": on }),
                )]
            }
            Msg::Disconnect => vec![Request::post("/v1/control/cancel-session", json!({}))],
            Msg::Auto(id, on) => {
                self.auto_off.retain(|off| !off.eq_ignore_ascii_case(&id));
                if !on {
                    self.auto_off.push(id);
                }
                vec![Request::post(AUTO_PATH, json!(self.auto_off))]
            }
            Msg::Scanner(key, on) => save(&mut self.scanner, SCANNER_PATH, key, json!(on)),
            Msg::Board(b) => save(&mut self.openbci, OPENBCI_PATH, "board", json!(b)),
            Msg::Port(p) => {
                self.openbci_address = p.clone();
                save(&mut self.openbci, OPENBCI_PATH, "serial_port", json!(p))
            }
            Msg::SaveAddress => {
                let wifi = self
                    .openbci
                    .value
                    .as_ref()
                    .and_then(|c| c["board"].as_str())
                    .is_some_and(|b| b.ends_with("_wifi"));
                let galea = self.openbci.value.as_ref().is_some_and(|c| c["board"] == "galea");
                let key = if galea {
                    "galea_ip"
                } else if wifi {
                    "wifi_shield_ip"
                } else {
                    "serial_port"
                };
                let v = self.openbci_address.trim().to_string();
                save(&mut self.openbci, OPENBCI_PATH, key, json!(v))
            }
            Msg::ConnectOpenbci => vec![Request::post(
                "/v1/control/start-session",
                json!({ "target": "openbci" }),
            )],
            Msg::BrainMaster(m) => save(&mut self.api, API_PATH, "brainmaster_model", json!(m)),
            Msg::EditCredential(key) => {
                self.editing = Some((key.to_string(), String::new()));
                vec![]
            }
            Msg::CancelCredential => {
                self.editing = None;
                vec![]
            }
            Msg::SaveCredential => {
                let Some((key, value)) = self.editing.take() else {
                    return vec![];
                };
                save(&mut self.api, API_PATH, &key, json!(value.trim()))
            }
            Msg::ClearCredential(key) => save(&mut self.api, API_PATH, key, json!("")),
            Msg::RefreshPorts => vec![Request::Fetch(Fetch::get("/v1/device/serial-ports", T_PORTS))],
            Msg::ToggleCompany(id) => {
                self.supported_open = if self.supported_open.as_deref() == Some(id.as_str()) {
                    None
                } else {
                    Some(id)
                };
                vec![]
            }
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched]) {
        let loaded = |v: &Value| TabData {
            value: Some(v.clone()),
            dirty: false,
        };
        for f in fetched {
            let Fetched::Json { tag, value } = f else { continue };
            match *tag {
                T_SCANNER => self.scanner = loaded(value),
                T_DISCARD => self.discard_unworn = value["value"].as_bool(),
                T_SUPPORTED => self.supported = Some(value.clone()),
                T_API => self.api = loaded(value),
                T_AUTO => {
                    self.auto_off = value
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect();
                }
                T_OPENBCI => {
                    let c = value;
                    let addr = match c["board"].as_str().unwrap_or("") {
                        "galea" => &c["galea_ip"],
                        b if b.ends_with("_wifi") => &c["wifi_shield_ip"],
                        _ => &c["serial_port"],
                    };
                    self.openbci_address = addr.as_str().unwrap_or("").to_string();
                    self.openbci = loaded(value);
                }
                T_PORTS => {
                    self.ports = Some(
                        value
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|p| p.as_str().map(str::to_string))
                            .collect(),
                    );
                }
                _ => {}
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub devices: Option<Value>,
    pub log: Option<Value>,
    pub scanner: Option<Value>,
    /// The API config with every credential replaced by whether it is set.
    pub api: Option<Value>,
    pub openbci: Option<Value>,
    pub ports: Option<Vec<String>>,
    pub editing: Option<String>,
    pub auto_off: Vec<String>,
    /// Where the daemon says the session and what is beside it stand.
    pub status: Option<Box<StatusNow>>,
    pub discard_unworn: Option<bool>,
    pub supported: Option<Value>,
    pub supported_query: String,
    pub supported_open: Option<String>,
}

/// What of the daemon's status says where each device stands.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusNow {
    pub state: String,
    /// The session's device, by id and name.
    pub ids: Vec<String>,
    pub names: Vec<String>,
    pub battery: f32,
    pub error: Option<String>,
    pub retry: Option<(u32, u32)>,
    /// How many channels, and how many of them read well.
    pub channels: (usize, usize),
    pub companions: Vec<skill_daemon_common::CompanionStatus>,
}

pub fn status_now(s: &skill_daemon_common::StatusResponse) -> StatusNow {
    let some = |v: &[&Option<String>]| v.iter().filter_map(|x| (*x).clone()).collect();
    StatusNow {
        state: s.state.clone(),
        ids: some(&[&s.device_id, &s.target_id]),
        names: some(&[&s.device_name, &s.target_display_name, &s.target_name]),
        battery: s.battery,
        error: s.device_error.clone(),
        retry: (s.retry_attempt > 0).then_some((s.retry_attempt, s.retry_countdown_secs)),
        channels: (
            s.channel_quality.len(),
            s.channel_quality
                .iter()
                .filter(|q| matches!(q.as_str(), "good" | "fair"))
                .count(),
        ),
        companions: s.companions.clone(),
    }
}

/// Where a paired device stands.
#[derive(Debug, Clone, PartialEq)]
pub struct Standing {
    pub tone: Tone,
    pub said: String,
    /// More about it: battery, signal, what went wrong.
    pub detail: Vec<String>,
    /// Its session can be ended (or the attempt at one); else started.
    pub running: bool,
    /// It is recorded alongside: not for it to start or end.
    pub alongside: bool,
    /// Alongside no more, by hand.
    pub released: bool,
}

pub fn standing(s: Option<&StatusNow>, d: &Value) -> Standing {
    let (id, name) = (d["id"].as_str().unwrap_or(""), d["name"].as_str().unwrap_or(""));
    let mut out = Standing {
        tone: Tone::Idle,
        said: t("app.dash.notConnected"),
        detail: vec![],
        running: false,
        alongside: false,
        released: false,
    };
    if let Some(s) = s {
        let battery = |b: f32| format!("{} {b:.0}%", t("app.dash.battery"));
        if let Some(c) = s.companions.iter().find(|c| c.name.eq_ignore_ascii_case(name)) {
            out.alongside = true;
            out.released = c.released;
            if c.released {
                return out;
            }
            (out.tone, out.said) = if c.connected {
                (Tone::Good, t("app.dash.alongside"))
            } else {
                (Tone::Warn, t("app.dash.looking"))
            };
            out.detail.extend(c.battery.map(battery));
            for (key, v) in &c.readings {
                if let Some(sig) = crate::pages::body::by_id(key) {
                    out.detail.push(format!("{} {}", sig.name(), sig.shown(*v)));
                }
            }
            return out;
        }
        let this = s.ids.iter().any(|i| i.eq_ignore_ascii_case(id)) || s.names.iter().any(|n| n == name);
        if this {
            match s.state.as_str() {
                "connected" | "streaming" => {
                    (out.tone, out.said, out.running) = (Tone::Good, t("app.devices.connected"), true);
                    out.detail.extend((s.battery > 0.0).then(|| battery(s.battery)));
                    let (all, well) = s.channels;
                    out.detail.extend((all > 0).then(|| {
                        tf(
                            "app.devices.channelsGood",
                            &[("good", &well.to_string()), ("n", &all.to_string())],
                        )
                    }));
                    return out;
                }
                "connecting" | "scanning" => {
                    (out.tone, out.said, out.running) = (Tone::Warn, t("lsl.connecting"), true);
                }
                _ => {}
            }
            if let Some(e) = &s.error {
                if !out.running {
                    out.tone = Tone::Bad;
                }
                out.detail.push(e.clone());
            }
            if let Some((attempt, secs)) = s.retry {
                out.detail.push(tf(
                    "app.dash.retryIn",
                    &[("attempt", &attempt.to_string()), ("secs", &secs.to_string())],
                ));
            }
            if out.running || out.tone == Tone::Bad {
                return out;
            }
        }
    }
    // Not connected: about, or when it last was.
    let seen = d["last_seen"].as_f64().unwrap_or(0.0);
    out.detail
        .push(if chrono::Utc::now().timestamp() as f64 - seen < 120.0 {
            t("app.devices.inRange")
        } else {
            format!("{} · {}", t("app.devices.notInRange"), crate::format::ago(seen))
        });
    out
}

pub fn model(s: &State, snap: &crate::daemon::Snapshot) -> Model {
    let api = s.api.value.as_ref().map(|c| {
        let mut c = c.clone();
        for (_, key, ..) in CREDENTIALS {
            let set = c[key].as_str().is_some_and(|v| !v.is_empty());
            c[key] = json!(set);
        }
        c
    });
    Model {
        devices: snap.read(crate::daemon::polled::DEVICES).cloned(),
        log: snap.read(crate::daemon::polled::DEVICE_LOG).cloned(),
        auto_off: s.auto_off.clone(),
        scanner: s.scanner.value.clone(),
        api,
        openbci: s.openbci.value.clone(),
        ports: s.ports.clone(),
        editing: s.editing.as_ref().map(|(k, _)| k.clone()),
        status: snap.status.as_ref().map(|s| Box::new(status_now(s))),
        discard_unworn: s.discard_unworn,
        supported: s.supported.clone(),
        supported_query: s.supported_query.clone(),
        supported_open: s.supported_open.clone(),
    }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Devices(m))
}

pub fn view(m: &Model) -> Vec<El> {
    let list: Vec<Value> = m
        .devices
        .as_ref()
        .and_then(|d| d.as_array().cloned())
        .unwrap_or_default();
    let (paired, found): (Vec<&Value>, Vec<&Value>) = list.iter().partition(|d| d["is_paired"] == true);
    let mut els = vec![paired_section(m, &paired)];
    // What is kept of a recording.
    els.extend(m.discard_unworn.map(|on| {
        inset_group(
            t("app.devices.recording"),
            [toggle_el(
                &t("app.devices.discardUnworn"),
                &t("app.devices.discardUnwornDesc"),
                on,
                msg(Msg::DiscardUnworn(!on)),
            )],
        )
    }));
    els.push(found_section(m, &found));
    els.extend(m.scanner.as_ref().map(scanner_section));
    els.extend(m.openbci.as_ref().map(|ob| openbci_section(m, ob)));
    els.extend(m.api.as_ref().map(|api| api_section(m, api)));
    els.push(supported_section(m));
    els.push(log_section(m));
    els
}

/// A company in the supported-devices guide, translated.
#[derive(Debug, Clone, PartialEq)]
pub struct CompanyRow {
    pub id: String,
    pub name: String,
    /// Each model's name, whether it connects through the iOS app only, and
    /// its photo.
    pub models: Vec<(String, bool, Option<&'static str>)>,
    /// How to connect, in order.
    pub steps: Vec<String>,
}

/// The catalog's companies whose name or a model's name contains `query`
/// (ignoring case), in alphabetical order of their names as shown (so in the
/// language shown). A company that matches by name keeps all its models; one
/// that matches by model keeps only those.
pub fn supported_rows(catalog: &Value, query: &str) -> Vec<CompanyRow> {
    let q = query.trim().to_lowercase();
    let key = |v: &Value| t(v.as_str().unwrap_or(""));
    let mut rows: Vec<CompanyRow> = catalog
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let name = key(&c["name_key"]);
            let models: Vec<(String, bool, Option<&'static str>)> = c["devices"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|d| {
                    let photo = d["image"].as_str().and_then(crate::photos::for_catalog);
                    (key(&d["name_key"]), d["ios_only"] == true, photo)
                })
                .collect();
            let models = if q.is_empty() || name.to_lowercase().contains(&q) {
                models
            } else {
                let hits: Vec<_> = models
                    .into_iter()
                    .filter(|(n, ..)| n.to_lowercase().contains(&q))
                    .collect();
                if hits.is_empty() {
                    return None;
                }
                hits
            };
            Some(CompanyRow {
                id: c["id"].as_str().unwrap_or("").to_string(),
                name,
                models,
                steps: c["instruction_keys"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(key)
                    .collect(),
            })
        })
        .collect();
    rows.sort_by_cached_key(|r| sort_key(&r.name));
    rows
}

/// `name` without accents, lowercased: "Ōura" sorts as "oura".
fn sort_key(name: &str) -> String {
    use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
    name.nfd()
        .filter(|c| !is_combining_mark(*c))
        .collect::<String>()
        .to_lowercase()
}

/// Every device skill can record from, searchable, with how to connect each.
fn supported_section(m: &Model) -> El {
    let query = Binding::new(
        |s: &Shell| s.settings.devices.supported_query.clone(),
        |s: &mut Shell, v| s.settings.devices.supported_query = v,
    );
    let mut c = vec![text_field(t("settings.supportedDevices.search"), query).fill_width()];
    let Some(catalog) = &m.supported else {
        c.push(widgets::loading_el());
        return inset_group(t("settings.supportedDevices.title"), c);
    };
    let rows = supported_rows(catalog, &m.supported_query);
    if rows.is_empty() {
        c.push(muted_el(t("common.noResults")));
    }
    for r in rows {
        let open = m.supported_open.as_deref() == Some(r.id.as_str());
        let shown = |n: &str, ios: bool| {
            if ios {
                format!("{n} ({})", t("devices.iosOnly"))
            } else {
                n.to_string()
            }
        };
        let models = r
            .models
            .iter()
            .map(|(n, ios, _)| shown(n, *ios))
            .collect::<Vec<_>>()
            .join(" · ");
        let toggle = t(if open {
            "common.close"
        } else {
            "settings.supportedDevices.howToConnect"
        });
        // The company's face: its first model's photo.
        let face = r
            .models
            .iter()
            .find_map(|(.., p)| p.and_then(|f| widgets::photo_tile(f, 52.0)));
        let words = vstack(
            widgets::Space::XXS,
            [text(r.name.as_str()).bold().wraps(), small_el(models)],
        )
        .alignment(HorizontalAlignment::Leading)
        .fill_width()
        .css("min-width: 0");
        let mut col = vec![
            hstack(
                widgets::Space::M,
                face.into_iter().chain([
                    words,
                    button(toggle, act(msg(Msg::ToggleCompany(r.id.clone())))).button_style(ButtonKind::Plain),
                ]),
            )
            .vertical_alignment(VerticalAlignment::Center)
            .fill_width(),
        ];
        if open {
            // Every model, pictured and named, then how to connect.
            let gallery = r.models.iter().map(|(n, ios, p)| {
                let caption = small_el(shown(n, *ios))
                    .wraps()
                    .css("max-width: 96px; text-align: center");
                vstack(
                    widgets::Space::XS,
                    p.and_then(|f| widgets::photo_tile(f, 88.0))
                        .into_iter()
                        .chain([caption]),
                )
                .alignment(HorizontalAlignment::Center)
                .css("width: 96px")
            });
            col.push(widgets::flow_el(gallery).padding_edges(Edge::Top, widgets::Space::S));
            for (i, step) in r.steps.iter().enumerate() {
                col.push(text(format!("{}. {step}", i + 1)).wraps().css("font-size: 13px"));
            }
        }
        c.push(vstack(widgets::Space::XXS, col).fill_width());
    }
    inset_group(t("settings.supportedDevices.title"), c)
}

/// The devices this computer knows.
fn paired_section(m: &Model, paired: &[&Value]) -> El {
    let mut c = vec![];
    if m.devices.is_none() {
        c.push(widgets::loading_el());
    } else if paired.is_empty() {
        c.push(widgets::empty_el(
            super::icons::of(super::Tab::Devices),
            t("devices.noPaired"),
            t("devices.noPairedHint"),
        ));
    }
    let busy =
        (m.status.as_ref()).is_some_and(|s| matches!(s.state.as_str(), "connected" | "streaming" | "connecting"));
    for d in paired {
        let id = d["id"].as_str().unwrap_or("").to_string();
        let name = d["name"].as_str().unwrap_or(&id).to_string();
        let auto = !m.auto_off.iter().any(|off| off.eq_ignore_ascii_case(&id));
        let st = standing(m.status.as_deref(), d);
        let mut words = vec![
            hstack(
                widgets::Space::S,
                [
                    text(name.as_str()).bold().wraps(),
                    dot_el(st.tone),
                    text(st.said.as_str()).css("font-size: 13px").wraps(),
                ],
            )
            .css("flex-wrap: wrap; row-gap: 2px")
            .fill_width(),
        ];
        words.extend((!st.detail.is_empty()).then(|| muted_el(st.detail.join(" · "))));
        let mut row: Vec<El> = crate::photos::for_device(&name)
            .and_then(|f| widgets::photo_tile(f, 44.0))
            .into_iter()
            .collect();
        row.extend([vstack(widgets::Space::XXS, words)
            .alignment(HorizontalAlignment::Leading)
            .fill_width()
            .css("flex-basis: 220px")
            .semantics(
                Semantics::new(Role::Status)
                    .label(format!("{name}: {}", st.said))
                    .live(),
            )]);
        if st.running {
            row.push(button(t("app.devices.disconnect"), act(msg(Msg::Disconnect))));
        } else if st.alongside {
            let label = if st.released {
                "lsl.connect"
            } else {
                "app.devices.disconnect"
            };
            row.push(button(t(label), act(msg(Msg::Alongside(name.clone(), st.released)))));
        } else {
            row.push(
                button(t("lsl.connect"), act(msg(Msg::Connect(id.clone(), busy)))).button_style(ButtonKind::Primary),
            );
        }
        row.push(
            button(t("settings.forget"), act(msg(Msg::Forget(id.clone())))).button_style(ButtonKind::DestructivePlain),
        );
        c.push(
            hstack(widgets::Space::M, row)
                .css("flex-wrap: wrap; row-gap: 6px")
                .fill_width()
                .as_row(),
        );
        // A wristband is recorded with a headset, rather than instead of it.
        let about = if name.to_lowercase().starts_with("emotibit") {
            "app.devices.autoAlongside"
        } else {
            "app.devices.autoDesc"
        };
        c.push(toggle_el(
            &t("app.devices.auto"),
            &t(about),
            auto,
            msg(Msg::Auto(id, !auto)),
        ));
    }
    inset_group(t("devices.pairedDevices"), c)
}

/// The devices about, not paired yet.
fn found_section(m: &Model, found: &[&Value]) -> El {
    let mut c = vec![];
    if m.devices.is_none() {
        c.push(widgets::loading_el());
    } else if found.is_empty() {
        c.push(muted_el(t("devices.noDiscovered")));
        c.push(muted_el(t("devices.noDiscoveredHint")));
    }
    for d in found {
        let id = d["id"].as_str().unwrap_or("").to_string();
        let rssi = d["last_rssi"].as_i64().unwrap_or(0);
        let detail = format!(
            "{}{} · {}",
            d["transport"].as_str().unwrap_or(""),
            if rssi != 0 {
                format!(" · {rssi} dBm")
            } else {
                String::new()
            },
            crate::format::ago(d["last_seen"].as_f64().unwrap_or(0.0))
        );
        let photo =
            crate::photos::for_device(d["name"].as_str().unwrap_or("")).and_then(|f| widgets::photo_tile(f, 36.0));
        c.push(
            hstack(
                widgets::Space::M,
                photo.into_iter().chain([
                    // The detail beside the name, or under it.
                    hstack(
                        widgets::Space::M,
                        [text(d["name"].as_str().unwrap_or(&id)).bold(), small_el(detail)],
                    )
                    .css("flex-wrap: wrap; row-gap: 2px")
                    .fill_width(),
                    button(t("settings.pair"), act(msg(Msg::Pair(id)))).button_style(ButtonKind::Primary),
                ]),
            )
            .fill_width()
            .as_row(),
        );
    }
    inset_group(t("devices.discoveredDevices"), c)
}

/// How devices are looked for.
fn scanner_section(sc: &Value) -> El {
    let mut c = vec![muted_el(t("settings.scanner.desc"))];
    for (key, label, desc) in [
        ("ble", "settings.scanner.ble", "settings.scanner.bleDesc"),
        (
            "usb_serial",
            "settings.scanner.usbSerial",
            "settings.scanner.usbSerialDesc",
        ),
        ("cortex", "settings.scanner.cortex", "settings.scanner.cortexDesc"),
    ] {
        let on = sc[key].as_bool().unwrap_or(false);
        c.push(toggle_el(&t(label), &t(desc), on, msg(Msg::Scanner(key, !on))));
    }
    inset_group(t("settings.scanner.title"), c)
}

/// The OpenBCI board and how it is reached.
fn openbci_section(m: &Model, ob: &Value) -> El {
    let board = ob["board"].as_str().unwrap_or("ganglion");
    let mut c = vec![
        muted_el(t("settings.deviceApi.openbciDesc")),
        setting_el(
            &t("settings.openbciBoard"),
            None,
            "",
            choices_el(
                BOARDS
                    .iter()
                    .map(|(v, l)| (l.to_string(), msg(Msg::Board(v))))
                    .collect(),
                BOARDS.iter().position(|(v, _)| *v == board),
            ),
        ),
    ];
    let usb = !board.ends_with("_wifi") && board != "galea" && board != "ganglion";
    let (name, placeholder) = if board == "galea" {
        (t("settings.openbciGaleaIp"), t("settings.openbciGaleaIpPlaceholder"))
    } else if board.ends_with("_wifi") {
        (
            t("settings.openbciWifiShieldIp"),
            t("settings.openbciWifiShieldIpPlaceholder"),
        )
    } else {
        (
            t("settings.openbciSerialPort"),
            t("settings.openbciSerialPortPlaceholder"),
        )
    };
    if board != "ganglion" {
        let address = Binding::new(
            |s: &Shell| s.settings.devices.openbci_address.clone(),
            |s: &mut Shell, v| s.settings.devices.openbci_address = v,
        );
        let mut control = vec![
            hstack(
                widgets::Space::S,
                [
                    text_field(placeholder, address).fill_width(),
                    button(t("settings.openbciSave"), act(msg(Msg::SaveAddress))),
                ],
            )
            .fill_width(),
        ];
        if usb {
            let ports = m.ports.clone().unwrap_or_default();
            if !ports.is_empty() {
                let now = ob["serial_port"].as_str().unwrap_or("");
                control.push(choices_el(
                    ports.iter().map(|p| (p.clone(), msg(Msg::Port(p.clone())))).collect(),
                    ports.iter().position(|p| p == now),
                ));
            }
            control.push(
                button(t("settings.openbciRefreshPorts"), act(msg(Msg::RefreshPorts))).button_style(ButtonKind::Plain),
            );
        }
        c.push(setting_el(
            &name,
            None,
            "",
            vstack(widgets::Space::S, control)
                .alignment(HorizontalAlignment::Leading)
                .fill_width(),
        ));
    }
    c.push(button(t("settings.openbciConnect"), act(msg(Msg::ConnectOpenbci))).button_style(ButtonKind::Primary));
    inset_group(t("settings.deviceApi.openbciTitle"), c)
}

/// The devices reached through their makers.
fn api_section(m: &Model, api: &Value) -> El {
    let model = api["brainmaster_model"].as_str().unwrap_or("atlantis4");
    let mut c = vec![setting_el(
        &t("settings.deviceApi.brainmasterModel"),
        None,
        &t("settings.deviceApi.brainmasterDesc"),
        choices_el(
            BRAINMASTER
                .iter()
                .map(|(v, l)| (l.to_string(), msg(Msg::BrainMaster(v))))
                .collect(),
            BRAINMASTER.iter().position(|(v, _)| *v == model),
        ),
    )];
    let mut group = "";
    for (service, key, label, secret) in CREDENTIALS {
        if service != group {
            group = service;
            c.push(text(t(service)).bold().padding_edges(Edge::Top, widgets::Space::S));
        }
        let set = api[key].as_bool().unwrap_or(false);
        let mut row = vec![text(t(label)).css("width: 200px; flex-shrink: 0")];
        if m.editing.as_deref() == Some(key) {
            let value = Binding::new(
                |s: &Shell| {
                    s.settings
                        .devices
                        .editing
                        .as_ref()
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default()
                },
                |s: &mut Shell, v| {
                    if let Some((_, e)) = s.settings.devices.editing.as_mut() {
                        *e = v;
                    }
                },
            );
            row.push(text_field(t(label), value).fill_width());
            row.push(button(t("common.save"), act(msg(Msg::SaveCredential))).button_style(ButtonKind::Primary));
            row.push(button(t("common.cancel"), act(msg(Msg::CancelCredential))).button_style(ButtonKind::Plain));
        } else {
            let (tone, state) = if set {
                (Tone::Good, t("app.devices.isSet"))
            } else {
                (Tone::Idle, t("app.devices.notSet"))
            };
            row.push(dot_el(tone));
            row.push(
                small_el(if secret && set {
                    tf("app.devices.hidden", &[("state", &state)])
                } else {
                    state
                })
                .fill_width()
                .css("flex-basis: 60px"),
            );
            row.push(button(
                t(if set { "app.devices.replace" } else { "app.devices.set" }),
                act(msg(Msg::EditCredential(key))),
            ));
            if set {
                row.push(
                    button(t("common.clear"), act(msg(Msg::ClearCredential(key))))
                        .button_style(ButtonKind::DestructivePlain),
                );
            }
        }
        c.push(hstack(widgets::Space::S, row).css("flex-wrap: wrap").fill_width());
    }
    inset_group(t("settings.deviceApi.title"), c)
}

/// What the devices said last.
fn log_section(m: &Model) -> El {
    let entries: Vec<Value> = m.log.as_ref().and_then(|l| l.as_array().cloned()).unwrap_or_default();
    let mut c = vec![];
    if entries.is_empty() {
        c.push(muted_el(t("settings.deviceLog.empty")));
    }
    for e in entries.iter().rev().take(30) {
        let at = chrono::DateTime::from_timestamp(e["ts"].as_i64().unwrap_or(0), 0)
            .map(|d| d.with_timezone(&chrono::Local).format("%H:%M:%S").to_string())
            .unwrap_or_default();
        c.push(
            hstack(
                widgets::Space::S,
                [
                    text(at)
                        .css("width: 64px; flex-shrink: 0")
                        .foreground(Token::SecondaryText),
                    text(e["tag"].as_str().unwrap_or(""))
                        .css("width: 70px; flex-shrink: 0")
                        .modify(widgets::accent_text),
                    text(e["msg"].as_str().unwrap_or("")).wraps().fill_width(),
                ],
            )
            .css("font-size: 12px")
            .vertical_alignment(VerticalAlignment::Top)
            .fill_width(),
        );
    }
    inset_group(t("settings.deviceLog.title"), c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_paired_device_says_where_it_stands() {
        crate::i18n::set_language("en");
        let mut s = skill_daemon_common::StatusResponse {
            state: "connected".into(),
            device_name: Some("MuseS".into()),
            battery: 80.0,
            channel_quality: vec!["good".into(), "poor".into()],
            companions: vec![skill_daemon_common::CompanionStatus {
                released: false,
                name: "EmotiBit".into(),
                connected: true,
                battery: Some(50.0),
                readings: [("heart_rate".to_string(), 71.0)].into(),
            }],
            ..Default::default()
        };
        let d = |name: &str, seen: i64| json!({ "id": format!("ble:{name}"), "name": name, "last_seen": seen });
        let now = chrono::Utc::now().timestamp();
        let at = |s: &skill_daemon_common::StatusResponse, d: &Value| standing(Some(&status_now(s)), d);
        let muse = at(&s, &d("MuseS", now));
        assert!(muse.tone == Tone::Good && muse.running && !muse.alongside);
        assert_eq!(muse.detail.len(), 2, "battery and signal: {:?}", muse.detail);
        let band = at(&s, &d("EmotiBit", now));
        assert!(band.tone == Tone::Good && band.alongside && band.detail.iter().any(|x| x.contains("71 bpm")));
        let other = at(&s, &d("Other", now - 600));
        assert!(other.tone == Tone::Idle && !other.running && !other.alongside);
        s.state = "connecting".into();
        assert_eq!(at(&s, &d("MuseS", now)).tone, Tone::Warn);
        s.state = "disconnected".into();
        s.device_error = Some("out of range".into());
        let failed = at(&s, &d("MuseS", now));
        assert!(failed.tone == Tone::Bad && !failed.running && failed.detail == ["out of range"]);
    }

    fn with_api() -> State {
        let mut s = State::default();
        s.receive(&[Fetched::Json {
            tag: T_API,
            value: json!({ "brainmaster_model": "atlantis4", "emotiv_client_secret": "s3cret", "idun_api_token": "" }),
        }]);
        s
    }

    #[test]
    fn credentials_are_never_shown_back() {
        let s = with_api();
        let m = model(&s, &crate::daemon::Snapshot::default());
        let api = m.api.unwrap();
        assert_eq!(api["emotiv_client_secret"], true, "only whether it is set");
        assert_eq!(api["idun_api_token"], false);
        assert!(!api.to_string().contains("s3cret"));
    }

    #[test]
    fn a_new_credential_replaces_the_old_and_the_rest_is_kept() {
        let mut s = with_api();
        s.update(Msg::EditCredential("emotiv_client_secret"));
        s.editing.as_mut().unwrap().1 = " new ".into();
        let sent = s.update(Msg::SaveCredential);
        let [Request::Call { path, body, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(path, API_PATH);
        assert_eq!(body["emotiv_client_secret"], "new");
        assert_eq!(body["brainmaster_model"], "atlantis4");
        assert!(s.editing.is_none());
    }

    #[test]
    fn the_supported_devices_guide_lists_and_searches_the_catalog() {
        crate::i18n::set_language("en");
        let catalog = serde_json::to_value(skill_data::device::supported_companies()).unwrap();
        let all = supported_rows(&catalog, "");
        assert_eq!(all.len(), catalog.as_array().unwrap().len());
        // Every name and step resolves: none is left as its key.
        for r in &all {
            assert!(!r.name.starts_with("settings."), "{}", r.name);
            assert!(
                r.models.iter().all(|(n, ..)| !n.starts_with("settings.")),
                "{:?}",
                r.models
            );
            assert!(
                !r.steps.is_empty() && r.steps.iter().all(|s| !s.starts_with("settings.")),
                "{:?}",
                r.steps
            );
        }
        // Sorted by the name shown, not the id ("InteraXon" is the `muse` row).
        let names: Vec<String> = all.iter().map(|r| sort_key(&r.name)).collect();
        assert!(names.windows(2).all(|w| w[0] <= w[1]), "sorted: {names:?}");
        let at = |id: &str| all.iter().position(|r| r.id == id).unwrap();
        assert_eq!(at("oura"), at("openbci") + 1, "Ōura sorts as Oura");
        // A model's name finds its company, with just that model.
        let pro = supported_rows(&catalog, "brainbit pro");
        assert_eq!(pro.len(), 1);
        assert_eq!(
            pro[0].models,
            vec![("BrainBit Pro".to_string(), false, Some("brainbit-pro.png"))]
        );
        // Every model shown has its photo.
        assert!(all.iter().flat_map(|r| &r.models).all(|(.., p)| p.is_some()));
        // A company's name keeps all its models.
        assert!(supported_rows(&catalog, "muse")[0].models.len() >= 4);
        assert!(supported_rows(&catalog, "no such device").is_empty());
        let mut s = State::default();
        s.update(Msg::ToggleCompany("muse".into()));
        assert_eq!(s.supported_open.as_deref(), Some("muse"));
        s.update(Msg::ToggleCompany("muse".into()));
        assert!(s.supported_open.is_none());
    }

    #[test]
    fn the_openbci_address_goes_where_the_board_reads_it() {
        let mut s = State::default();
        s.receive(&[Fetched::Json {
            tag: T_OPENBCI,
            value: json!({ "board": "cyton_wifi", "serial_port": "/dev/x", "wifi_shield_ip": "10.0.0.5" }),
        }]);
        assert_eq!(s.openbci_address, "10.0.0.5");
        s.openbci_address = "10.0.0.9".into();
        let sent = s.update(Msg::SaveAddress);
        let [Request::Call { body, .. }] = &sent[..] else {
            panic!()
        };
        assert_eq!(
            (body["wifi_shield_ip"].as_str(), body["serial_port"].as_str()),
            (Some("10.0.0.9"), Some("/dev/x"))
        );
        assert!(
            matches!(&s.update(Msg::ConnectOpenbci)[..], [Request::Call { body, .. }] if body["target"] == "openbci")
        );
    }
}
