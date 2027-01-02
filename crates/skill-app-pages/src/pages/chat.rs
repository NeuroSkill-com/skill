// SPDX-License-Identifier: GPL-3.0-only
//! Chat ("Ask") with the local LLM: the conversations kept, one open, its
//! messages (answers in Markdown, the model's thinking set apart), the reply
//! streamed token by token from the daemon, Stop, Regenerate and Edit &
//! resend (as the web page did: the conversation shortened, the question
//! sent again), the archive, and starting the LLM server when it is off.
//! Per conversation: the system prompt (personas), the live EEG block put
//! into it, the thinking depth and the sampling parameters (see
//! [`chat_settings`](super::chat_settings)). Prompt templates fill the box;
//! voice input types into it (the daemon listens, `/v1/asr/*`); answers can
//! be read aloud; images dropped on the window go with the next message.
//!
//! The reply streams from `POST /v1/llm/chat-completions` (server-sent
//! events, read on a thread of its own; see [`Request::Stream`]) — the
//! webview could not, and faked it by chopping a finished answer up.
//! Messages are kept through `/v1/llm/chat/*`, as the web page keeps them.

use crate::prelude::*;
use threers::ui::chrome::{self, SplitColumn};
use threers::ui::input::{Event, Input, Phase};
use threers::ui::view::{View, spacer, text_editor};

use super::chat_settings::{self as cs, Param, Settings};
use crate::daemon::{StreamEvent, Streamed};
use crate::widgets::{confirm_el, markdown_el};

pub const STREAM_TAG: &str = "chat.stream";
const T_SESSIONS: &str = "chat.sessions";
const T_LOADED: &str = "chat.loaded";
const T_NEW: &str = "chat.new";
const T_ARCHIVED: &str = "chat.archived";
const T_PARAMS: &str = "chat.params";
const T_HISTORY: &str = "chat.history";
const T_SUGGEST: &str = "chat.suggest";
/// The questions dropdown's stream (see `ask_dropdown`).
const T_RELATED: &str = "chat.related";
/// Past questions kept for suggesting and Up/Down (`/v1/llm/chat/questions`).
const HISTORY_LEN: usize = 200;
const SESSIONS: &str = "/v1/llm/chat/sessions";
const ARCHIVED: &str = "/v1/llm/chat/archived-sessions";

/// Both lists read again (after an archive, a restore, a delete).
fn lists() -> Vec<Fetch> {
    vec![Fetch::get(SESSIONS, T_SESSIONS), Fetch::get(ARCHIVED, T_ARCHIVED)]
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Message {
    pub role: String,
    pub content: String,
    pub thinking: String,
    /// Whether the collapsible Thought block is expanded.
    pub show_thinking: bool,
    /// Still streaming.
    pub pending: bool,
    /// Where generation is (`prefill`, `tool`, …) while pending.
    pub phase: Option<String>,
    pub error: bool,
    /// Images sent with it: (file name, data URL — megabytes: shared).
    pub images: Vec<(String, std::sync::Arc<str>)>,
}

/// The panel open over the conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Panel {
    #[default]
    None,
    Settings,
    Templates,
}

/// Voice input, as the daemon says how it goes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Voice {
    #[default]
    Off,
    Starting,
    Listening,
    Error(String),
}

#[derive(Debug, Default)]
pub struct State {
    pub sessions: Option<Vec<Value>>,
    pub session: Option<i64>,
    pub messages: Vec<Message>,
    /// What is being typed (bound to the input).
    pub draft: String,
    pub generating: bool,
    /// Messages to save once the conversation has an id: (role, content, thinking).
    unsaved: Vec<(String, String, Option<String>)>,
    /// A new conversation was asked for and its id has not come yet.
    creating: bool,
    /// Tokens the last reply used: (prompt, completion).
    pub usage: Option<(u64, u64)>,
    /// The archived conversations (`/v1/llm/chat/archived-sessions`).
    pub archived: Option<Vec<Value>>,
    /// The chats that are only small talk are shown (else folded away).
    pub show_short: bool,
    /// The sidebar's Archive section is open.
    pub show_archived: bool,
    /// The conversation asking "delete this?" before it goes.
    pub confirm_delete: Option<i64>,
    /// The open conversation's settings (kept with it).
    pub settings: Settings,
    pub panel: Panel,
    /// Read each answer aloud when it is done.
    pub read_aloud: bool,
    pub voice: Voice,
    /// Images to go with the next message: (file name, data URL).
    pub attachments: Vec<(String, std::sync::Arc<str>)>,
    /// The live brain state (`latest-bands`), for the EEG block.
    bands: Option<Value>,
    /// A new conversation begun from elsewhere (a question drafted): the
    /// last one, loaded as Ask opens, does not take its place.
    pub keep_new: bool,
    /// Questions asked before, newest first (every conversation).
    pub history: Vec<String>,
    /// The model's ending of the question being typed: the whole question.
    pub suggestion: Option<String>,
    /// Up/Down walking the history: the one in the box.
    pub recall: Option<usize>,
    /// Escape put the suggestions away (until the next keystroke).
    pub hide_suggestions: bool,
    /// Questions for what is typed, streamed (`/v1/llm/suggest-related/stream`):
    /// by the words, then by meaning; below the model's ending and the
    /// earlier questions that start with it.
    pub related: super::ask_dropdown::Dropdown,
    /// The suggestion picked with the arrow keys (while something is typed).
    pub suggest_at: Option<usize>,
    /// The chats' sidebar hidden (the toolbar's button).
    pub sidebar_hidden: bool,
    /// In a narrow window, which column shows: the chats or the conversation.
    pub column: SplitColumn,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    NewChat,
    Open(i64),
    /// Ask before deleting a conversation; Cancel takes it back.
    AskDelete(i64),
    CancelDelete,
    Delete(i64),
    Send,
    Stop,
    StartServer,
    /// Put a conversation in the archive (out of the list, kept).
    Archive(i64),
    /// Bring one back from the archive.
    Restore(i64),
    /// Open or close the sidebar's Archive section.
    ToggleArchived,
    /// Ask the last question again: its answer replaced.
    Regenerate,
    /// The user message at this index back in the box, it and what follows
    /// it taken away, to change and send again.
    Edit(usize),
    /// Open the panel (or close it, when it is the one open).
    Panel(Panel),
    /// A persona, by its index in the presets.
    Preset(usize),
    ToggleEeg,
    /// A thinking depth, by its index.
    Think(usize),
    Param(Param, i64),
    /// A template into the box: (category, template).
    Template(usize, usize),
    ToggleReadAloud,
    /// Start (`true`) or stop voice input.
    Voice(bool),
    /// Drop an attachment, by its index.
    Unattach(usize),
    /// The box changed (typing): suggestions follow it.
    Draft(String),
    /// A suggestion into the box.
    UseSuggestion(String),
    /// Tab: the first suggestion (or the one picked) into the box.
    AcceptSuggestion,
    /// Down (`true`) or Up: the next suggestion picked, or the one before.
    StepSuggestion(bool),
    /// Up (`-1`) / Down (`1`): an earlier / later question into the box.
    Recall(i32),
    HideSuggestions,
    /// Show or hide the chats (in a narrow window: go to them).
    ToggleSidebar,
    /// Show or fold away the chats that are only small talk.
    ToggleShort,
    /// Expand or collapse a message's reasoning / thinking block.
    ToggleThinking(usize),
}

pub fn on_enter() -> Vec<Request> {
    vec![
        Request::post("/v1/llm/chat/questions", json!({ "q": "", "limit": HISTORY_LEN })).tagged(T_HISTORY),
        Request::Fetch(Fetch::get(SESSIONS, T_SESSIONS)),
        Request::Fetch(Fetch::get(ARCHIVED, T_ARCHIVED)),
        // The last conversation, as the web page opens on it.
        Request::post("/v1/llm/chat/last-session", json!({})).tagged(T_LOADED),
    ]
}

impl State {
    fn save(&self, session: i64, role: &str, content: &str, thinking: Option<&str>) -> Request {
        Request::post(
            "/v1/llm/chat/save-message",
            json!({ "sessionId": session, "role": role, "content": content, "thinking": thinking }),
        )
        .then(vec![Fetch::get(SESSIONS, T_SESSIONS)])
    }

    /// Saves `(role, content, thinking)` now, or once the conversation has an id.
    fn keep(&mut self, role: &str, content: String, thinking: Option<String>) -> Vec<Request> {
        match self.session {
            Some(id) => vec![self.save(id, role, &content, thinking.as_deref())],
            None => {
                self.unsaved.push((role.into(), content, thinking));
                if self.creating {
                    return vec![];
                }
                self.creating = true;
                vec![Request::post("/v1/llm/chat/new-session", json!({})).tagged(T_NEW)]
            }
        }
    }

    /// What goes to the model: the system prompt (with the live brain
    /// state, when asked for and there is one), then the conversation so
    /// far, a message's images with it as parts.
    fn api_messages(&self) -> Vec<Value> {
        let mut system: Vec<String> = vec![];
        if !self.settings.system_prompt.trim().is_empty() {
            system.push(self.settings.system_prompt.trim().to_string());
        }
        if self.settings.eeg
            && let Some(block) = self.bands.as_ref().and_then(cs::eeg_block)
        {
            system.push(block);
        }
        let system = (!system.is_empty()).then(|| json!({ "role": "system", "content": system.join("\n\n") }));
        let turns = self
            .messages
            .iter()
            .filter(|m| !m.pending && !m.error && (!m.content.is_empty() || !m.images.is_empty()))
            .map(|m| {
                if m.images.is_empty() {
                    return json!({ "role": m.role, "content": m.content });
                }
                let mut parts = vec![];
                if !m.content.trim().is_empty() {
                    parts.push(json!({ "type": "text", "text": m.content }));
                }
                parts.extend(
                    m.images
                        .iter()
                        .map(|(_, url)| json!({ "type": "image_url", "image_url": { "url": &**url } })),
                );
                json!({ "role": m.role, "content": parts })
            });
        system.into_iter().chain(turns).collect()
    }

    /// The settings kept with the open conversation (none yet: kept when it
    /// has an id).
    fn save_settings(&self) -> Vec<Request> {
        self.session
            .map(|id| {
                Request::post(
                    "/v1/llm/chat/set-session-params",
                    json!({ "id": id, "paramsJson": self.settings.to_json() }),
                )
            })
            .into_iter()
            .collect()
    }

