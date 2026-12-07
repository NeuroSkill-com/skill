// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Settings: location services, how recordings are stored, the
//! device inference runs on, the GPU and its memory, activity tracking,
//! logging, the data folder, the API server's address, the Hugging Face
//! endpoint, the API token, opening setup again, and the montage library
//! (its own screen, `pages/montage.rs`). A port of SettingsTab.svelte; all of
//! it kept in the daemon. The old app's main-window auto-fit is not here: it
//! sized a webview window.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use threers::ui::binding::Binding;
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{HorizontalAlignment, adaptive_grid, button, hstack, inset_group, text, text_field, vstack};

use super::Msg as SettingsMsg;
use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::t;
use crate::pages::{Action, Route};
use crate::shell::{AppRequest, Shell};
use crate::widgets::{
    self, El, act, choices_el, muted_el, note_el, progress_el, row_el, setting_el, toggle_el, warn_el,
};

/// The settings read and written as `{ value }`; each one's path is its tag.
pub const VALUES: [&str; 12] = [
    STORAGE,
    LOSSLESS,
    LOCATION,
    LOCATION_IP,
    INFERENCE,
    IROH,
    HF,
    TOKEN,
    WINDOWS,
    INPUT,
    FILES,
    CLIPBOARD,
];
const STORAGE: &str = "/v1/settings/storage-format";
const LOSSLESS: &str = "/v1/settings/lossless-recording";
const LOCATION: &str = "/v1/settings/location-enabled";
const LOCATION_IP: &str = "/v1/settings/location-ip-lookup";
const INFERENCE: &str = "/v1/settings/inference-device";
const IROH: &str = "/v1/settings/iroh-logs";
const HF: &str = "/v1/settings/hf-endpoint";
const TOKEN: &str = "/v1/settings/api-token";
const WINDOWS: &str = "/v1/activity/tracking/active-window";
const INPUT: &str = "/v1/activity/tracking/input";
const FILES: &str = "/v1/activity/tracking/files";
const CLIPBOARD: &str = "/v1/activity/tracking/clipboard";
const CALENDAR: &str = "/v1/activity/tracking/calendar";
const COMPANIONS: &str = "/v1/settings/companion-devices";
const TIME_CHECK: &str = "/v1/settings/time-check";
const LOG: &str = "/v1/settings/log-config";
const WS: &str = "/v1/settings/ws-config";
const LOCATION_TAG: &str = "general.location";

const FORMATS: [(&str, &str, &str); 4] = [
    ("auto", "settings.storageFormatAuto", "settings.storageFormatAutoDesc"),
    ("csv", "CSV", "settings.storageFormatCsvDesc"),
    ("parquet", "Parquet", "settings.storageFormatParquetDesc"),
    ("both", "settings.storageFormatBoth", "settings.storageFormatBothDesc"),
];
const DEVICES: [(&str, &str, &str); 2] = [
    ("gpu", "settings.inferenceDeviceGpu", "settings.inferenceDeviceGpuDesc"),
    ("cpu", "settings.inferenceDeviceCpu", "settings.inferenceDeviceCpuDesc"),
];
/// Each logging switch: its key in the log config, and its label's key.
const LOGS: [(&str, &str); 12] = [
    ("embedder", "settings.logEmbedder"),
    ("bluetooth", "settings.logBluetooth"),
    ("websocket", "settings.logWebsocket"),
    ("csv", "settings.logCsv"),
    ("filter", "settings.logFilter"),
    ("bands", "settings.logBands"),
    ("tts", "settings.logTts"),
    ("llm", "settings.logLlm"),
    ("chat_store", "settings.logChatStore"),
    ("history", "settings.logHistory"),
    ("hooks", "settings.logHooks"),
    ("tools", "settings.logTools"),
];
const HOSTS: [(&str, &str); 2] = [
    ("127.0.0.1", "settings.wsHostLoopback"),
    ("0.0.0.0", "settings.wsHostLan"),
];

