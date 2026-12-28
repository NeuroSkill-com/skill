// SPDX-License-Identifier: GPL-3.0-only
//! Montages: what each recorded channel is called. Opened from Settings →
//! Settings for the library (saved montages, and which is whose default), or
//! from a recording in History for that recording's own (see it, give it one
//! from the library or written out, take it away — nothing recorded is
//! rewritten). A montage is written as text (`Fp1 Fp2 …  CH32=HEOG:eog
//! CH7=T7!`); Preview lays it over the channels before anything is kept. A
//! port of MontageDialog.svelte over `/v1/settings/montages*` and
//! `/v1/history/sessions/montage`.

use crate::prelude::*;
use threers::ui::input::Input;
use threers::ui::view::text_editor;

use crate::widgets::warn_el;

const LIBRARY: &str = "/v1/settings/montages";
const SESSION: &str = "/v1/history/sessions/montage";
const LIBRARY_TAG: &str = "montage.library";
const SESSION_TAG: &str = "montage.session";
const PREVIEW_TAG: &str = "montage.preview";

#[derive(Debug, Default)]
pub struct State {
    /// The recording the screen is about; `None`: the library.
    pub csv: Option<String>,
    pub library: Vec<Value>,
    pub defaults: Vec<Value>,
    /// The recording's channels as they are read now, and why.
    pub current: Option<Value>,
    pub origin: Option<String>,
    pub preview: Option<Value>,
    pub error: Option<String>,
    /// Typed: the montage, its name, the device it is the default for.
    pub text: String,
    pub name: String,
    pub device_name: String,
    pub channel_count: i64,
    pub as_default: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    /// Open the screen: for a recording, or the library.
    Open(Option<String>),
    Close,
    Preview,
    Save,
    /// A saved montage into the editor.
    Edit(Value),
    Delete(String),
    /// Give the recording this montage (by name), or take its away.
    Apply(Option<String>),
    ToggleDefault,
    Count(i64),
}

impl State {
    /// Opens the screen afresh; what it reads.
    pub fn open(&mut self, csv: Option<String>) -> Vec<Request> {
        *self = State {
            csv: csv.clone(),
            ..State::default()
        };
        let mut reads = vec![Request::get(LIBRARY, LIBRARY_TAG)];
        if let Some(csv) = csv {
            reads.push(Request::get(format!("{SESSION}?csvPath={}", encode(&csv)), SESSION_TAG));
        }
        reads
    }

    /// The channels to lay a montage over: the recording's, or `CH1…CHn`.
    fn over(&self) -> Value {
        match &self.csv {
            Some(csv) => json!({ "csvPath": csv }),
            None if self.channel_count > 0 => {
                json!({ "channelNames": (1..=self.channel_count).map(|k| format!("CH{k}")).collect::<Vec<_>>() })
            }
            None => json!({}),
        }
    }

    /// `(requests, leave)`: `leave` closes the screen.
    pub fn update(&mut self, msg: Msg) -> (Vec<Request>, bool) {
        self.error = None;
        let sent = match msg {
            Msg::Open(csv) => self.open(csv),
            Msg::Close => return (vec![], true),
            Msg::Preview => {
                let spec = self.text.trim();
                if spec.is_empty() {
                    self.preview = None;
                    return (vec![], false);
                }
                let mut body = self.over();
                body["montage"] = json!(spec);
                vec![Request::post(format!("{LIBRARY}/preview"), body).tagged(PREVIEW_TAG)]
            }
            Msg::Save => {
                let (name, spec) = (self.name.trim(), self.text.trim());
                if name.is_empty() || spec.is_empty() {
                    return (vec![], false);
                }
                let mut body = json!({ "name": name, "montage": spec });
                if self.as_default {
                    let mut d = json!({});
                    if !self.device_name.trim().is_empty() {
                        d["deviceName"] = json!(self.device_name.trim());
                    }
                    if self.channel_count > 0 {
                        d["channelCount"] = json!(self.channel_count);
                    }
                    body["defaultFor"] = d;
                }
                vec![Request::post(format!("{LIBRARY}/save"), body).tagged(LIBRARY_TAG)]
            }
            Msg::Edit(m) => {
                self.name = m["name"].as_str().unwrap_or("").to_string();
                self.text = serde_json::to_string_pretty(&m).unwrap_or_default();
                vec![]
            }
            Msg::Delete(name) => {
                vec![Request::post(format!("{LIBRARY}/delete"), json!({ "name": name })).tagged(LIBRARY_TAG)]
            }
            Msg::Apply(spec) => {
                let Some(csv) = &self.csv else {
                    return (vec![], false);
                };
                vec![Request::post(SESSION, json!({ "csvPath": csv, "montage": spec })).tagged(SESSION_TAG)]
            }
            Msg::ToggleDefault => {
                self.as_default = !self.as_default;
                vec![]
            }
            Msg::Count(n) => {
                self.channel_count = n.max(0);
                vec![]
            }
        };
        (sent, false)
    }