    /// The live brain state as last polled.
    pub fn observe(&mut self, bands: Option<&Value>) {
        self.bands = bands.filter(|b| b.is_object()).cloned();
    }

    /// An image dropped on the window: it goes with the next message.
    /// Returns whether it was taken (an image file this sends).
    pub fn attach(&mut self, path: &std::path::Path) -> bool {
        let Some(url) = cs::image_data_url(path) else {
            return false;
        };
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        self.attachments.push((name, url.into()));
        true
    }

    /// The daemon's voice input (`asr` events): how it goes, and each final
    /// transcript typed into the box.
    pub fn event(&mut self, e: &skill_daemon_common::EventEnvelope) {
        if e.r#type != "asr" {
            return;
        }
        let p = &e.payload;
        match p["kind"].as_str().unwrap_or("") {
            "listening" | "speech_start" | "speech_end" => self.voice = Voice::Listening,
            "loading" | "download" => self.voice = Voice::Starting,
            "stopped" => self.voice = Voice::Off,
            "error" => self.voice = Voice::Error(p["message"].as_str().unwrap_or("").to_string()),
            "transcript" if p["is_final"] == true => {
                let text = p["text"].as_str().unwrap_or("").trim();
                if !text.is_empty() {
                    if !self.draft.trim().is_empty() {
                        self.draft.push(' ');
                    }
                    self.draft.push_str(text);
                }
            }
            _ => {}
        }
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        match msg {
            Msg::NewChat => {
                if self.generating {
                    return vec![];
                }
                self.column = SplitColumn::Content;
                self.session = None;
                self.messages.clear();
                self.usage = None;
                self.settings = Settings::default();
                vec![]
            }
            Msg::Open(id) => {
                if self.generating {
                    return vec![];
                }
                // Narrow: from the chats to the conversation.
                self.column = SplitColumn::Content;
                self.keep_new = false;
                vec![
                    Request::post("/v1/llm/chat/load-session", json!({ "id": id })).tagged(T_LOADED),
                    Request::post("/v1/llm/chat/session-params", json!({ "id": id })).tagged(T_PARAMS),
                ]
            }
            Msg::AskDelete(id) => {
                self.confirm_delete = Some(id);
                vec![]
            }
            Msg::CancelDelete => {
                self.confirm_delete = None;
                vec![]
            }
            Msg::Delete(id) => {
                self.confirm_delete = None;
                if self.session == Some(id) {
                    self.session = None;
                    self.messages.clear();
                }
                vec![Request::post("/v1/llm/chat/delete", json!({ "id": id })).then(lists())]
            }
            Msg::Archive(id) => {
                if self.generating {
                    return vec![];
                }
                if self.session == Some(id) {
                    self.session = None;
                    self.messages.clear();
                    self.usage = None;
                }
                vec![Request::post("/v1/llm/chat/archive", json!({ "id": id })).then(lists())]
            }
            Msg::Restore(id) => vec![Request::post("/v1/llm/chat/unarchive", json!({ "id": id })).then(lists())],
            Msg::ToggleArchived => {
                self.show_archived = !self.show_archived;
                vec![]
            }
            Msg::Regenerate => {
                // As the web page does: back to before the last question,
                // and it sent again.
                let Some(i) = self.messages.iter().rposition(|m| m.role == "user") else {
                    return vec![];
                };
                if self.generating {
                    return vec![];
                }
                self.draft = self.messages[i].content.clone();
                self.attachments = self.messages[i].images.clone();
                self.messages.truncate(i);
                self.update(Msg::Send)
            }
            Msg::Panel(p) => {
                self.panel = if self.panel == p { Panel::None } else { p };
                vec![]
            }
            Msg::Preset(i) => {
                if let Some((_, prompt)) = cs::PRESETS.get(i) {
                    self.settings.system_prompt = (*prompt).to_string();
                }
                self.save_settings()
            }
            Msg::ToggleEeg => {
                self.settings.eeg = !self.settings.eeg;
                self.save_settings()
            }
            Msg::Think(i) => {
                self.settings.thinking = i.min(cs::THINKING.len() - 1);
                self.save_settings()
            }
            Msg::Param(p, v) => {
                self.settings.set(p, v);
                self.save_settings()
            }
            Msg::Template(c, i) => {
                if let Some(text) = cs::TEMPLATES.get(c).and_then(|(_, list)| list.get(i)) {
                    self.draft = (*text).to_string();
                    self.panel = Panel::None;
                }
                vec![]
            }
            Msg::ToggleReadAloud => {
                self.read_aloud = !self.read_aloud;
                vec![]
            }
            Msg::ToggleThinking(i) => {
                if let Some(m) = self.messages.get_mut(i) {
                    m.show_thinking = !m.show_thinking;
                }
                vec![]
            }
            Msg::Voice(true) => {
                self.voice = Voice::Starting;
                // Only the transcript: this page decides what to do with it.
                vec![Request::post(
                    "/v1/asr/start",
                    json!({ "routing": "transcribe_only", "trigger": "continuous" }),
                )]
            }
            Msg::Voice(false) => {
                self.voice = Voice::Off;
                vec![Request::post("/v1/asr/stop", json!({}))]
            }
            Msg::Unattach(i) => {
                if i < self.attachments.len() {
                    self.attachments.remove(i);
                }
                vec![]
            }
            Msg::Edit(i) => {
                if self.generating || self.messages.get(i).is_none_or(|m| m.role != "user") {
                    return vec![];
                }
                self.draft = self.messages[i].content.clone();
                self.attachments = self.messages[i].images.clone();
                self.messages.truncate(i);
                vec![]
            }
            Msg::Draft(v) => {
                self.recall = None;
                self.hide_suggestions = false;
                // The ending still fits while typing along it.
                if self
                    .suggestion
                    .as_ref()
                    .is_some_and(|full| !full.starts_with(v.as_str()) || full.len() <= v.len())
                {
                    self.suggestion = None;
                }
                self.draft = v;
                self.suggest_at = None;
                if self.generating || self.draft.trim().is_empty() {
                    return vec![];
                }
                // The dropdown, streamed on each keystroke (its events for
                // older text are dropped).
                let mut out = vec![super::ask_dropdown::stream(&self.draft, T_RELATED)];
                // The model is asked on each keystroke; the daemon waits for a
                // pause and answers only the last (none while it answers here).
                if self.draft.trim().chars().count() >= 2 && self.suggestion.is_none() {
                    out.push(
                        Request::post("/v1/llm/suggest-question", json!({ "draft": self.draft })).tagged(T_SUGGEST),
                    );
                }
                out
            }
            Msg::UseSuggestion(text) => {
                self.draft = text;
                self.suggestion = None;
                self.recall = None;
                vec![]
            }
            Msg::AcceptSuggestion => {
                let at = self.suggest_at.unwrap_or(0);
                let first = suggestions(self).into_iter().nth(at);
                match first {
                    Some((text, _)) => self.update(Msg::UseSuggestion(text)),
                    None => vec![],
                }
            }
            Msg::Recall(step) => {
                if self.history.is_empty() {
                    return vec![];
                }
                let next = match (self.recall, step < 0) {
                    (None, true) => Some(0),
                    (None, false) => None,
                    (Some(i), true) => Some((i + 1).min(self.history.len() - 1)),
                    (Some(0), false) => None,
                    (Some(i), false) => Some(i - 1),
                };
                self.recall = next;
                self.suggestion = None;
                self.draft = next.map(|i| self.history[i].clone()).unwrap_or_default();
                vec![]
            }
            Msg::HideSuggestions => {
                self.hide_suggestions = true;
                vec![]
            }
            Msg::StepSuggestion(down) => {
                let n = suggestions(self).len();
                if n > 0 {
                    self.suggest_at = match (self.suggest_at, down) {
                        (None, true) => Some(0),
                        (Some(i), true) => Some((i + 1).min(n - 1)),
                        (Some(0) | None, false) => None,
                        (Some(i), false) => Some(i - 1),
                    };
                }
                vec![]
            }
            Msg::ToggleShort => {
                self.show_short = !self.show_short;
                vec![]
            }
            Msg::ToggleSidebar => {
                self.sidebar_hidden = !self.sidebar_hidden;
                // Narrow, it is one column at a time: the chats, or back.
                self.column = if self.column == SplitColumn::Sidebar {
                    SplitColumn::Content
                } else {
                    SplitColumn::Sidebar
                };
                vec![]
            }
            Msg::Send => {
                let text = self.draft.trim().to_string();
                if (text.is_empty() && self.attachments.is_empty()) || self.generating {
                    return vec![];
                }
                self.draft.clear();
                self.suggestion = None;
                self.recall = None;
                // Asked now: first in the history.
                if !text.is_empty() {
                    self.history.retain(|q| q != &text);
                    self.history.insert(0, text.clone());
                    self.history.truncate(HISTORY_LEN);
                }
                self.panel = Panel::None;
                self.messages.push(Message {
                    role: "user".into(),
                    content: text.clone(),
                    images: std::mem::take(&mut self.attachments),
                    ..Message::default()
                });
                let body = json!({
                    "messages": self.api_messages(),
                    "stream": true,
                    "params": self.settings.params(),
                });
                self.messages.push(Message {
                    role: "assistant".into(),
                    pending: true,
                    ..Message::default()
                });
                self.generating = true;
                let mut out = self.keep("user", text, None);
                out.extend(self.save_settings());
                out.push(Request::Stream {
                    path: "/v1/llm/chat-completions".into(),
                    body,
                    tag: STREAM_TAG,
                });
                out
            }
            Msg::Stop => vec![Request::post("/v1/llm/abort-stream", json!({}))],
            Msg::StartServer => vec![Request::post("/v1/llm/server/start", json!({}))],
        }
    }

    /// One event of the reply being streamed.
    pub fn streamed(&mut self, s: &Streamed) -> Vec<Request> {
        if s.tag == T_RELATED {
            if let StreamEvent::Data(v) = &s.event {
                // (the one picked stays picked, where it still is)
                let picked = self
                    .suggest_at
                    .and_then(|i| suggestions(self).into_iter().nth(i))
                    .map(|q| q.0);
                if self.related.take(v, &self.draft) {
                    self.suggest_at = picked.and_then(|p| suggestions(self).iter().position(|q| q.0 == p));
                }
            }
            return vec![];
        }
        if s.tag != STREAM_TAG {
            return vec![];
        }
        let Some(m) = self.messages.last_mut().filter(|m| m.pending) else {
            return vec![];
        };
        match &s.event {
            StreamEvent::Data(v) => {
                if let Some(e) = v["error"]["message"].as_str().or(v["error"].as_str()) {
                    m.content = tf("app.error", &[("e", e)]);
                    m.error = true;
                    return vec![];
                }
                let delta = &v["choices"][0]["delta"];
                if let Some(c) = delta["content"].as_str() {
                    m.content.push_str(c);
                    m.phase = Some("generating".into());
                }
                if let Some(r) = delta["reasoning_content"].as_str() {
                    m.thinking.push_str(r);
                    m.phase = Some("thinking".into());
                }
                if let Some(p) = delta["phase"].as_str() {
                    m.phase = Some(p.into());
                }
                if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
                    self.usage = Some((
                        u["prompt_tokens"].as_u64().unwrap_or(0),
                        u["completion_tokens"].as_u64().unwrap_or(0),
                    ));
                }
                vec![]
            }
            StreamEvent::Error(e) => {
                m.pending = false;
                m.error = true;
                m.content = if m.content.is_empty() {
                    tf("app.error", &[("e", e)])
                } else {
                    format!("{}\n\n{}", m.content, tf("app.error", &[("e", e)]))
                };
                self.generating = false;
                vec![]
            }
            StreamEvent::Done => {
                m.pending = false;
                m.phase = None;
                self.generating = false;
                if m.error || (m.content.trim().is_empty() && m.thinking.is_empty()) {
                    return vec![];
                }
                let (content, thinking) = (m.content.clone(), Some(m.thinking.clone()).filter(|t| !t.is_empty()));
                let mut out = vec![];
                if self.read_aloud && !content.trim().is_empty() {
                    out.push(Request::post(
                        "/v1/tts/speak",
                        json!({ "text": cs::speakable(&content) }),
                    ));
                }
                out.extend(self.keep("assistant", content, thinking));
                out
            }
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched]) -> Vec<Request> {
        let mut out = vec![];
        for f in fetched {
            match f {
                Fetched::Json { tag: T_SESSIONS, value } => self.sessions = value.as_array().cloned(),
                Fetched::Json { tag: T_ARCHIVED, value } => self.archived = value.as_array().cloned(),
                Fetched::Called {
                    tag: T_HISTORY,
                    response,
                } => {
                    self.history = response["questions"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|q| q.as_str().map(str::to_string)).collect())
                        .unwrap_or_default();
                }
                // The ending for what is in the box now (an older one is dropped).
                Fetched::Called {
                    tag: T_SUGGEST,
                    response,
                } => {
                    if response["draft"].as_str() == Some(self.draft.as_str())
                        && let Some(rest) = response["completion"].as_str().filter(|c| !c.trim().is_empty())
                    {
                        self.suggestion = Some(format!("{}{rest}", self.draft));
                    }
                }
                // The opened conversation's settings; one without, the defaults.
                Fetched::Called {
                    tag: T_PARAMS,
                    response,
                } => self.settings = Settings::from_json(response["value"].as_str().unwrap_or("")),
                // (a question drafted from elsewhere keeps its new conversation)
                Fetched::Called { tag: T_LOADED, .. } if self.keep_new && self.session.is_none() => {
                    self.keep_new = false;
                }
                Fetched::Called {
                    tag: T_LOADED,
                    response,
                } if !self.generating => {
                    let id = response["session_id"].as_i64().filter(|id| *id > 0);
                    self.session = id;
                    self.usage = None;
                    self.messages = response["messages"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|m| Message {
                            role: m["role"].as_str().unwrap_or("assistant").into(),
                            content: m["content"].as_str().unwrap_or("").into(),
                            thinking: m["thinking"].as_str().unwrap_or("").into(),
                            ..Message::default()
                        })
                        .collect();
                }
                Fetched::Called { tag: T_NEW, response } => {
                    self.creating = false;
                    if let Some(id) = response["id"].as_i64() {
                        self.session = Some(id);
                        for (role, content, thinking) in std::mem::take(&mut self.unsaved) {
                            out.push(self.save(id, &role, &content, thinking.as_deref()));
                        }
                        out.extend(self.save_settings());
                    }
                }
                _ => {}
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub sessions: Option<Vec<ChatRow>>,
    /// The archived conversations, when the Archive section is open; how
    /// many there are.
    pub archived: Option<Vec<ChatRow>>,
    /// The chats that are only small talk, shown (folded away by default).
    pub show_short: bool,
    pub archived_count: usize,
    /// The conversation asking "delete this?".
    pub confirm_delete: Option<i64>,
    /// There is something in the box (or an image) to send.
    pub can_send: bool,
    pub session: Option<i64>,
    pub messages: Vec<Message>,
    pub generating: bool,
    /// The LLM server: its state and model.
    pub server: Option<(String, String, Option<String>)>,
    pub usage: Option<(u64, u64)>,
    pub settings: Settings,
    pub panel: Panel,
    pub read_aloud: bool,
    pub voice: Voice,
    /// The names of the images to go with the next message.
    pub attachments: Vec<String>,
    /// There is a live brain state to put into the prompt.
    pub has_eeg: bool,
    /// Under the box: the model's ending, then questions asked before, then
    /// related ones.
    pub suggestions: Vec<(String, Suggested)>,
    /// The related ones (`Suggested::Related` indexes these).
    pub related: Vec<super::ask_dropdown::Suggestion>,
    pub suggest_at: Option<usize>,
    pub sidebar_hidden: bool,
    /// What is typed, to show the rest of a suggestion apart.
    pub draft: String,
}

/// Where a suggestion comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Suggested {
    /// The model's ending of the question being typed.
    Model,
    /// A question asked before.
    History,
    /// The dropdown's: the `related` list's at this place.
    Related(usize),
}

