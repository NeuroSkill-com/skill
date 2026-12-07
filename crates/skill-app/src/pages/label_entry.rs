// SPDX-License-Identifier: GPL-3.0-only
//! Add a label: what you are thinking, feeling or doing, laid over the EEG
//! from the moment this opened (the label shortcut, or New label on
//! Labels); context to go with it; earlier labels to use again. ⌘/Ctrl+↩
//! saves, Esc goes back. A port of src/routes/label (the Tauri app's label
//! window); its custom start time is still the Tauri app's.

use serde_json::{Value, json};
use threers::ui::binding::Binding;
use threers::ui::components::ButtonKind;
use threers::ui::input::{Event, Input, Phase};
use threers::ui::view::{button, hstack, inset_group, text_editor, title_bar};
use threers::ui::{NodeId, Ui};

use crate::daemon::{Fetched, Request};
use crate::i18n::{t, tf};
use crate::pages::Action;
use crate::shell::Shell;
use crate::widgets::{self, El, act, flow_el, small_el};

const T_RECENT: &str = "label.recent";
const T_SAVED: &str = "label.saved";

#[derive(Debug, Default)]
pub struct State {
    pub text: String,
    pub context: String,
    /// When the label starts: the moment this opened (unix seconds).
    pub start_utc: i64,
    pub recent: Vec<String>,
    pub saving: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Use(String),
    Save,
    Cancel,
}

impl State {
    /// Opened: the label starts now; what was typed before is gone.
    pub fn open(&mut self, now_utc: i64) -> Vec<Request> {
        *self = State {
            start_utc: now_utc,
            recent: std::mem::take(&mut self.recent),
            ..State::default()
        };
        vec![Request::get("/v1/labels", T_RECENT)]
    }

    /// Returns the requests, and whether to leave the screen.
    pub fn update(&mut self, msg: Msg) -> (Vec<Request>, bool) {
        match msg {
            Msg::Use(text) => {
                self.text = text;
                (vec![], false)
            }
            Msg::Cancel => (vec![], true),
            Msg::Save => {
                let text = self.text.trim().to_string();
                if text.is_empty() || self.saving {
                    return (vec![], false);
                }
                self.saving = true;
                self.error = None;
                let body = json!({ "text": text, "context": self.context.trim(), "labelStartUtc": self.start_utc });
                (vec![Request::post("/v1/labels", body).tagged(T_SAVED)], false)
            }
        }
    }