    pub fn receive(&mut self, fetched: &[Fetched]) {
        for f in fetched {
            let (tag, v) = match f {
                Fetched::Json { tag, value } => (*tag, value),
                Fetched::Called { tag, response } => (*tag, response),
                _ => continue,
            };
            if ![LIBRARY_TAG, SESSION_TAG, PREVIEW_TAG].contains(&tag) {
                continue;
            }
            if v["ok"] == false {
                self.error = v["error"].as_str().map(str::to_string);
                if tag == PREVIEW_TAG {
                    self.preview = None;
                }
                continue;
            }
            match tag {
                LIBRARY_TAG => {
                    self.library = v["library"].as_array().cloned().unwrap_or_default();
                    self.defaults = v["defaults"].as_array().cloned().unwrap_or_default();
                    // A save from the library clears the editor.
                    if matches!(f, Fetched::Called { .. }) && self.csv.is_none() {
                        self.text.clear();
                        self.name.clear();
                        self.preview = None;
                    }
                }
                SESSION_TAG => {
                    self.current = v.get("resolved").cloned();
                    self.origin = v["origin"].as_str().map(str::to_string);
                    self.preview = None;
                }
                _ => self.preview = v.get("resolved").cloned(),
            }
        }
    }
}

/// `csvPath` for a query string.
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub csv: Option<String>,
    pub library: Vec<Value>,
    pub defaults: Vec<Value>,
    pub current: Option<Value>,
    pub origin: Option<String>,
    pub preview: Option<Value>,
    pub error: Option<String>,
    pub channel_count: i64,
    pub as_default: bool,
}

pub fn model(s: &State) -> Model {
    Model {
        csv: s.csv.clone(),
        library: s.library.clone(),
        defaults: s.defaults.clone(),
        current: s.current.clone(),
        origin: s.origin.clone(),
        preview: s.preview.clone(),
        error: s.error.clone(),
        channel_count: s.channel_count,
        as_default: s.as_default,
    }
}

fn msg(m: Msg) -> Action {
    Action::page(m)
}

/// The fields typed into, kept while the screen is open.
pub fn frame(ui: &mut Ui, input: &mut Input<Shell>, shell: &Shell, parent: NodeId) -> NodeId {
    let text = Binding::new(
        |s: &Shell| state(s).text.clone(),
        |s: &mut Shell, v| state_mut(s).text = v,
    );
    let name = Binding::new(
        |s: &Shell| state(s).name.clone(),
        |s: &mut Shell, v| state_mut(s).name = v,
    );
    let device = Binding::new(
        |s: &Shell| state(s).device_name.clone(),
        |s: &mut Shell, v| state_mut(s).device_name = v,
    );
    // Built once: the fields keep their text and caret as the rest redraws.
    widgets::mount(
        ui,
        input,
        shell,
        parent,
        vec![
            title_bar(t("settings.montage"), "", []),
            inset_group(
                "",
                [
                    small_el(t("settings.montageChannels")),
                    text_editor("Fp1 Fp2 F7 F3 Fz F4 F8 …   CH32=HEOG:eog   CH7=T7!", text, 4),
                    small_el(t("settings.montageChannelsHint")),
                    small_el(t("settings.montageName")),
                    text_field(t("settings.montageName"), name),
                    small_el(t("settings.montageDeviceName")),
                    text_field("EN32*", device),
                ],
            ),
        ],
    );
    widgets::vstack(ui, parent, widgets::Space::M)
}