/// What to offer under the box: the model's ending of what is typed, then
/// earlier questions that start with it (then those containing it); with
/// nothing typed in a new conversation, the latest questions.
fn suggestions(s: &State) -> Vec<(String, Suggested)> {
    if s.hide_suggestions || s.generating || s.recall.is_some() {
        return Vec::new();
    }
    let typed = s.draft.trim();
    let mut out: Vec<(String, Suggested)> = Vec::new();
    if let Some(full) = s
        .suggestion
        .as_ref()
        .filter(|f| !typed.is_empty() && f.starts_with(s.draft.as_str()))
    {
        out.push((full.clone(), Suggested::Model));
    }
    if typed.is_empty() {
        if s.messages.is_empty() {
            out.extend(s.history.iter().take(4).map(|q| (q.clone(), Suggested::History)));
        }
        return out;
    }
    let low = typed.to_lowercase();
    let (mut first, mut then): (Vec<&String>, Vec<&String>) = (Vec::new(), Vec::new());
    for q in &s.history {
        let ql = q.to_lowercase();
        if ql == low || out.iter().any(|(o, _)| o == q) {
            continue;
        }
        if ql.starts_with(&low) {
            first.push(q);
        } else if ql.contains(&low) {
            then.push(q);
        }
    }
    out.extend(
        first
            .into_iter()
            .chain(then)
            .take(4)
            .map(|q| (q.clone(), Suggested::History)),
    );
    // Then the dropdown's: by meaning and by the words, once each.
    for (i, q) in s.related.list.iter().enumerate() {
        if out.len() >= 6 {
            break;
        }
        if q.text.to_lowercase() != low && !out.iter().any(|(o, _)| o.eq_ignore_ascii_case(&q.text)) {
            out.push((q.text.clone(), Suggested::Related(i)));
        }
    }
    out
}

/// A chat in the sidebar.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatRow {
    pub id: i64,
    /// Its label (the title, else its first real question).
    pub name: String,
    /// When it was last written to (unix seconds), and how many messages.
    pub last_at: i64,
    pub count: i64,
    /// Only small talk ("hey"): folded away unless asked for.
    pub trivial: bool,
}

/// The engine's list of chats, as rows: its label, else its title, else how
/// it starts.
fn named(list: &[Value]) -> Vec<ChatRow> {
    list.iter()
        .map(|x| {
            let pick = |k: &str| x[k].as_str().map(str::trim).filter(|t| !t.is_empty());
            let name: String = pick("label")
                .or(pick("title"))
                .or(pick("preview"))
                .unwrap_or("")
                .chars()
                .take(60)
                .collect();
            // (the chat store keeps milliseconds)
            let created = x["created_at"].as_i64().unwrap_or(0) / 1000;
            ChatRow {
                id: x["id"].as_i64().unwrap_or(0),
                name: if name.is_empty() { "…".into() } else { name },
                last_at: x["last_at"].as_i64().filter(|t| *t > 0).map_or(created, |t| t / 1000),
                count: x["message_count"].as_i64().unwrap_or(0),
                trivial: x["trivial"].as_bool().unwrap_or(false),
            }
        })
        .collect()
}

pub fn model(s: &State, llm: Option<&Value>) -> Model {
    Model {
        sessions: s.sessions.as_deref().map(named),
        archived: s.archived.as_deref().filter(|_| s.show_archived).map(named),
        show_short: s.show_short,
        archived_count: s.archived.as_ref().map_or(0, Vec::len),
        confirm_delete: s.confirm_delete,
        can_send: !s.draft.trim().is_empty() || !s.attachments.is_empty(),
        session: s.session,
        messages: s.messages.clone(),
        generating: s.generating,
        server: llm.map(|v| {
            (
                v["status"].as_str().unwrap_or("").to_string(),
                v["model_name"].as_str().unwrap_or("").to_string(),
                v["start_error"].as_str().map(str::to_string),
            )
        }),
        usage: s.usage,
        settings: s.settings.clone(),
        panel: s.panel,
        read_aloud: s.read_aloud,
        voice: s.voice.clone(),
        attachments: s.attachments.iter().map(|(n, _)| n.clone()).collect(),
        has_eeg: s.bands.is_some(),
        suggestions: suggestions(s),
        related: s.related.list.clone(),
        suggest_at: s.suggest_at,
        sidebar_hidden: s.sidebar_hidden,
        draft: s.draft.clone(),
    }
}

fn msg(m: Msg) -> Action {
    Action::page(m)
}