    /// Returns whether the label was saved (leave the screen).
    pub fn receive(&mut self, fetched: &[Fetched], error: Option<&str>) -> bool {
        let mut saved = false;
        for f in fetched {
            match f {
                Fetched::Json { tag: T_RECENT, value } => {
                    // Newest first, each text once.
                    let mut seen = std::collections::HashSet::new();
                    let mut list: Vec<&Value> = value.as_array().into_iter().flatten().collect();
                    list.sort_by(|a, b| {
                        b["created_at"]
                            .as_f64()
                            .partial_cmp(&a["created_at"].as_f64())
                            .unwrap_or(std::cmp::Ordering::Equal)
                    });
                    self.recent = list
                        .into_iter()
                        // What a paradigm or a device marked is no one's words.
                        .filter(|l| l["context"].as_str().and_then(super::labels::marker_source).is_none())
                        .filter_map(|l| l["text"].as_str())
                        .filter(|t| seen.insert(t.to_string()))
                        .take(12)
                        .map(str::to_string)
                        .collect();
                }
                Fetched::Called { tag: T_SAVED, .. } => {
                    self.saving = false;
                    self.text.clear();
                    self.context.clear();
                    saved = true;
                }
                _ => {}
            }
        }
        if let Some(e) = error.filter(|e| e.contains("/v1/labels") && self.saving) {
            self.saving = false;
            self.error = Some(e.to_string());
        }
        saved
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub start_utc: i64,
    /// Whole seconds since it opened (redrawn each second).
    pub elapsed: i64,
    pub recent: Vec<String>,
    pub saving: bool,
    pub error: Option<String>,
}

pub fn model(s: &State, now_utc: i64) -> Model {
    Model {
        start_utc: s.start_utc,
        elapsed: (now_utc - s.start_utc).max(0),
        recent: s.recent.clone(),
        saving: s.saving,
        error: s.error.clone(),
    }
}

fn msg(m: Msg) -> Action {
    Action::LabelEntry(m)
}

/// The two boxes, kept across redraws: ⌘/Ctrl+↩ saves, Esc goes back.
pub fn frame(ui: &mut Ui, input: &mut Input<Shell>, shell: &Shell, parent: NodeId) -> NodeId {
    let text = Binding::new(
        |s: &Shell| s.label_entry.text.clone(),
        |s: &mut Shell, v| s.label_entry.text = v,
    );
    let context = Binding::new(
        |s: &Shell| s.label_entry.context.clone(),
        |s: &mut Shell, v| s.label_entry.context = v,
    );
    // Built once: the fields keep their text and caret as the body redraws.
    let form = widgets::mount(
        ui,
        input,
        shell,
        parent,
        // (in a window of its own the bar says what it is)
        (!shell.compact)
            .then(|| title_bar(t("window.title.label"), "", []))
            .into_iter()
            .chain([inset_group(
                "",
                [
                    text_editor(t("label.placeholder"), text, 3),
                    small_el(t("label.contextLabel")),
                    text_editor(t("label.contextPlaceholder"), context, 2),
                ],
            )])
            .collect(),
    );
    input.on(form, Phase::Capture, |s: &mut Shell, _, e, cx| {
        let Event::Key { key, modifiers } = e else { return };
        let m = match key.as_str() {
            "Enter" if modifiers.meta || modifiers.control => Msg::Save,
            "Escape" => Msg::Cancel,
            _ => return,
        };
        s.label_entry_msg(m);
        cx.stop_propagation();
        cx.prevent_default();
    });
    widgets::vstack(ui, parent, widgets::Space::M)
}

pub fn view(m: &Model) -> Vec<El> {
    let started = crate::format::when(m.start_utc as f64);
    let key = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl" };
    let mut els = vec![
        hstack(
            widgets::Space::M,
            [
                small_el(format!("{started} · {}", crate::format::elapsed(m.elapsed as u64)))
                    .css("white-space: nowrap")
                    .fill_width(),
                button(t("common.cancel"), act(msg(Msg::Cancel))).button_style(ButtonKind::Plain),
                button(t("label.saveLabel"), act(msg(Msg::Save)))
                    .button_style(ButtonKind::Primary)
                    .disabled(m.saving),
            ],
        )
        .fill_width(),
        small_el(tf("label.saveHint", &[("key", key)])),
    ];
    if let Some(e) = &m.error {
        els.push(widgets::error_el(e.as_str()));
    }
    if !m.recent.is_empty() {
        els.push(small_el(t("label.previousLabels")));
        els.push(flow_el(
            m.recent
                .iter()
                .map(|r| button(r.as_str(), act(msg(Msg::Use(r.clone()))))),
        ));
    }
    els
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_starts_when_this_opens_and_saves_with_its_context() {
        let mut s = State::default();
        let reads = s.open(1000);
        assert_eq!(reads.len(), 1, "the recent labels");
        s.receive(
            &[Fetched::Json {
                tag: T_RECENT,
                value: json!([
                    { "text": "old", "created_at": 1.0 },
                    { "text": "SSVEP run end", "context": "marker from ssvep", "created_at": 4.0 },
                    { "text": "focus", "created_at": 3.0 },
                    { "text": "focus", "created_at": 2.0 },
                ]),
            }],
            None,
        );
        assert_eq!(s.recent, ["focus", "old"], "newest first, once each");
        assert!(s.update(Msg::Save).0.is_empty(), "nothing typed");
        s.update(Msg::Use("focus".into()));
        s.context = " reading ".into();
        let (sent, leave) = s.update(Msg::Save);
        assert!(!leave);
        let [Request::Call { body, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(
            body,
            &json!({ "text": "focus", "context": "reading", "labelStartUtc": 1000 })
        );
        let saved = s.receive(
            &[Fetched::Called {
                tag: T_SAVED,
                response: json!({ "id": 9 }),
            }],
            None,
        );
        assert!(saved && s.text.is_empty());
    }
}