#[derive(Debug, Default)]
pub struct State {
    /// What the daemon said, by path.
    pub values: BTreeMap<&'static str, Value>,
    /// The last time location services were turned on: what they found.
    pub location: Option<Value>,
    pub locating: bool,
    /// Typed, not yet saved.
    pub hf: String,
    pub token: String,
    pub port: String,
    pub ws_host: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    /// A `{ value }` setting.
    Set(&'static str, Value),
    Location(bool),
    Calendar(bool),
    Emotibit(bool),
    TimeCheck(bool),
    Log(&'static str, bool),
    WsHost(&'static str),
    SaveWs,
    SaveHf,
    SaveToken,
    OpenDataDir,
}

pub fn on_enter() -> Vec<Request> {
    VALUES
        .iter()
        .chain(&[CALENDAR, COMPANIONS, TIME_CHECK, LOG, WS])
        .map(|&p| Request::get(p, p))
        .collect()
}

fn is_emotibit(target: &Value) -> bool {
    target
        .as_str()
        .is_some_and(|t| t.trim().to_lowercase().starts_with("emotibit"))
}

impl State {
    fn value(&self, path: &str) -> &Value {
        self.values.get(path).unwrap_or(&Value::Null)
    }

    /// Saves `body` at `path`, shown at once as `shown`.
    fn save(&mut self, path: &'static str, shown: Value, body: Value) -> Vec<Request> {
        self.values.insert(path, shown);
        vec![Request::post(path, body)]
    }

    pub fn update(&mut self, msg: Msg, app: &mut Vec<AppRequest>) -> Vec<Request> {
        self.error = None;
        match msg {
            Msg::Set(path, v) => self.save(path, v.clone(), json!({ "value": v })),
            Msg::Location(on) => {
                self.locating = on;
                self.location = None;
                self.values.insert(LOCATION, json!(on));
                // The answer says whether a location was found.
                vec![Request::post(LOCATION, json!({ "value": on })).tagged(LOCATION_TAG)]
            }
            Msg::Calendar(on) => {
                let mut sent = self.save(CALENDAR, json!(on), json!({ "value": on }));
                if on {
                    // As the web tab: the calendar is read only once allowed.
                    sent.push(Request::post("/v1/permissions/request", json!({ "kind": "calendar" })));
                }
                sent
            }
            Msg::Emotibit(on) => {
                // Other companions (set in the file or through the API) stay.
                let mut list: Vec<Value> = self.value(COMPANIONS).as_array().cloned().unwrap_or_default();
                list.retain(|t| !is_emotibit(t));
                if on {
                    list.push(json!("emotibit"));
                }
                self.save(COMPANIONS, json!(list), json!(list))
            }
            Msg::TimeCheck(on) => {
                let mut cfg = self.value(TIME_CHECK).clone();
                if !cfg.is_object() {
                    return vec![];
                }
                cfg["enabled"] = json!(on);
                self.save(TIME_CHECK, cfg.clone(), cfg)
            }
            Msg::Log(key, on) => {
                let mut cfg = self.value(LOG).clone();
                if !cfg.is_object() {
                    return vec![];
                }
                cfg[key] = json!(on);
                self.save(LOG, cfg.clone(), cfg)
            }
            Msg::WsHost(host) => {
                self.ws_host = host.to_string();
                vec![]
            }
            Msg::SaveWs => match self.port.trim().parse::<u16>() {
                Ok(port) if port >= 1024 => {
                    let body = json!({ "host": self.ws_host, "port": port });
                    vec![Request::post(WS, body).then([Fetch::get(WS, WS)])]
                }
                _ => {
                    self.error = Some(t("settings.wsPortInvalid"));
                    vec![]
                }
            },
            Msg::SaveHf => {
                let v = self.hf.trim().to_string();
                self.save(HF, json!(v), json!({ "value": v }))
            }
            Msg::SaveToken => {
                let v = self.token.clone();
                self.save(TOKEN, json!(v), json!({ "value": v }))
            }
            Msg::OpenDataDir => {
                app.push(AppRequest::Open(skill_daemon::skill_data_dir().display().to_string()));
                vec![]
            }
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched]) {
        for f in fetched {
            match f {
                Fetched::Json { tag, value } => {
                    let Some(path) = VALUES
                        .iter()
                        .chain(&[CALENDAR, COMPANIONS, TIME_CHECK, LOG, WS])
                        .find(|p| **p == *tag)
                    else {
                        continue;
                    };
                    // `{ value }` settings keep just the value.
                    let v = if VALUES.contains(path) || *path == CALENDAR {
                        value["value"].clone()
                    } else {
                        value.clone()
                    };
                    match *path {
                        HF => self.hf = v.as_str().unwrap_or("").to_string(),
                        TOKEN => self.token = v.as_str().unwrap_or("").to_string(),
                        WS => {
                            self.ws_host = v["host"].as_str().unwrap_or("127.0.0.1").to_string();
                            self.port = v["port"].as_u64().map(|p| p.to_string()).unwrap_or_default();
                        }
                        _ => {}
                    }
                    self.values.insert(path, v);
                }
                Fetched::Called {
                    tag: LOCATION_TAG,
                    response,
                } => {
                    self.locating = false;
                    self.values.insert(LOCATION, json!(response["enabled"] == true));
                    self.location = Some(response.clone());
                }
                _ => {}
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub values: BTreeMap<&'static str, Value>,
    pub location: Option<Value>,
    pub locating: bool,
    pub ws_host: String,
    pub hf_dirty: bool,
    pub token_dirty: bool,
    pub ws_dirty: bool,
    pub error: Option<String>,
    pub gpu: Option<Value>,
    pub window: Option<Value>,
    pub last_input: Option<Value>,
    pub data_dir: String,
}

pub fn model(s: &State, snap: &crate::daemon::Snapshot) -> Model {
    let saved = |p: &str| s.value(p).as_str().unwrap_or("").to_string();
    let ws = s.value(WS);
    Model {
        values: s.values.clone(),
        location: s.location.clone(),
        locating: s.locating,
        ws_host: s.ws_host.clone(),
        hf_dirty: s.hf.trim() != saved(HF),
        token_dirty: s.token != saved(TOKEN),
        ws_dirty: ws.is_object()
            && (ws["host"].as_str() != Some(s.ws_host.as_str())
                || ws["port"].as_u64().map(|p| p.to_string()) != Some(s.port.trim().to_string())),
        error: s.error.clone(),
        gpu: snap.read(crate::daemon::polled::GPU_STATS).cloned(),
        window: snap.read(crate::daemon::polled::ACTIVE_WINDOW).cloned(),
        last_input: snap.read(crate::daemon::polled::LAST_INPUT).cloned(),
        data_dir: skill_daemon::skill_data_dir().display().to_string(),
    }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::General(m))
}

impl Model {
    fn on(&self, path: &str) -> bool {
        self.values.get(path).and_then(Value::as_bool).unwrap_or(false)
    }
    fn str(&self, path: &str) -> &str {
        self.values.get(path).and_then(Value::as_str).unwrap_or("")
    }
}

/// A toggle for a `{ value }` setting.
fn switch(m: &Model, path: &'static str, key: &str) -> El {
    let on = m.on(path);
    let known = m.values.contains_key(path);
    // Not read yet: neither on nor off, and not to be pressed.
    toggle_el(&t(key), &t(&format!("{key}Desc")), on, msg(Msg::Set(path, json!(!on)))).disabled(!known)
}

/// Cards to pick one of `options` (value, label key, description key) for
/// the `{ value }` setting at `path`.
fn pick(m: &Model, path: &'static str, options: &[(&str, &str, &str)]) -> El {
    adaptive_grid(
        150.0,
        widgets::Space::S,
        options.iter().map(|(value, label, desc)| {
            let chosen = m.str(path) == *value;
            let name = text(t(label)).bold();
            vstack(
                widgets::Space::XS,
                [
                    if chosen {
                        name.modify(widgets::accent_text)
                    } else {
                        name
                    },
                    note_el(t(desc), Token::SecondaryText),
                ],
            )
            .alignment(HorizontalAlignment::Leading)
            .modify(|e| widgets::choice(e, t(label), chosen, Some(msg(Msg::Set(path, json!(value))))))
        }),
    )
}

/// A one-line text field bound to `value`, with Save while `dirty`; Enter
/// saves too.
fn field(placeholder: &str, value: Binding<Shell, String>, dirty: bool, save: Msg) -> El {
    let mut row = vec![
        text_field(placeholder, value)
            .on_submit(act(msg(save.clone())))
            .fill_width(),
    ];
    if dirty {
        row.push(button(t("common.save"), act(msg(save))).button_style(ButtonKind::Primary));
    }
    widgets::roomy(hstack(widgets::Space::S, row))
}

pub fn view(m: &Model) -> Vec<El> {
    let mut els = vec![];
    if let Some(e) = &m.error {
        els.push(note_el(e.as_str(), Token::Destructive));
    }
    els.extend([location(m), storage(m), inference(m)]);
    els.extend(m.gpu.as_ref().filter(|g| g.is_object()).map(gpu));
    els.extend([
        tracking(m),
        logging(m),
        data_folder(m),
        api_server(m),
        hf_endpoint(m),
        api_token(m),
        setup(),
    ]);
    els
}

/// Where the computer is.
fn location(m: &Model) -> El {
    let on = m.on(LOCATION);
    let mut c = vec![
        muted_el(t("settings.geoProviderDesc")),
        toggle_el(&t("settings.geoProviderLocal"), "", on, msg(Msg::Location(!on)))
            .disabled(!m.values.contains_key(LOCATION)),
        // (sends the IP address to ipwho.is, so a choice of its own)
        switch(m, LOCATION_IP, "settings.geoProviderIpLookup"),
    ];
    if m.locating {
        c.push(muted_el(t("settings.geoProviderTesting")));
    } else if let Some(r) = &m.location {
        if let Some(e) = r["error"].as_str() {
            c.push(note_el(e, Token::Destructive));
        } else if let Some(fix) = r.get("fix").filter(|f| f.is_object()) {
            let how = if fix["source"] == "CoreLocation" {
                t("settings.geoProviderLocalOk")
            } else {
                t("settings.geoProviderRemoteOk")
            };
            let place: Vec<&str> = [&fix["city"], &fix["country"]]
                .iter()
                .filter_map(|v| v.as_str())
                .collect();
            let shown = if place.is_empty() {
                how
            } else {
                format!("{how} — {}", place.join(", "))
            };
            c.push(note_el(shown, Token::Success));
        }
    } else if !on && m.values.contains_key(LOCATION) {
        c.push(muted_el(t("settings.geoProviderOff")));
    }
    inset_group(t("settings.geoProvider"), c)
}

/// How recordings are kept.
fn storage(m: &Model) -> El {
    let emotibit = m
        .values
        .get(COMPANIONS)
        .and_then(Value::as_array)
        .is_some_and(|l| l.iter().any(is_emotibit));
    let time_check = m.values.get(TIME_CHECK).is_some_and(|v| v["enabled"] == true);
    inset_group(
        t("settings.storageFormat"),
        [
            muted_el(t("settings.storageFormatDesc")),
            pick(m, STORAGE, &FORMATS),
            switch(m, LOSSLESS, "settings.losslessRecording"),
            toggle_el(
                &t("settings.companionEmotibit"),
                &t("settings.companionEmotibitDesc"),
                emotibit,
                msg(Msg::Emotibit(!emotibit)),
            )
            .disabled(!m.values.contains_key(COMPANIONS)),
            toggle_el(
                &t("settings.timeCheck"),
                &t("settings.timeCheckDesc"),
                time_check,
                msg(Msg::TimeCheck(!time_check)),
            )
            .disabled(!m.values.contains_key(TIME_CHECK)),
            setting_el(
                &t("settings.montage"),
                None,
                &t("settings.montageDesc"),
                button(
                    t("settings.montageOpen"),
                    act(Action::Montage(crate::pages::montage::Msg::Open(None))),
                ),
            ),
        ],
    )
}

/// What models run on.
fn inference(m: &Model) -> El {
    inset_group(
        t("settings.inferenceDevice"),
        [
            muted_el(t("settings.inferenceDeviceDesc")),
            pick(m, INFERENCE, &DEVICES),
            warn_el(t("settings.inferenceDeviceRestartHint")),
        ],
    )
}

/// The GPU and its memory.
fn gpu(g: &Value) -> El {
    let mut c = vec![];
    if let Some(name) = g["gpuName"].as_str() {
        c.push(row_el(&t("settings.gpuName"), name));
    }
    if let Some(total) = g["totalMemoryBytes"].as_u64() {
        let gb = |b: u64| crate::format::gb(b as f32 / 1_073_741_824.0);
        let mut shown = gb(total);
        if let Some(free) = g["freeMemoryBytes"].as_u64() {
            shown = format!("{} / {shown}", gb(total.saturating_sub(free)));
        }
        if g["isUnifiedMemory"] == true {
            shown = format!("{shown} · {}", t("settings.gpuVramUnified"));
        }
        c.push(row_el(&t("settings.gpuVram"), &shown));
    }
    let usage = g["overall"].as_f64().unwrap_or(0.0);
    if usage > 0.0 {
        c.push(row_el(&t("settings.gpuUsage"), &format!("{:.0}%", usage * 100.0)));
        c.push(progress_el(usage as f32));
    }
    inset_group(t("settings.gpuSection"), c)
}

/// What of the user's doings is recorded.
fn tracking(m: &Model) -> El {
    let mut c = vec![
        muted_el(t("settings.activityTrackingIntro")),
        switch(m, WINDOWS, "settings.activeWindowToggle"),
    ];
    if m.on(WINDOWS) {
        match m.window.as_ref().filter(|w| w.is_object()) {
            Some(w) => {
                let s = |k: &str| w[k].as_str().unwrap_or("").to_string();
                c.push(row_el(&t("settings.activeWindowApp"), &s("app_name")));
                c.push(row_el(&t("settings.activeWindowTitle"), &s("window_title")));
                if let Some(b) = w["browser_title"].as_str() {
                    c.push(row_el(&t("settings.browserTitle"), b));
                }
                c.push(row_el(&t("settings.activeWindowPath"), &s("app_path")));
                if let Some(at) = w["activated_at"].as_f64() {
                    c.push(row_el(&t("settings.activeWindowSince"), &crate::format::ago(at)));
                }
            }
            None => c.push(muted_el(t("settings.activeWindowNone"))),
        }
    }
    c.push(switch(m, INPUT, "settings.inputActivityToggle"));
    if m.on(INPUT) {
        let last = m.last_input.clone().unwrap_or_default();
        for (key, field) in [
            ("settings.inputActivityKeyboard", "keyboard"),
            ("settings.inputActivityMouse", "mouse"),
        ] {
            let ts = last[field].as_f64().unwrap_or(0.0);
            let shown = if ts > 0.0 {
                crate::format::ago(ts)
            } else {
                t("settings.inputActivityNever")
            };
            c.push(row_el(&t(key), &shown));
        }
        c.push(muted_el(t("settings.inputActivityPermNote")));
    }
    c.push(switch(m, FILES, "settings.fileActivityToggle"));
    c.push(switch(m, CLIPBOARD, "settings.clipboardToggle"));
    let calendar = m.on(CALENDAR);
    c.push(toggle_el(
        &t("settings.calendarToggle"),
        &t("settings.calendarToggleDesc"),
        calendar,
        msg(Msg::Calendar(!calendar)),
    ));
    inset_group(t("settings.activityTracking"), c)
}

/// What is logged.
fn logging(m: &Model) -> El {
    let mut c = vec![];
    if let Some(log) = m.values.get(LOG).filter(|l| l.is_object()) {
        for (key, label) in LOGS {
            let on = log[key] == true;
            c.push(toggle_el(
                &t(label),
                &t(&format!("{label}Desc")),
                on,
                msg(Msg::Log(key, !on)),
            ));
        }
    }
    c.push(switch(m, IROH, "settings.logIroh"));
    inset_group(t("settings.logging"), c)
}

/// Where it all is.
fn data_folder(m: &Model) -> El {
    inset_group(
        t("settings.dataDir"),
        [
            muted_el(t("settings.dataDirDesc")),
            hstack(
                widgets::Space::S,
                [
                    text(m.data_dir.as_str())
                        .css("font-family: monospace; font-size: 12px")
                        .wraps()
                        .fill_width(),
                    button(t("settings.dataDirOpen"), act(msg(Msg::OpenDataDir))),
                ],
            )
            .fill_width(),
        ],
    )
}

/// Where the API listens.
fn api_server(m: &Model) -> El {
    let mut host = vec![choices_el(
        HOSTS.iter().map(|(h, l)| (t(l), msg(Msg::WsHost(h)))).collect(),
        HOSTS.iter().position(|(h, _)| *h == m.ws_host),
    )];
    if m.ws_host == "0.0.0.0" {
        host.push(warn_el(t("settings.wsHostDesc")));
    }
    let port = Binding::new(
        |s: &Shell| s.settings.general.port.clone(),
        |s: &mut Shell, v| s.settings.general.port = v,
    );
    let mut c = vec![
        setting_el(
            &t("settings.wsHost"),
            None,
            "",
            vstack(widgets::Space::S, host)
                .alignment(HorizontalAlignment::Leading)
                .fill_width(),
        ),
        setting_el(
            &t("settings.wsPort"),
            None,
            &t("settings.wsPortDesc"),
            field("8375", port, m.ws_dirty, Msg::SaveWs),
        ),
    ];
    if m.ws_dirty {
        c.push(muted_el(t("settings.wsRestart")));
    }
    inset_group(t("settings.wsConfig"), c)
}

/// Where models are downloaded from.
fn hf_endpoint(m: &Model) -> El {
    let hf = Binding::new(
        |s: &Shell| s.settings.general.hf.clone(),
        |s: &mut Shell, v| s.settings.general.hf = v,
    );
    inset_group(
        t("settings.hfEndpoint"),
        [
            muted_el(t("settings.hfEndpointDesc")),
            field("https://huggingface.co", hf, m.hf_dirty, Msg::SaveHf),
            muted_el(format!("{}: {}", t("settings.hfEndpointCurrent"), m.str(HF))),
        ],
    )
}

/// What the API asks of callers.
fn api_token(m: &Model) -> El {
    let token = Binding::new(
        |s: &Shell| s.settings.general.token.clone(),
        |s: &mut Shell, v| s.settings.general.token = v,
    );
    let state = if m.str(TOKEN).is_empty() {
        note_el(t("settings.apiTokenNone"), Token::SecondaryText)
    } else {
        note_el(t("settings.apiTokenActive"), Token::Success)
    };
    inset_group(
        t("settings.apiToken"),
        [
            muted_el(t("settings.apiTokenDesc")),
            field(&t("settings.apiTokenPlaceholder"), token, m.token_dirty, Msg::SaveToken),
            state,
        ],
    )
}

/// Setup, again.
fn setup() -> El {
    inset_group(
        t("settings.reopenOnboarding"),
        [
            muted_el(t("settings.reopenOnboardingDesc")),
            button(
                t("settings.reopenOnboardingBtn"),
                act(Action::Navigate(Route::Onboarding)),
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(s: &mut State, path: &'static str, value: Value) {
        s.receive(&[Fetched::Json { tag: path, value }]);
    }

    #[test]
    fn value_settings_are_read_and_saved_as_value() {
        let mut s = State::default();
        let mut app = vec![];
        assert_eq!(on_enter().len(), 17);
        read(&mut s, STORAGE, json!({ "value": "parquet" }));
        assert_eq!(s.values[STORAGE], "parquet");
        let sent = s.update(Msg::Set(STORAGE, json!("csv")), &mut app);
        assert!(matches!(&sent[..], [Request::Call { path, body, .. }] if path == STORAGE && body["value"] == "csv"));
        assert_eq!(s.values[STORAGE], "csv", "shown at once");
    }

    #[test]
    fn emotibit_leaves_other_companions_alone() {
        let mut s = State::default();
        let mut app = vec![];
        read(&mut s, COMPANIONS, json!(["muse:1234", "EmotiBit-A"]));
        let sent = s.update(Msg::Emotibit(false), &mut app);
        assert!(matches!(&sent[..], [Request::Call { body, .. }] if *body == json!(["muse:1234"])));
        let sent = s.update(Msg::Emotibit(true), &mut app);
        assert!(matches!(&sent[..], [Request::Call { body, .. }] if *body == json!(["muse:1234", "emotibit"])));
    }

    #[test]
    fn a_log_switch_sends_the_whole_config() {
        let mut s = State::default();
        let mut app = vec![];
        assert!(s.update(Msg::Log("tts", true), &mut app).is_empty(), "not read yet");
        read(&mut s, LOG, json!({ "tts": false, "llm": true }));
        let sent = s.update(Msg::Log("tts", true), &mut app);
        assert!(matches!(&sent[..], [Request::Call { body, .. }] if *body == json!({ "tts": true, "llm": true })));
    }

    #[test]
    fn a_bad_port_is_not_saved() {
        let mut s = State::default();
        let mut app = vec![];
        read(&mut s, WS, json!({ "host": "127.0.0.1", "port": 8375 }));
        assert_eq!(s.port, "8375");
        s.port = "80".into();
        assert!(s.update(Msg::SaveWs, &mut app).is_empty());
        assert!(s.error.is_some());
        s.port = "9000".into();
        let sent = s.update(Msg::SaveWs, &mut app);
        assert!(matches!(&sent[..], [Request::Call { body, .. }] if body["port"] == 9000));
    }

    #[test]
    fn turning_location_on_shows_what_it_found() {
        let mut s = State::default();
        let mut app = vec![];
        s.update(Msg::Location(true), &mut app);
        assert!(s.locating);
        s.receive(&[Fetched::Called {
            tag: LOCATION_TAG,
            response: json!({ "enabled": false, "error": "Location permission denied." }),
        }]);
        assert!(!s.locating && s.values[LOCATION] == false && s.location.is_some());
    }
}