/// The input, kept across redraws (each token redraws the body); Enter
/// sends, Shift+Enter starts a new line. Returns the box the body goes in.
pub fn frame(ui: &mut Ui, input: &mut Input<Shell>, shell: &Shell, parent: NodeId) -> NodeId {
    use crate::widgets::color;
    // threers' split view: the chats in a sidebar beside the conversation,
    // hidden and shown from the toolbar; in a narrow window one at a time,
    // the conversation first, a Back button (and Alt+←) to the chats.
    let split = chrome::split_view(
        ui,
        input,
        shell,
        parent,
        false,
        240.0,
        620.0,
        Binding::new(|s: &Shell| state(s).column, |s: &mut Shell, c| state_mut(s).column = c),
        Binding::new(
            |s: &Shell| !state(s).sidebar_hidden,
            |s: &mut Shell, on| state_mut(s).sidebar_hidden = !on,
        ),
    );
    if let Some(&label) = ui.children(split.back).first() {
        ui.set_text(label, format!("‹ {}", t("chat.sidebar.chats")));
    }
    ui.set_semantics(split.back, Semantics::new(Role::Button).label(t("chat.sidebar.chats")));
    // A sidebar as the title bar is, and as macOS draws one: see-through over
    // the window's blur with glass on (more than the conversation beside it),
    // its own tone without. threers paints it `Raised`, the app's thick glass
    // for what floats, which hid the blur behind it.
    ui.clear_token_style(split.sidebar, "background");
    ui.update_style(split.sidebar, |s| s.background = Some(color::SIDEBAR()));
    // The chats go in here (`side_of` finds it as the sidebar's first child).
    ui.add_box(
        split.sidebar,
        threers::style! { display: flex; flex-direction: column; flex: 1; min-height: 0; padding: 8px 10px; },
    );
    let right = ui.add_box(
        split.content,
        threers::style! { display: flex; flex-direction: column; flex: 1; min-width: 0; min-height: 0; padding: 0 0 0 16px; gap: 10px; },
    );
    ui.when_style(right, widgets::narrower_than(620.0), "padding: 8px 0 0 0");
    // threers' inspector, at the trailing edge: the conversation's settings
    // or the prompt templates; resized from its edge, closed with ✕ or
    // Escape, a sheet over the lower half in a narrow window.
    let row = ui.parent(split.content).unwrap_or(split.container);
    let panel = chrome::inspector(
        ui,
        input,
        shell,
        row,
        &t("chat.btn.params"),
        Binding::new(
            |s: &Shell| state(s).panel != Panel::None,
            |s: &mut Shell, on| {
                if !on {
                    state_mut(s).panel = Panel::None;
                }
            },
        ),
        320.0,
    );
    ui.set_semantics(panel.close, Semantics::new(Role::Button).label(t("common.close")));
    let body = ui.add_box(
        right,
        threers::style! { display: flex; flex-direction: column; flex: 1; min-height: 0; overflow: auto; gap: 16px; },
    );
    widgets::text(
        ui,
        right,
        t("chat.hint.llmWarning"),
        threers::style! { font-size: 12px; color: {color::WARN()}; text-align: center; white-space: normal; padding: 6px 12px; border-radius: 8px; border: 1px 1px 1px 1px; border-color: {[color::WARN()[0], color::WARN()[1], color::WARN()[2], 0.35]}; },
    );
    // Over the box: suggestions as one types (see `suggestions_el`).
    ui.add_box(right, threers::style! { display: flex; flex-direction: column; });
    // The composer: the box, kept as the body redraws; Send or Stop in it,
    // drawn with the body. In the field's own colour (the theme's
    // separator), so field and box read as one.
    let bar = ui.add_box(
        right,
        threers::style! { display: flex; flex-direction: row; align-items: flex-end; gap: 8px; padding: 8px; border-radius: 16px; border: 1px 1px 1px 1px; border-color: {color::ACCENT()}; background: {color::TRACK()}; },
    );
    let draft = Binding::new(
        |s: &Shell| state(s).draft.clone(),
        |s: &mut Shell, v| s.msg(Msg::Draft(v)),
    );
    let composer = text_editor(t("chat.inputPlaceholder"), draft, 2).after_build(|ui, input, _, node| {
        // The box round it is outlined already: no second ring in it.
        if let Some(&field) = ui.children(node).first() {
            ui.focus_style(field, "box-shadow: none");
        }
        input.on(node, Phase::Capture, |s: &mut Shell, _, e, cx| {
            let Event::Key { key, modifiers } = e else { return };
            let one_line = !state_mut(s).draft.contains('\n');
            let any = !suggestions(state_mut(s)).is_empty();
            if key == "Enter" && !modifiers.shift {
                // The suggestion picked with the arrows, asked; else what is typed.
                if let Some(q) = state_mut(s)
                    .suggest_at
                    .and_then(|i| suggestions(state_mut(s)).into_iter().nth(i))
                {
                    s.msg(Msg::UseSuggestion(q.0));
                }
                s.msg(Msg::Send);
            } else if key == "Escape" && state_mut(s).generating {
                // Escape stops an answer that is coming.
                s.msg(Msg::Stop);
            } else if key == "Escape" && !suggestions(state_mut(s)).is_empty() {
                s.msg(Msg::HideSuggestions);
            } else if key == "Tab" && !modifiers.shift && !suggestions(state_mut(s)).is_empty() {
                // Tab takes the first suggestion.
                s.msg(Msg::AcceptSuggestion);
            } else if (key == "ArrowUp" || key == "ArrowDown")
                && one_line
                && any
                && !state_mut(s).draft.trim().is_empty()
                && state_mut(s).recall.is_none()
            {
                // Up / Down with something typed: through the suggestions.
                s.msg(Msg::StepSuggestion(key == "ArrowDown"));
            } else if (key == "ArrowUp" || key == "ArrowDown")
                && one_line
                && (state_mut(s).draft.is_empty() || state_mut(s).recall.is_some())
                && !state_mut(s).generating
            {
                // Up / Down: earlier questions, as in a shell.
                s.msg(Msg::Recall(if key == "ArrowUp" { -1 } else { 1 }));
            } else {
                return;
            }
            cx.stop_propagation();
            cx.prevent_default();
        });
    });
    let mut field = View::new(
        ui,
        bar,
        "flex-grow: 1; min-width: 0; display: flex; flex-direction: column",
    );
    field.update_with(ui, input, shell, vec![composer]);
    ui.add_box(bar, threers::style! { display: flex; flex-direction: row; gap: 8px; });
    body
}

/// The suggestions' slot `frame` put over the composer.
fn suggestions_slot(ui: &Ui, body: NodeId) -> Option<NodeId> {
    let right = ui.parent(body)?;
    ui.children(right).get(2).copied()
}

/// Suggestions over the box, a row each: what is typed, then the rest
/// dimmed; the first takes Tab. Clicked, it goes into the box.
fn suggestions_el(m: &Model) -> Vec<El> {
    let tab = m.suggest_at.unwrap_or(0);
    let rows: Vec<El> = m
        .suggestions
        .iter()
        .enumerate()
        .map(|(i, (q, kind))| {
            // The dropdown's: as under the Live view's box (likely, times asked).
            if let Suggested::Related(at) = kind
                && let Some(r) = m.related.get(*at)
            {
                let looks = super::ask_dropdown::RowLooks {
                    tab: i == tab,
                    picked: m.suggest_at == Some(i),
                    likely: true,
                };
                return super::ask_dropdown::row(r, looks, |s: &mut Shell, q| s.perform(msg(Msg::UseSuggestion(q))));
            }
            let (icon, help) = match kind {
                Suggested::Model => (
                    r#"<path d="M12 3l1.8 4.7L18.5 9.5l-4.7 1.8L12 16l-1.8-4.7L5.5 9.5l4.7-1.8z"/>"#,
                    t("app.chat.suggestModel"),
                ),
                _ => (
                    r#"<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>"#,
                    t("app.chat.suggestHistory"),
                ),
            };
            // The typed part as typed, the rest dimmed (a model ending).
            let typed = (*kind == Suggested::Model)
                .then_some(m.draft.as_str())
                .filter(|d| q.starts_with(d));
            let words = match typed {
                Some(d) => hstack(
                    0.0,
                    vec![
                        text(d.to_string()).css("white-space: pre"),
                        text(q[d.len()..].to_string())
                            .foreground(Token::SecondaryText)
                            .css("white-space: pre"),
                    ],
                ),
                None => hstack(0.0, vec![text(q.clone())]),
            };
            let mut row = vec![
                threers::ui::view::icon(icon, 13.0, 2.0)
                    .foreground(Token::SecondaryText)
                    .css("flex-shrink: 0"),
                words.css("overflow: hidden; min-width: 0; flex: 1"),
            ];
            if i == tab {
                row.push(small_el(t("app.chat.suggestTab")).css("flex-shrink: 0"));
            }
            let pick = q.clone();
            let line = hstack(widgets::Space::XS, row)
                .vertical_alignment(VerticalAlignment::Center)
                .fill_width()
                .css("padding: 4px 10px; border-radius: 8px; cursor: pointer; font-size: 13px")
                .hover("background: rgba(127,127,127,0.14)")
                .help(help.clone())
                .semantics(Semantics::new(Role::Button).label(format!("{help}: {q}")))
                .on_click(move |s: &mut Shell, _| s.perform(msg(Msg::UseSuggestion(pick.clone()))));
            if m.suggest_at == Some(i) {
                line.css("background: rgba(127,127,127,0.20)")
            } else {
                line
            }
        })
        .collect();
    rows
}

/// The chats' column, beside the conversation (see [`frame`]): the split
/// view's row holds the sidebar, the content and the inspector.
fn side_of(ui: &Ui, body: NodeId) -> Option<NodeId> {
    let row = ui.parent(ui.parent(ui.parent(body)?)?)?;
    let sidebar = *ui.children(row).first()?;
    ui.children(sidebar).first().copied()
}

/// The inspector's (title, body), at the end of that row.
fn panel_of(ui: &Ui, body: NodeId) -> Option<(NodeId, NodeId)> {
    let row = ui.parent(ui.parent(ui.parent(body)?)?)?;
    let panel = *ui.children(row).get(2)?;
    let head = *ui.children(panel).first()?;
    let title = *ui.children(head).first()?;
    Some((title, *ui.children(panel).get(1)?))
}

/// The message box's field.
pub fn composer(ui: &Ui, body: NodeId) -> Option<NodeId> {
    fn field(ui: &Ui, n: NodeId) -> Option<NodeId> {
        if ui.semantics(n).is_some_and(|s| s.role == Role::TextArea) {
            return Some(n);
        }
        ui.children(n).iter().find_map(|&c| field(ui, c))
    }
    let right = ui.parent(body)?;
    field(ui, *ui.children(right).get(3)?)
}