/// Who a default rule is for: `EN32* · 32 ch`, or every session.
fn rule_text(r: &Value) -> String {
    let mut parts: Vec<String> = ["device_name", "device_kind"]
        .iter()
        .filter_map(|k| r[*k].as_str().map(str::to_string))
        .collect();
    if let Some(n) = r["channel_count"].as_u64() {
        parts.push(format!("{n} ch"));
    }
    if parts.is_empty() {
        t("settings.montageAnyDevice")
    } else {
        parts.join(" · ")
    }
}

pub fn view(m: &Model) -> Vec<El> {
    // What this is about.
    let about = match (&m.csv, m.origin.as_deref()) {
        (None, _) => t("settings.montageDesc"),
        (Some(_), Some("default")) => t("settings.montageOriginDefault"),
        (Some(_), Some("session")) => t("settings.montageOriginSession"),
        (Some(_), _) => t("settings.montageOriginNone"),
    };
    let mut actions_row = vec![
        button(t("settings.montagePreview"), act(msg(Msg::Preview))),
        button(t("settings.montageSave"), act(msg(Msg::Save))).button_style(ButtonKind::Primary),
    ];
    if m.csv.is_some() && m.origin.is_some() {
        actions_row.push(
            button(t("settings.montageRemove"), act(msg(Msg::Apply(None)))).button_style(ButtonKind::DestructivePlain),
        );
    }
    actions_row.push(button(t("common.close"), act(msg(Msg::Close))).button_style(ButtonKind::Plain));
    let mut uses = vec![toggle_el(
        &t("settings.montageDefaultFor"),
        "",
        m.as_default,
        msg(Msg::ToggleDefault),
    )];
    if m.as_default || m.csv.is_none() {
        let shown = if m.channel_count > 0 {
            m.channel_count.to_string()
        } else {
            "—".into()
        };
        uses.push(setting_el(
            &t("settings.montageChannelCount"),
            None,
            "",
            number_el(m.channel_count, &shown, (1, 0, 256), |n| msg(Msg::Count(n))),
        ));
    }
    let mut els = vec![small_el(about), inset_group("", uses), flow_el(actions_row)];
    if let Some(e) = &m.error {
        els.push(note_el(e.as_str(), Token::Destructive));
    }

    // The channels as they would be (preview) or are read.
    if let Some(shown) = m.preview.as_ref().or(m.current.as_ref()) {
        let channels = shown["channels"].as_array().cloned().unwrap_or_default();
        let mut head = format!(
            "{} · {}",
            t(if m.preview.is_some() {
                "settings.montagePreview"
            } else {
                "settings.montageChannels"
            }),
            tf(
                "settings.montageCovered",
                &[
                    ("n", &shown["covered"].as_u64().unwrap_or(0).to_string()),
                    ("total", &channels.len().to_string())
                ]
            )
        );
        if let Some(r) = shown["reference"].as_str() {
            head.push_str(&format!(" · ref {r}"));
        }
        let chips = hstack(
            widgets::Space::XS,
            channels.iter().map(|ch| {
                let kind = ch["kind"].as_str().unwrap_or("eeg");
                let mut label = ch["label"].as_str().unwrap_or("").to_string();
                if kind != "eeg" {
                    label.push_str(&format!(" ({kind})"));
                }
                let tone = if ch["bad"] == true {
                    Token::Destructive
                } else if ch["from_montage"] == true {
                    Token::Accent
                } else {
                    Token::SecondaryText
                };
                text(label)
                    .css("font-family: monospace; font-size: 11px; padding: 2px 4px; border-radius: 4px")
                    .foreground(tone)
                    .when(tone == Token::Accent, widgets::accent_text)
                    .border(tone, 1.0)
            }),
        )
        .css("flex-wrap: wrap")
        .fill_width();
        let mut c = vec![small_el(head), chips];
        c.extend(
            shown["warnings"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|w| warn_el(w.as_str().unwrap_or(""))),
        );
        els.push(inset_group("", c));
    }

    // The library: pick one for the recording, or manage it.
    let mut c = vec![];
    if m.library.is_empty() {
        c.push(muted_el(t("settings.montageNone")));
    }
    for mt in &m.library {
        let name = mt["name"].as_str().unwrap_or("").to_string();
        let rules: Vec<String> = m
            .defaults
            .iter()
            .filter(|r| r["montage"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(&name)))
            .map(rule_text)
            .collect();
        let mut row = vec![
            text(name.clone()).bold(),
            small_el(format!("{} ch", mt["channels"].as_array().map_or(0, Vec::len))),
            small_el(rules.join("; ")).fill_width(),
        ];
        if m.csv.is_some() {
            row.push(button(t("settings.montageApply"), act(msg(Msg::Apply(Some(name))))));
        } else {
            row.push(
                button(t("settings.montageEdit"), act(msg(Msg::Edit(mt.clone())))).button_style(ButtonKind::Plain),
            );
            row.push(
                button(t("settings.montageDelete"), act(msg(Msg::Delete(name))))
                    .button_style(ButtonKind::DestructivePlain),
            );
        }
        c.push(hstack(widgets::Space::S, row).fill_width());
    }
    els.push(inset_group(t("settings.montageLibrary"), c));
    els
}