/// "Delete this conversation?" under it, when asked.
fn delete_confirm(id: i64, m: &Model) -> Option<El> {
    (m.confirm_delete == Some(id)).then(|| {
        confirm_el(
            &t("app.chat.confirmDelete"),
            &t("chat.sidebar.deletePermanent"),
            msg(Msg::Delete(id)),
            msg(Msg::CancelDelete),
        )
    })
}

/// The composer's buttons, beside the message box: Stop while an answer is
/// coming, else Send (greyed out with nothing to send).
fn send_buttons(ui: &mut Ui, input: &mut Input<Shell>, shell: &Shell, body: NodeId, m: &Model) {
    // The slot `frame` put last in the composer (after the body, the
    // warning and the suggestions).
    let Some(slot) = ui
        .parent(body)
        .and_then(|right| ui.children(right).get(3).copied())
        .and_then(|bar| ui.children(bar).last().copied())
    else {
        return;
    };
    let b = if m.generating {
        button(t("chat.btn.stop"), act(msg(Msg::Stop))).button_style(ButtonKind::Destructive)
    } else {
        // An arrow in a disc, lit once there is something to send.
        let name = t("chat.btn.send");
        threers::ui::view::icon(r#"<path d="M12 19V5M6 11l6-6 6 6"/>"#, 18.0, 2.4)
            .css("padding: 7px; border-radius: 999px; flex-shrink: 0")
            .help(name.clone())
            .semantics(Semantics::new(Role::Button).label(name).disabled(!m.can_send))
            .background(if m.can_send { Token::Accent } else { Token::Border })
            .foreground(if m.can_send {
                Token::OnAccent
            } else {
                Token::SecondaryText
            })
            .when(m.can_send, |e| {
                e.css("cursor: pointer")
                    .hover("opacity: 0.88")
                    .on_click(|s: &mut Shell, _| s.perform(msg(Msg::Send)))
            })
    };
    widgets::mount(ui, input, shell, slot, vec![b]);
}

fn phase_label(p: &str) -> String {
    match p {
        "prefill" => t("app.chat.reading"),
        "tool" => t("app.chat.usingTool"),
        "thinking" => t("chat.thinking"),
        _ => "…".into(),
    }
}

pub fn render(ui: &mut Ui, input: &mut Input<Shell>, shell: &Shell, parent: NodeId, m: &Model) {
    send_buttons(ui, input, shell, parent, m);
    if let Some(slot) = suggestions_slot(ui, parent) {
        widgets::mount(ui, input, shell, slot, suggestions_el(m));
    }
    if let Some(side) = side_of(ui, parent) {
        widgets::mount(ui, input, shell, side, vec![sidebar(m)]);
    }
    if let Some((title, panel)) = panel_of(ui, parent) {
        let (name, els) = match m.panel {
            Panel::Settings => (t("chat.btn.params"), vec![settings_panel(m)]),
            Panel::Templates => (t("chat.prompts.btn"), vec![templates_panel()]),
            Panel::None => (String::new(), vec![]),
        };
        if !name.is_empty() {
            ui.set_text(title, name);
        }
        widgets::mount(ui, input, shell, panel, els);
    }
    widgets::mount(ui, input, shell, parent, view(m));
}

/// The conversation (the chats' column is [`sidebar`]'s).
pub fn view(m: &Model) -> Vec<El> {
    vec![conversation(m)]
}

/// The conversations, the open one lit; the archive under them.
fn sidebar(m: &Model) -> El {
    // "Chats", and + for a new one, as the web app's head of the list.
    let mut side = vec![
        hstack(
            widgets::Space::S,
            [
                text(t("chat.sidebar.chats"))
                    .css("font-size: 12px; font-weight: 600")
                    .foreground(Token::SecondaryText)
                    .fill_width(),
                // A drawn +: the font's sits low beside the heading.
                threers::ui::view::icon(r#"<path d="M12 5v14M5 12h14"/>"#, 16.0, 2.0)
                    .foreground(Token::SecondaryText)
                    .padding(widgets::Space::XS)
                    .corner_radius(6.0)
                    .css("cursor: pointer")
                    .hover("background: var(--hover)")
                    .help(t("chat.sidebar.newConvo"))
                    .semantics(Semantics::new(Role::Button).label(t("chat.sidebar.newConvo")))
                    .when(!m.generating, |e| {
                        e.on_click(|s: &mut Shell, _| s.perform(msg(Msg::NewChat)))
                    }),
            ],
        )
        .vertical_alignment(VerticalAlignment::Center)
        .padding_edges(Edge::Bottom, widgets::Space::S)
        .fill_width(),
    ];
    // By when they were last used: today, yesterday, this week, before;
    // small talk folded away (the open one always shown).
    let now = chrono::Local::now();
    let today = now.date_naive();
    let rows: Vec<&ChatRow> = m.sessions.iter().flatten().collect();
    let short = rows.iter().filter(|r| r.trivial && m.session != Some(r.id)).count();
    let mut group = None;
    for r in rows {
        if r.trivial && m.session != Some(r.id) && !m.show_short {
            continue;
        }
        let day = chrono::DateTime::from_timestamp(r.last_at, 0).map(|d| d.with_timezone(&chrono::Local));
        let ago = day.map_or(i64::MAX, |d| (today - d.date_naive()).num_days());
        let g = match ago {
            0 => "app.chat.group.today",
            1 => "app.chat.group.yesterday",
            2..=6 => "app.chat.group.week",
            _ => "app.chat.group.earlier",
        };
        if group != Some(g) {
            group = Some(g);
            side.push(
                text(t(g))
                    .css("font-size: 11px; font-weight: 600; padding: 8px 8px 2px 8px")
                    .foreground(Token::SecondaryText),
            );
        }
        // When (the time today and yesterday, else the date), and how long.
        let when = day.map_or(String::new(), |d| {
            if ago <= 1 {
                d.format("%H:%M").to_string()
            } else {
                d.format("%b %-d").to_string()
            }
        });
        let detail = format!("{when} · {}", tp("app.chat.messages", r.count.max(0) as u64, &[]));
        let (id, on) = (r.id, m.session == Some(r.id));
        let (open, ask, archive) = (msg(Msg::Open(id)), msg(Msg::AskDelete(id)), msg(Msg::Archive(id)));
        let name = r.name.clone();
        side.push(
            hstack(
                widgets::Space::XS,
                [
                    // Its name on one line, cut short (the menu stays in the column);
                    // when and how long under it.
                    vstack(
                        0.0,
                        [
                            text(name.as_str())
                                .css("font-size: 14px; min-width: 0; overflow: hidden; white-space: nowrap; text-overflow: ellipsis")
                                .fill_width()
                                .when(r.trivial, |e| e.foreground(Token::SecondaryText)),
                            small_el(detail.clone())
                                .css("min-width: 0; overflow: hidden; white-space: nowrap; text-overflow: ellipsis")
                                .fill_width(),
                        ],
                    )
                    .alignment(HorizontalAlignment::Leading)
                    .css("min-width: 0; flex: 1"),
                    threers::ui::view::menu(
                        t("app.chat.more"),
                        Some(widgets::MORE_ICON),
                        vec![t("chat.sidebar.archive"), t("chat.sidebar.deletePermanent")],
                        move |s: &mut Shell, i| s.perform(if i == 0 { archive.clone() } else { ask.clone() }),
                    ),
                ],
            )
            .vertical_alignment(VerticalAlignment::Center)
            .padding_edges(Edge::Vertical, widgets::Space::XS)
            .padding_edges(Edge::Horizontal, widgets::Space::S)
            .corner_radius(8.0)
            .when(on, |e| e.css(widgets::CHOSEN))
            .css("cursor: pointer; align-self: stretch")
            .when(!on, |e| e.hover("background: var(--hover)"))
            .semantics(Semantics::new(Role::Button).label(format!("{name}, {detail}")).selected(on))
            .on_click(move |s: &mut Shell, _| s.perform(open.clone())),
        );
        side.extend(delete_confirm(id, m));
    }
    if short > 0 {
        let label = if m.show_short {
            t("app.chat.hideShort")
        } else {
            tp("app.chat.shortChats", short as u64, &[])
        };
        side.push(button(label, act(msg(Msg::ToggleShort))).button_style(ButtonKind::Plain));
    }
    // The archive: how many, opened on a click, each to restore or delete.
    if m.archived_count > 0 {
        side.push(
            button(
                format!("{} ({})", t("chat.sidebar.archiveSection"), m.archived_count),
                act(msg(Msg::ToggleArchived)),
            )
            .button_style(ButtonKind::Plain),
        );
    }
    for r in m.archived.iter().flatten() {
        let id = &r.id;
        let mut item = vec![
            small_el(r.name.as_str()),
            hstack(
                widgets::Space::XS,
                [
                    button(t("chat.sidebar.restore"), act(msg(Msg::Restore(*id)))).button_style(ButtonKind::Plain),
                    button(t("chat.sidebar.deletePermanent"), act(msg(Msg::AskDelete(*id))))
                        .button_style(ButtonKind::DestructivePlain),
                ],
            ),
        ];
        item.extend(delete_confirm(*id, m));
        side.push(
            vstack(widgets::Space::XXS, item)
                .alignment(HorizontalAlignment::Leading)
                .padding_edges(Edge::Vertical, widgets::Space::XS)
                .padding_edges(Edge::Horizontal, widgets::Space::S),
        );
    }
    vstack(widgets::Space::XS, side)
        .alignment(HorizontalAlignment::Leading)
        .css("width: 100%; flex-shrink: 0")
}

/// The open conversation: the server's state, the tools and their panels,
/// the images to send, the messages.
fn conversation(m: &Model) -> El {
    let mut head = vec![];
    let mut main = vec![];
    // Not heard from yet: nothing, rather than "Loading…" up there.
    if let Some((status, model, error)) = &m.server {
        {
            let (tone, said) = match status.as_str() {
                "running" => (Tone::Good, t("chat.status.running")),
                "loading" | "starting" => (Tone::Warn, t("chat.status.loading")),
                "stopped" => (Tone::Idle, t("chat.status.stopped")),
                other => (Tone::Idle, other.to_string()),
            };
            // Running is what the green dot says.
            let name = if model.is_empty() {
                said.clone()
            } else if status == "running" {
                model.clone()
            } else {
                format!("{model} — {said}")
            };
            // (a spinner while the model loads, else its dot)
            head.push(if matches!(status.as_str(), "loading" | "starting") {
                widgets::spinner_el(said.clone(), 12.0)
            } else {
                dot_el(tone)
            });
            head.push(
                text(name.as_str())
                    .css(
                        "font-size: 12px; min-width: 0; flex-shrink: 1000; overflow: hidden; white-space: nowrap; text-overflow: ellipsis",
                    )
                    .foreground(Token::SecondaryText)
                    .help(if model.is_empty() { said } else { format!("{model} — {said}") }),
            );
            if !matches!(status.as_str(), "running" | "loading" | "starting") {
                head.push(
                    button(t("chat.btn.startServer"), act(msg(Msg::StartServer))).button_style(ButtonKind::Primary),
                );
            }
            if let Some(e) = error {
                main.push(note_el(e.as_str(), Token::Destructive));
            }
        }
    }
    head.push(spacer());
    if let Some((p, c)) = m.usage {
        head.push(
            text(tf(
                "app.chat.tokens",
                &[("prompt", &p.to_string()), ("completion", &c.to_string())],
            ))
            .css("font-size: 11px; flex-shrink: 0; white-space: nowrap")
            .foreground(Token::SecondaryText),
        );
    }
    if let Some(id) = m.session.filter(|_| !m.generating) {
        head.push(button(t("chat.sidebar.archive"), act(msg(Msg::Archive(id)))).button_style(ButtonKind::Plain));
    }
    // One slim bar, as the web app's: what it can do, the server, Archive;
    // the hint about images under it, till the chat has begun.
    let (buttons, hint) = tools(m);
    let mut bar = vec![buttons];
    bar.extend(head);
    let mut els = vec![
        hstack(widgets::Space::S, bar)
            .vertical_alignment(VerticalAlignment::Center)
            .css("flex-wrap: wrap")
            .fill_width(),
    ];
    if m.messages.is_empty() {
        els.push(hint);
    }
    els.extend(main);
    if m.messages.is_empty() {
        let stopped = m.server.as_ref().is_some_and(|(status, ..)| status == "stopped");
        els.push(muted_el(t(if stopped {
            "chat.empty.stopped"
        } else {
            "chat.empty.ready"
        })));
    }
    // The images to go with the next message, each to take away.
    if !m.attachments.is_empty() {
        els.push(flow_el(m.attachments.iter().enumerate().flat_map(|(i, name)| {
            [
                small_el(format!("🖼 {name}")),
                button("×", act(msg(Msg::Unattach(i)))).button_style(ButtonKind::DestructivePlain),
            ]
        })));
    }
    // Regenerate goes under the last answer once it is done.
    let last_answer = m
        .messages
        .iter()
        .rposition(|x| x.role == "assistant")
        .filter(|_| !m.generating && m.messages.iter().any(|x| x.role == "user"));
    for (i, message) in m.messages.iter().enumerate() {
        let user = message.role == "user";
        let mut bubble = vec![];
        if !message.thinking.trim().is_empty() {
            let still_thinking = message.pending && message.phase.as_deref() == Some("thinking");
            bubble.push(thinking_el(i, &message.thinking, message.show_thinking, still_thinking));
        }
        if message.error {
            bubble.push(text(message.content.as_str()).foreground(Token::Destructive).wraps());
        } else if user {
            bubble.push(text(message.content.as_str()).wraps());
            bubble.extend(message.images.iter().map(|(name, _)| small_el(format!("🖼 {name}"))));
        } else if !message.content.is_empty() {
            bubble.push(markdown_el(&message.content));
        }
        if message.pending {
            // (turning while it reads the question, thinks or writes)
            bubble.push(widgets::busy_el(phase_label(
                message.phase.as_deref().unwrap_or("prefill"),
            )));
        }
        // Under the bubble, not in it: readable beside the accent too.
        let quiet = |label: String, m: Msg| button(label, act(msg(m))).button_style(ButtonKind::Plain);
        let mut actions = vec![];
        if !m.generating {
            // A question never answered (the app closed, the server was
            // down) can be asked again as it is, too.
            if last_answer == Some(i) || (user && i + 1 == m.messages.len()) {
                actions.push(quiet(t("chat.btn.regenerate"), Msg::Regenerate));
            }
            if user {
                actions.push(quiet(t("chat.btn.editResend"), Msg::Edit(i)));
            }
        }
        // As the web app's: the question a bubble in the accent at the
        // right, the answer a bubble beside its "AI" mark at the left.
        let bubble = vstack(widgets::Space::S, bubble)
            .alignment(HorizontalAlignment::Leading)
            .padding_edges(Edge::Vertical, widgets::Space::M)
            .padding_edges(Edge::Horizontal, widgets::Space::L)
            .corner_radius(18.0)
            .css("max-width: 78%; min-width: 0")
            .reads_as_written()
            .background(if user { Token::Accent } else { Token::Surface })
            .when(user, |e| e.foreground(Token::OnAccent));
        let row = if user {
            hstack(widgets::Space::S, [spacer(), bubble])
        } else {
            hstack(widgets::Space::S, [threers::ui::view::avatar("AI", 28.0), bubble])
        };
        els.push(
            row.vertical_alignment(VerticalAlignment::Top)
                .fill_width()
                .key(format!("message{i}")),
        );
        if !actions.is_empty() {
            els.push(if user {
                actions.insert(0, spacer());
                hstack(0.0, actions).css("flex-wrap: wrap").fill_width()
            } else {
                // Under the answer's bubble, past its mark.
                hstack(0.0, actions).css("padding-left: 36px")
            });
        }
    }
    vstack(widgets::Space::M, els)
        .alignment(HorizontalAlignment::Leading)
        .fill_width()
}

/// Orca-style collapsible Thought disclosure block for model reasoning.
///
/// Collapsed by default to a compact header pill (`▸ Thought · N words` or
/// `▸ Thinking…` while streaming). When expanded, renders each paragraph as
/// its own non-italic, properly wrapped text node inside a recessed card so
/// long multi-line reasoning stays crisp and never overlaps.
fn thinking_el(index: usize, thinking: &str, open: bool, still_thinking: bool) -> El {
    let trimmed = thinking.trim();
    let words = trimmed.split_whitespace().count();
    let chevron = if open { "▾" } else { "▸" };
    let title = if still_thinking {
        format!("{chevron} Thinking…")
    } else if words == 1 {
        format!("{chevron} Thought · 1 word")
    } else if words > 1 {
        format!("{chevron} Thought · {words} words")
    } else {
        format!("{chevron} Thought")
    };
    let toggle = button(title, act(msg(Msg::ToggleThinking(index))))
        .button_style(ButtonKind::Plain)
        .css("font-size: 12px; font-weight: 500; padding: 3px 8px")
        .foreground(Token::SecondaryText)
        .background(Token::Background)
        .corner_radius(6.0)
        .border(Token::Border, 1.0);
    if !open {
        return toggle;
    }
    let paras: Vec<El> = trimmed
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            text(l)
                .css("font-size: 12px; line-height: 18px")
                .foreground(Token::SecondaryText)
                .wraps()
        })
        .collect();
    let body = vstack(widgets::Space::XS, paras)
        .alignment(HorizontalAlignment::Leading)
        .padding_edges(Edge::Vertical, widgets::Space::S)
        .padding_edges(Edge::Horizontal, widgets::Space::M)
        .corner_radius(8.0)
        .background(Token::Background)
        .border(Token::Border, 1.0)
        .fill_width();
    vstack(widgets::Space::XS, [toggle, body])
        .alignment(HorizontalAlignment::Leading)
        .fill_width()
}

/// The row of what the conversation can do: its settings, the templates,
/// voice input, reading answers aloud; and a hint that images can be
/// dropped on the window.
fn tools(m: &Model) -> (El, El) {
    // Icons, named under the pointer; raised while on.
    let tool =
        |icon: &str, label: String, on: bool, m: Msg| threers::ui::view::toolbar_button(icon, label, on, act(msg(m)));
    let listening = matches!(m.voice, Voice::Listening | Voice::Starting);
    let mut row = vec![
        // The chats' sidebar, shown and hidden.
        tool(
            r#"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M9 4v16"/>"#,
            t("chat.sidebar.chats"),
            !m.sidebar_hidden,
            Msg::ToggleSidebar,
        ),
        tool(
            r#"<path d="M4 6h10M18 6h2M4 12h2M10 12h10M4 18h12M20 18h0"/><circle cx="16" cy="6" r="2"/><circle cx="8" cy="12" r="2"/><circle cx="18" cy="18" r="2"/>"#,
            t("chat.btn.params"),
            m.panel == Panel::Settings,
            Msg::Panel(Panel::Settings),
        ),
        tool(
            r#"<path d="M8 6h13M8 12h13M8 18h13M3 6h1M3 12h1M3 18h1"/>"#,
            t("chat.prompts.btn"),
            m.panel == Panel::Templates,
            Msg::Panel(Panel::Templates),
        ),
        tool(
            r#"<path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2M12 19v3"/>"#,
            t(if listening {
                "chat.voice.stop"
            } else {
                "chat.voice.start"
            }),
            listening,
            Msg::Voice(!listening),
        ),
        tool(
            r#"<path d="M11 5 6 9H2v6h4l5 4V5z"/><path d="M15.5 8.5a5 5 0 0 1 0 7M18.5 5.5a9 9 0 0 1 0 13"/>"#,
            t("app.chat.readAloud"),
            m.read_aloud,
            Msg::ToggleReadAloud,
        ),
    ];
    match &m.voice {
        Voice::Starting => row.push(small_el(t("chat.voice.statusLoading"))),
        Voice::Listening => row.push(note_el(t("chat.voice.statusListening"), Token::Success)),
        Voice::Error(e) => row.push(note_el(e.as_str(), Token::Destructive)),
        Voice::Off => {}
    }
    // The model's name gives way first, then these wrap.
    let row = hstack(widgets::Space::XS, row)
        .vertical_alignment(VerticalAlignment::Center)
        .css("flex-shrink: 0");
    (row, small_el(t("app.chat.dropImage")))
}