impl PageMsg for Msg {
    /// Opened from another screen, closed back to it.
    fn apply(self, s: &mut Shell) {
        if matches!(self, Msg::Open(_)) {
            s.open_from_here(Route::Montage);
        }
        let (requests, leave) = state_mut(s).update(self);
        for r in requests {
            s.send(r);
        }
        if leave {
            s.leave_label();
        }
    }
}

page_state!();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_reads_its_montage_and_applies_one_by_name() {
        let mut s = State::default();
        let reads = s.open(Some("/d/exg 1.csv".into()));
        assert!(matches!(&reads[1], Request::Fetch(f) if format!("{f:?}").contains("csvPath=/d/exg%201.csv")));
        let (sent, _) = s.update(Msg::Apply(Some("10-20".into())));
        assert!(matches!(&sent[..], [Request::Call { path, body, .. }]
            if path == SESSION && body["montage"] == "10-20" && body["csvPath"] == "/d/exg 1.csv"));
        let (sent, _) = s.update(Msg::Apply(None));
        assert!(matches!(&sent[..], [Request::Call { body, .. }] if body["montage"].is_null()));
    }

    #[test]
    fn saving_as_a_default_says_for_what_and_a_preview_is_laid_over_numbered_channels() {
        let mut s = State::default();
        s.open(None);
        s.text = "Fp1 Fp2".into();
        s.name = "mine".into();
        s.update(Msg::ToggleDefault);
        s.update(Msg::Count(2));
        s.device_name = "EN32*".into();
        let (sent, _) = s.update(Msg::Save);
        assert!(matches!(&sent[..], [Request::Call { body, .. }]
            if body["defaultFor"] == json!({ "deviceName": "EN32*", "channelCount": 2 })));
        let (sent, _) = s.update(Msg::Preview);
        assert!(matches!(&sent[..], [Request::Call { body, .. }] if body["channelNames"] == json!(["CH1", "CH2"])));
        s.receive(&[Fetched::Called {
            tag: PREVIEW_TAG,
            response: json!({ "ok": false, "error": "bad" }),
        }]);
        assert_eq!(s.error.as_deref(), Some("bad"));
        s.receive(&[Fetched::Called {
            tag: LIBRARY_TAG,
            response: json!({ "ok": true, "library": [{ "name": "mine", "channels": [] }], "defaults": [] }),
        }]);
        assert_eq!(s.library.len(), 1);
        assert!(s.text.is_empty(), "saved: the editor is cleared");
        assert!(matches!(s.update(Msg::Close), (_, true)));
    }
}