/// The conversation's settings: the system prompt and its personas, the
/// EEG block, the thinking depth, the sampling parameters.
fn settings_panel(m: &Model) -> El {
    let mut head = vec![
        text(t("chat.systemPrompt")).bold().fill_width(),
        small_el(tf(
            "chat.systemPrompt.chars",
            &[("n", &m.settings.system_prompt.chars().count().to_string())],
        )),
    ];
    if m.settings.system_prompt.trim() != cs::DEFAULT_PROMPT {
        head.push(button(t("chat.systemPrompt.reset"), act(msg(Msg::Preset(0)))).button_style(ButtonKind::Plain));
    }
    let prompt = Binding::new(
        |s: &Shell| state(s).settings.system_prompt.clone(),
        |s: &mut Shell, v| state_mut(s).settings.system_prompt = v,
    );
    let eeg_state = if !m.has_eeg {
        "chat.eeg.noSignal"
    } else if m.settings.eeg {
        "chat.eeg.on"
    } else {
        "chat.eeg.off"
    };
    let key = cs::THINKING[m.settings.thinking.min(cs::THINKING.len() - 1)].0;
    inset_group(
        "",
        [
            hstack(widgets::Space::S, head).fill_width(),
            text_editor(t("chat.systemPrompt"), prompt, 3),
            small_el(t("chat.systemPrompt.presets")),
            choices_el(
                cs::PRESETS
                    .iter()
                    .enumerate()
                    .map(|(i, (k, _))| (t(&format!("chat.systemPrompt.preset.{k}")), msg(Msg::Preset(i))))
                    .collect(),
                cs::PRESETS
                    .iter()
                    .position(|(_, p)| p.trim() == m.settings.system_prompt.trim()),
            ),
            toggle_el(
                &t("chat.eeg.contextLabel"),
                &t(eeg_state),
                m.settings.eeg,
                msg(Msg::ToggleEeg),
            ),
            text(t("chat.thinkDepth")).bold(),
            choices_el(
                cs::THINKING
                    .iter()
                    .enumerate()
                    .map(|(i, (k, _))| (t(&format!("chat.think.{k}")), msg(Msg::Think(i))))
                    .collect(),
                Some(m.settings.thinking),
            ),
            small_el(t(&format!("chat.think.{key}Desc"))),
            flow_el(Param::ALL.map(|p| {
                let v = m.settings.get(p);
                vstack(
                    widgets::Space::XS,
                    [
                        small_el(t(p.key())),
                        number_el(v, &p.shown(v), p.range(), move |v| msg(Msg::Param(p, v))),
                    ],
                )
                .alignment(HorizontalAlignment::Leading)
            }))
            .css("gap: 16px"),
        ],
    )
}

/// The prompt templates by category: one clicked fills the box.
fn templates_panel() -> El {
    let mut c = vec![
        text(t("chat.prompts.title")).bold(),
        small_el(t("chat.prompts.subtitle")),
    ];
    for (ci, (cat, list)) in cs::TEMPLATES.iter().enumerate() {
        c.push(
            text(t(&format!("chat.prompts.cat.{cat}")))
                .css("font-size: 11px")
                .bold()
                .foreground(Token::SecondaryText)
                .padding_edges(Edge::Top, widgets::Space::S),
        );
        c.extend(list.iter().enumerate().map(|(i, line)| {
            let fill = msg(Msg::Template(ci, i));
            text(*line)
                .css("font-size: 12px; padding: 5px 8px; border-radius: 6px; cursor: pointer")
                .wraps()
                .hover("background: var(--hover)")
                .semantics(Semantics::new(Role::Button).label(*line))
                .on_click(move |s: &mut Shell, _| s.perform(fill.clone()))
        }));
    }
    c.push(small_el(t("chat.prompts.hint")));
    inset_group("", c)
}

#[cfg(test)]
mod suggestion_tests {
    use super::*;

    fn with_history(qs: &[&str]) -> State {
        let mut s = State::default();
        s.receive(&[Fetched::Called {
            tag: T_HISTORY,
            response: json!({ "questions": qs }),
        }]);
        s
    }

    #[test]
    fn earlier_questions_match_what_is_typed_prefix_first() {
        let mut s = with_history(&["Why am I tired?", "How focused am I?", "Was I focused today?"]);
        s.update(Msg::Draft("focus".into()));
        let got: Vec<_> = suggestions(&s).into_iter().map(|(q, _)| q).collect();
        assert_eq!(got, ["How focused am I?", "Was I focused today?"]);
        s.update(Msg::Draft("how F".into()));
        assert_eq!(suggestions(&s)[0].0, "How focused am I?");
        // A new conversation, nothing typed: the latest questions.
        s.update(Msg::Draft(String::new()));
        assert_eq!(suggestions(&s).len(), 3);
    }

    #[test]
    fn typing_asks_the_model_and_a_stale_answer_is_dropped() {
        let mut s = with_history(&[]);
        // (the model is not asked about one letter; the dropdown always is)
        let model_asked = |r: &[Request]| {
            r.iter()
                .any(|r| matches!(r, Request::Call { path, .. } if path == "/v1/llm/suggest-question"))
        };
        let dropdown_asked = |r: &[Request]| r.iter().any(|r| matches!(r, Request::Stream { tag: T_RELATED, .. }));
        let asked = s.update(Msg::Draft("H".into()));
        assert!(
            !model_asked(&asked) && dropdown_asked(&asked),
            "too short to ask the model"
        );
        let asked = s.update(Msg::Draft("How foc".into()));
        assert!(model_asked(&asked) && dropdown_asked(&asked), "{asked:?}");
        // The answer for an older draft is not shown.
        s.update(Msg::Draft("How focu".into()));
        s.receive(&[Fetched::Called {
            tag: T_SUGGEST,
            response: json!({ "draft": "How foc", "completion": "used am I?" }),
        }]);
        assert!(s.suggestion.is_none());
        s.receive(&[Fetched::Called {
            tag: T_SUGGEST,
            response: json!({ "draft": "How focu", "completion": "sed am I?" }),
        }]);
        assert_eq!(suggestions(&s)[0], ("How focused am I?".to_string(), Suggested::Model));
        // Typing along it keeps it (and asks the model nothing); Tab takes it.
        assert!(!model_asked(&s.update(Msg::Draft("How focus".into()))));
        s.update(Msg::AcceptSuggestion);
        assert_eq!(s.draft, "How focused am I?");
    }

    /// The dropdown's questions come after the model's ending and the
    /// earlier ones, once each; the arrows pick; a stale event is dropped.
    /// The engine's list read as rows: its label first, the last use, the
    /// count; small talk marked (the sidebar folds it away).
    #[test]
    fn chats_are_named_by_their_label_and_small_talk_is_marked() {
        let rows = named(&[
            json!({ "id": 1, "title": "", "preview": "hey", "label": "How focused am I?", "created_at": 10_000, "last_at": 50_000, "message_count": 4 }),
            json!({ "id": 2, "title": "", "preview": "hey", "label": "Hey", "trivial": true, "created_at": 20_000, "message_count": 2 }),
            json!({ "id": 3, "title": "Mine", "preview": "x", "created_at": 30_000 }),
        ]);
        assert_eq!(
            (rows[0].name.as_str(), rows[0].last_at, rows[0].count, rows[0].trivial),
            ("How focused am I?", 50, 4, false)
        );
        assert_eq!(
            (rows[1].trivial, rows[1].last_at),
            (true, 20),
            "no last use: when it was made"
        );
        assert_eq!(rows[2].name, "Mine", "an older engine: the title");
        let mut s = State::default();
        s.update(Msg::ToggleShort);
        assert!(s.show_short);
    }

    #[test]
    fn related_questions_join_the_suggestions_and_the_arrows_pick() {
        let mut s = with_history(&["How focused am I?"]);
        s.update(Msg::Draft("focus".into()));
        let ev = |draft: &str, list: &[&str]| Streamed {
            tag: T_RELATED,
            event: StreamEvent::Data(json!({
                "kind": "meaning", "draft": draft,
                "suggestions": list.iter().map(|t| json!({ "text": t, "source": "idea", "likely": 0.5 })).collect::<Vec<_>>(),
            })),
        };
        s.streamed(&ev("foc", &["stale"]));
        assert!(s.related.list.is_empty(), "another draft's");
        s.streamed(&ev("focus", &["How focused am I?", "Help me get back into focus."]));
        let got: Vec<_> = suggestions(&s).into_iter().collect();
        assert_eq!(
            got,
            [
                ("How focused am I?".to_string(), Suggested::History),
                ("Help me get back into focus.".to_string(), Suggested::Related(1)),
            ],
            "the earlier question once, then the new one"
        );
        s.update(Msg::StepSuggestion(true));
        s.update(Msg::StepSuggestion(true));
        assert_eq!(s.suggest_at, Some(1));
        s.update(Msg::AcceptSuggestion);
        assert_eq!(s.draft, "Help me get back into focus.", "Tab takes the one picked");
    }

    #[test]
    fn up_and_down_walk_the_history_and_sending_adds_to_it() {
        let mut s = with_history(&["second", "first"]);
        s.update(Msg::Recall(-1));
        assert_eq!(s.draft, "second");
        s.update(Msg::Recall(-1));
        assert_eq!(s.draft, "first");
        s.update(Msg::Recall(-1));
        assert_eq!(s.draft, "first", "stays at the oldest");
        s.update(Msg::Recall(1));
        s.update(Msg::Recall(1));
        assert_eq!(s.draft, "", "past the newest: back to an empty box");
        s.update(Msg::Draft("first".into()));
        s.update(Msg::Send);
        assert_eq!(s.history, ["first", "second"], "asked again: first, once");
    }
}

impl PageMsg for Msg {
    fn apply(self, s: &mut Shell) {
        for r in state_mut(s).update(self) {
            s.send(r);
        }
    }
}

/// Ask, a new conversation, `question` begun in its box (to finish and
/// send): a recording's "Ask about this recording…".
pub fn draft_question(s: &mut Shell, question: String) {
    s.msg(Msg::NewChat);
    state_mut(s).keep_new = true;
    state_mut(s).draft = question;
    s.navigate(Route::Chat);
}

page_state!();

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(delta: Value) -> Streamed {
        Streamed {
            tag: STREAM_TAG,
            event: StreamEvent::Data(json!({ "choices": [{ "delta": delta }] })),
        }
    }

    fn turn(role: &str, content: &str) -> Message {
        Message {
            role: role.into(),
            content: content.into(),
            ..Message::default()
        }
    }

    /// Regenerate asks the last question again with its answer gone; Edit
    /// puts a question back in the box with it and what followed it gone.
    #[test]
    fn regenerate_and_edit_shorten_the_conversation() {
        let mut s = State {
            messages: vec![
                turn("user", "a"),
                turn("assistant", "A"),
                turn("user", "b"),
                turn("assistant", "B"),
            ],
            ..State::default()
        };
        let sent = s.update(Msg::Regenerate);
        assert!(
            sent.iter()
                .any(|r| matches!(r, Request::Stream { body, .. } if body["messages"].as_array().unwrap().len() == 4))
        );
        assert_eq!(
            s.messages.iter().filter(|m| m.content == "b").count(),
            1,
            "asked once more, not twice"
        );
        assert!(s.messages.last().unwrap().pending && s.generating);
        assert!(
            s.update(Msg::Edit(0)).is_empty() && s.messages.len() == 4,
            "not while answering"
        );

        s.generating = false;
        s.messages.pop();
        assert!(s.update(Msg::Edit(2)).is_empty());
        assert_eq!(s.draft, "b");
        assert_eq!(s.messages, [turn("user", "a"), turn("assistant", "A")]);
        assert!(
            s.update(Msg::Edit(1)).is_empty() && s.messages.len() == 2,
            "only a question is edited"
        );
    }

    /// Deleting asks first: Cancel keeps it, the second click deletes.
    #[test]
    fn a_conversation_is_deleted_only_when_confirmed() {
        let mut s = State {
            session: Some(3),
            ..State::default()
        };
        assert!(s.update(Msg::AskDelete(3)).is_empty(), "nothing sent yet");
        assert_eq!(model(&s, None).confirm_delete, Some(3));
        s.update(Msg::CancelDelete);
        assert_eq!(s.confirm_delete, None);
        s.update(Msg::AskDelete(3));
        let sent = s.update(Msg::Delete(3));
        assert!(matches!(&sent[..], [Request::Call { path, .. }] if path == "/v1/llm/chat/delete"));
        assert_eq!((s.confirm_delete, s.session), (None, None));
    }

    /// What is sent: the system prompt with the live EEG block, the
    /// sampling parameters, an attached image as a part of the question.
    #[test]
    fn a_question_goes_with_its_settings_eeg_and_images() {
        let mut s = State {
            draft: "How am I?".into(),
            ..State::default()
        };
        s.observe(Some(&json!({ "channels": [{ "rel_alpha": 0.3 }], "mood": 50.0 })));
        s.attachments
            .push(("a.png".into(), "data:image/png;base64,AA==".into()));
        s.update(Msg::Param(Param::Temperature, 70));
        let sent = s.update(Msg::Send);
        let body = sent
            .iter()
            .find_map(|r| match r {
                Request::Stream { body, .. } => Some(body.clone()),
                _ => None,
            })
            .unwrap();
        let system = body["messages"][0]["content"].as_str().unwrap();
        assert!(
            system.starts_with(cs::DEFAULT_PROMPT) && system.contains("Live EEG Brain State"),
            "{system}"
        );
        assert_eq!(body["params"]["temperature"], 0.7);
        let question = &body["messages"][1]["content"];
        assert_eq!(question[0]["text"], "How am I?");
        assert_eq!(question[1]["image_url"]["url"], "data:image/png;base64,AA==");
        assert!(s.attachments.is_empty(), "sent with it");

        // Without EEG context, no block.
        s.generating = false;
        s.update(Msg::ToggleEeg);
        s.draft = "again".into();
        let sent = s.update(Msg::Send);
        assert!(sent.iter().any(|r| matches!(r, Request::Stream { body, .. } if !body["messages"][0]["content"].as_str().unwrap().contains("EEG"))));
    }

    /// Voice input types its final transcripts into the box; an answer is
    /// read aloud when asked; a template fills the box; a conversation's
    /// kept settings come back when it opens.
    #[test]
    fn voice_reading_aloud_templates_and_kept_settings() {
        let mut s = State::default();
        let asr = |payload: Value| skill_daemon_common::EventEnvelope {
            r#type: "asr".into(),
            ts_unix_ms: 0,
            correlation_id: None,
            payload,
        };
        assert!(
            matches!(&s.update(Msg::Voice(true))[..], [Request::Call { path, body, .. }] if path == "/v1/asr/start" && body["routing"] == "transcribe_only")
        );
        s.event(&asr(json!({ "kind": "listening" })));
        assert_eq!(s.voice, Voice::Listening);
        s.event(&asr(
            json!({ "kind": "transcript", "text": "hello", "is_final": false }),
        ));
        s.event(&asr(
            json!({ "kind": "transcript", "text": "hello there", "is_final": true }),
        ));
        assert_eq!(s.draft, "hello there");

        s.update(Msg::Template(2, 0));
        assert_eq!(s.draft, cs::TEMPLATES[2].1[0]);

        s.read_aloud = true;
        s.messages = vec![turn("user", "q")];
        s.messages.push(Message {
            role: "assistant".into(),
            content: "**Rest** now".into(),
            pending: true,
            ..Message::default()
        });
        s.generating = true;
        let sent = s.streamed(&Streamed {
            tag: STREAM_TAG,
            event: StreamEvent::Done,
        });
        assert!(sent.iter().any(
            |r| matches!(r, Request::Call { path, body, .. } if path == "/v1/tts/speak" && body["text"] == "Rest now")
        ));

        let kept = Settings {
            eeg: false,
            thinking: 3,
            ..Settings::default()
        };
        s.receive(&[Fetched::Called {
            tag: T_PARAMS,
            response: json!({ "value": kept.to_json() }),
        }]);
        assert_eq!(s.settings, kept);
    }

    /// Archiving the open conversation closes it; both lists are read again.
    #[test]
    fn archive_and_restore_read_both_lists_again() {
        let mut s = State {
            session: Some(7),
            messages: vec![turn("user", "a")],
            ..State::default()
        };
        let sent = s.update(Msg::Archive(7));
        assert!(
            matches!(&sent[..], [Request::Call { path, body, then, .. }] if path == "/v1/llm/chat/archive" && body["id"] == 7 && then.len() == 2)
        );
        assert!(s.session.is_none() && s.messages.is_empty());
        let sent = s.update(Msg::Restore(7));
        assert!(matches!(&sent[..], [Request::Call { path, .. }] if path == "/v1/llm/chat/unarchive"));
        s.receive(&[Fetched::Json {
            tag: T_ARCHIVED,
            value: json!([{ "id": 3, "title": "Old" }]),
        }]);
        assert!(model(&s, None).archived.is_none(), "closed until opened");
        s.update(Msg::ToggleArchived);
        let m = model(&s, None);
        let names = m
            .archived
            .as_ref()
            .map(|a| a.iter().map(|r| (r.id, r.name.clone())).collect::<Vec<_>>());
        assert_eq!((names, m.archived_count), (Some(vec![(3, "Old".to_string())]), 1));
    }

    #[test]
    fn a_reply_streams_in_and_both_turns_are_kept() {
        let mut s = State {
            draft: "  hello \n".into(),
            ..State::default()
        };
        let sent = s.update(Msg::Send);
        assert_eq!(s.draft, "", "the input clears");
        // No conversation yet: one is made, then the stream starts.
        assert!(matches!(&sent[0], Request::Call { path, .. } if path == "/v1/llm/chat/new-session"));
        let Request::Stream { body, .. } = &sent[1] else {
            panic!("{sent:?}")
        };
        // The system prompt first (the default persona), then the question.
        assert_eq!(
            body["messages"],
            json!([{ "role": "system", "content": cs::DEFAULT_PROMPT }, { "role": "user", "content": "hello" }])
        );
        assert_eq!(body["stream"], true);
        assert!(s.update(Msg::Send).is_empty(), "one reply at a time");

        s.streamed(&chunk(json!({ "reasoning_content": "hmm" })));
        s.streamed(&chunk(json!({ "content": "Hi" })));
        s.streamed(&chunk(json!({ "content": " there" })));
        let saved = s.receive(&[Fetched::Called {
            tag: T_NEW,
            response: json!({ "id": 7 }),
        }]);
        // The question kept, and the conversation's settings with it.
        assert!(
            matches!(&saved[..], [Request::Call { body, .. }, Request::Call { path, .. }]
            if body["sessionId"] == 7 && body["content"] == "hello" && path == "/v1/llm/chat/set-session-params")
        );
        let done = s.streamed(&Streamed {
            tag: STREAM_TAG,
            event: StreamEvent::Done,
        });
        let reply = s.messages.last().unwrap();
        assert_eq!(
            (reply.content.as_str(), reply.thinking.as_str(), reply.pending),
            ("Hi there", "hmm", false)
        );
        assert!(!s.generating);
        assert!(
            matches!(&done[..], [Request::Call { body, .. }] if body["role"] == "assistant" && body["thinking"] == "hmm")
        );
    }

    #[test]
    fn the_daemons_error_ends_the_reply_unsaved() {
        let mut s = State {
            draft: "x".into(),
            session: Some(1),
            ..State::default()
        };
        s.update(Msg::Send);
        s.streamed(&Streamed {
            tag: STREAM_TAG,
            event: StreamEvent::Data(json!({ "error": { "message": "no model" } })),
        });
        let done = s.streamed(&Streamed {
            tag: STREAM_TAG,
            event: StreamEvent::Done,
        });
        assert!(s.messages.last().unwrap().error);
        assert!(done.is_empty(), "an error is not saved as the answer");
        // The next question does not send the error back to the model.
        s.draft = "again".into();
        let sent = s.update(Msg::Send);
        let Some(Request::Stream { body, .. }) = sent.iter().find(|r| matches!(r, Request::Stream { .. })) else {
            panic!()
        };
        assert_eq!(
            body["messages"].as_array().unwrap().len(),
            3,
            "the system prompt and both questions: {body}"
        );
    }

    #[test]
    fn toggle_thinking_flips_only_the_target_message() {
        let mut s = State {
            messages: vec![
                Message {
                    role: "assistant".into(),
                    thinking: "first thought".into(),
                    content: "first answer".into(),
                    ..Message::default()
                },
                Message {
                    role: "assistant".into(),
                    thinking: "second thought".into(),
                    content: "second answer".into(),
                    ..Message::default()
                },
            ],
            ..State::default()
        };
        assert!(!s.messages[0].show_thinking);
        assert!(!s.messages[1].show_thinking);
        s.update(Msg::ToggleThinking(0));
        assert!(s.messages[0].show_thinking);
        assert!(!s.messages[1].show_thinking);
        s.update(Msg::ToggleThinking(0));
        assert!(!s.messages[0].show_thinking);
    }
}
