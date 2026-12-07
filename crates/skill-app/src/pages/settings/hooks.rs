// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Proactive Hooks: rules that fire when recent EEG comes close
//! to labelled moments — each with a name, keywords (with suggestions from
//! the labels), a scenario, a command and a text to send, how close counts
//! (with a threshold suggested from past distances) and how many recent
//! epochs to compare; when each last fired; and the log of every firing. A
//! port of HooksTab.svelte. The rules are saved whole (`PUT /v1/hooks`).
//! "Open session" opens, in History, the recording that was running when a
//! hook last fired.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use threers::ui::binding::Binding;
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{HorizontalAlignment, button, disclosure_group, hstack, inset_group, text_field, vstack};

use super::Msg as SettingsMsg;
use crate::daemon::{Fetch, Fetched, Method, Request};
use crate::i18n::{t, tf};
use crate::pages::Action;
use crate::shell::Shell;
use crate::widgets::{
    self, El, act, choices_el, flow_el, muted_el, note_el, number_el, row_el, setting_el, small_el, toggle_el, warn_el,
};

const PATH: &str = "/v1/hooks";
const TAG: &str = "hooks";
const SUGGEST_KEYWORDS_TAG: &str = "hooks.keywords";
const SUGGEST_DISTANCE_TAG: &str = "hooks.distance";
const LOG_TAG: &str = "hooks.log";
const LOG_COUNT_TAG: &str = "hooks.log-count";
const LOG_PAGE: i64 = 20;
const FIND_TAG: &str = "hooks.find-session";
const SCENARIOS: [&str; 4] = ["any", "cognitive", "emotional", "physical"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hook {
    pub name: String,
    pub enabled: bool,
    pub keywords: Vec<String>,
    pub scenario: String,
    pub command: String,
    pub text: String,
    pub distance_threshold: f64,
    pub recent_limit: i64,
}

impl Default for Hook {
    fn default() -> Self {
        Hook {
            name: String::new(),
            enabled: true,
            keywords: vec![],
            scenario: "any".into(),
            command: String::new(),
            text: String::new(),
            distance_threshold: 0.1,
            recent_limit: 12,
        }
    }
}

/// Ready-made hooks to start from.
fn examples() -> [Hook; 3] {
    let ex = |name: &str, scenario: &str, keywords: &[&str], command: &str, text: &str, distance_threshold| Hook {
        name: name.into(),
        scenario: scenario.into(),
        keywords: keywords.iter().map(|k| k.to_string()).collect(),
        command: command.into(),
        text: text.into(),
        distance_threshold,
        ..Hook::default()
    };
    [
        ex(
            "Deep Work Guard",
            "cognitive",
            &["focus", "deep work", "flow"],
            "focus_reset",
            "Cognitive load is high. Take a 2-minute reset and resume.",
            0.14,
        ),
        ex(
            "Calm Recovery",
            "emotional",
            &["stress", "anxious", "overwhelmed"],
            "calm_breath",
            "Emotional strain detected. Slow breathing: inhale 4, exhale 6 for 1 minute.",
            0.16,
        ),
        ex(
            "Body Break",
            "physical",
            &["fatigue", "slump", "tired"],
            "micro_break",
            "Physical fatigue detected. Stand up, stretch, and hydrate for 90 seconds.",
            0.18,
        ),
    ]
}

#[derive(Debug, Default)]
pub struct State {
    pub hooks: Option<Vec<Hook>>,
    /// The keyword being typed, per hook.
    pub drafts: Vec<String>,
    pub dirty: bool,
    pub saved: bool,
    /// Keyword suggestions for one hook: (its index, the suggestions).
    pub keyword_suggestions: Option<(usize, Vec<Value>)>,
    /// A threshold suggested for one hook.
    pub distance_suggestion: Option<(usize, Value)>,
    pub suggesting: Option<usize>,
    pub log: Option<(Vec<Value>, i64)>,
    pub log_offset: i64,
    /// The recording found for "Open session": (its CSV, when the hook fired);
    /// the shell opens it in History.
    pub found: Option<(String, i64)>,
    /// When the hook asked to open its session fired (until it is found).
    pub finding: Option<i64>,
    pub find_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    /// The recording running at this unix time, in History.
    OpenSession(i64),
    Add,
    Example(usize),
    Remove(usize),
    Enabled(usize, bool),
    Scenario(usize, &'static str),
    Threshold(usize, i64),
    Recent(usize, i64),
    AddKeyword(usize),
    /// A suggested keyword, or the one typed.
    UseKeyword(usize, String),
    RemoveKeyword(usize, usize),
    SuggestKeywords(usize),
    SuggestThreshold(usize),
    ApplyThreshold(usize),
    Save,
    ToggleLog,
    LogPage(i64),
}

pub fn on_enter() -> Vec<Request> {
    vec![Request::get(PATH, TAG)]
}

/// The daemon's timestamps here are `YYYYMMDDhhmmss` (UTC), as numbers.
pub fn compact_to_unix(ts: u64) -> Option<i64> {
    let s = format!("{ts:014}");
    chrono::NaiveDateTime::parse_from_str(&s, "%Y%m%d%H%M%S")
        .ok()
        .map(|d| d.and_utc().timestamp())
}

impl State {
    fn hook(&mut self, i: usize) -> Option<&mut Hook> {
        self.dirty = true;
        self.saved = false;
        self.hooks.as_mut().and_then(|h| h.get_mut(i))
    }

    fn push(&mut self, h: Hook) {
        self.dirty = true;
        self.hooks.get_or_insert_default().push(h);
        self.drafts.push(String::new());
    }

    fn log_read(&self) -> Vec<Request> {
        vec![
            Request::Fetch(Fetch::post(
                "/v1/hooks/log",
                json!({ "limit": LOG_PAGE, "offset": self.log_offset }),
                LOG_TAG,
            )),
            Request::get("/v1/hooks/log-count", LOG_COUNT_TAG),
        ]
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        match msg {
            Msg::OpenSession(at) => {
                self.finding = Some(at);
                self.find_error = None;
                return vec![
                    Request::post("/v1/history/find-session", json!({ "timestampUnix": at })).tagged(FIND_TAG),
                ];
            }
            Msg::Add => self.push(Hook::default()),
            Msg::Example(i) => {
                if let Some(h) = examples().into_iter().nth(i) {
                    self.push(h);
                }
            }
            Msg::Remove(i) => {
                if let Some(h) = &mut self.hooks
                    && i < h.len()
                {
                    h.remove(i);
                    self.drafts.remove(i);
                    self.dirty = true;
                    self.keyword_suggestions = None;
                    self.distance_suggestion = None;
                }
            }
            Msg::Enabled(i, on) => {
                if let Some(h) = self.hook(i) {
                    h.enabled = on;
                }
            }
            Msg::Scenario(i, s) => {
                if let Some(h) = self.hook(i) {
                    h.scenario = s.into();
                }
            }
            Msg::Threshold(i, hundredths) => {
                if let Some(h) = self.hook(i) {
                    h.distance_threshold = hundredths as f64 / 100.0;
                }
            }
            Msg::Recent(i, n) => {
                if let Some(h) = self.hook(i) {
                    h.recent_limit = n;
                }
            }
            Msg::AddKeyword(i) => {
                let typed = self.drafts.get(i).cloned().unwrap_or_default();
                return self.update(Msg::UseKeyword(i, typed));
            }
            Msg::UseKeyword(i, kw) => {
                let kw = kw.trim().to_string();
                if let Some(d) = self.drafts.get_mut(i) {
                    d.clear();
                }
                self.keyword_suggestions = None;
                if let Some(h) = self.hook(i)
                    && !kw.is_empty()
                    && !h.keywords.iter().any(|k| k.eq_ignore_ascii_case(&kw))
                {
                    h.keywords.push(kw);
                }
            }
            Msg::RemoveKeyword(i, k) => {
                if let Some(h) = self.hook(i)
                    && k < h.keywords.len()
                {
                    h.keywords.remove(k);
                }
            }
            Msg::SuggestKeywords(i) => {
                let draft = self.drafts.get(i).map(|d| d.trim().to_string()).unwrap_or_default();
                if draft.chars().count() < 2 {
                    return vec![];
                }
                self.keyword_suggestions = Some((i, vec![]));
                return vec![Request::Fetch(Fetch::post(
                    "/v1/hooks/suggest-keywords",
                    json!({ "draft": draft, "limit": 8 }),
                    SUGGEST_KEYWORDS_TAG,
                ))];
            }
            Msg::SuggestThreshold(i) => {
                let Some(h) = self.hooks.as_ref().and_then(|h| h.get(i)) else {
                    return vec![];
                };
                self.suggesting = Some(i);
                self.distance_suggestion = None;
                return vec![Request::Fetch(Fetch::post(
                    "/v1/hooks/suggest-distances",
                    json!({ "keywords": h.keywords }),
                    SUGGEST_DISTANCE_TAG,
                ))];
            }
            Msg::ApplyThreshold(i) => {
                if let Some((j, s)) = self.distance_suggestion.take()
                    && j == i
                    && let Some(v) = s["suggested"].as_f64()
                    && let Some(h) = self.hook(i)
                {
                    h.distance_threshold = (v * 100.0).round() / 100.0;
                }
            }
            Msg::Save => {
                let Some(hooks) = &self.hooks else {
                    return vec![];
                };
                self.dirty = false;
                self.saved = true;
                let mut r = Request::post(PATH, json!(hooks)).then([Fetch::get(PATH, TAG)]);
                if let Request::Call { method, .. } = &mut r {
                    *method = Method::Put;
                }
                return vec![r];
            }
            Msg::ToggleLog => {
                if self.log.take().is_none() {
                    self.log = Some((vec![], 0));
                    return self.log_read();
                }
            }
            Msg::LogPage(offset) => {
                self.log_offset = offset.max(0);
                return self.log_read();
            }
        }
        vec![]
    }

    pub fn receive(&mut self, fetched: &[Fetched]) {
        for f in fetched {
            if let Fetched::Called {
                tag: FIND_TAG,
                response,
            } = f
            {
                let at = self.finding.take().unwrap_or_default();
                match response["csv_path"].as_str() {
                    Some(csv) => self.found = Some((csv.to_string(), at)),
                    None => self.find_error = Some(t("app.hooks.noRecording")),
                }
                continue;
            }
            let Fetched::Json { tag, value } = f else {
                continue;
            };
            match *tag {
                // Not over edits waiting to be saved.
                TAG if !self.dirty => {
                    let hooks: Vec<Hook> = serde_json::from_value(value.clone()).unwrap_or_default();
                    self.drafts = vec![String::new(); hooks.len()];
                    self.hooks = Some(hooks);
                }
                SUGGEST_KEYWORDS_TAG => {
                    if let Some((i, list)) = &mut self.keyword_suggestions {
                        let have: Vec<String> = self
                            .hooks
                            .as_ref()
                            .and_then(|h| h.get(*i))
                            .map(|h| h.keywords.iter().map(|k| k.to_lowercase()).collect())
                            .unwrap_or_default();
                        *list = value
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|s| !have.contains(&s["keyword"].as_str().unwrap_or("").to_lowercase()))
                            .cloned()
                            .collect();
                    }
                }
                SUGGEST_DISTANCE_TAG => {
                    if let Some(i) = self.suggesting.take() {
                        self.distance_suggestion = Some((i, value.clone()));
                    }
                }
                LOG_TAG => {
                    if let Some((rows, _)) = &mut self.log {
                        *rows = value.as_array().cloned().unwrap_or_default();
                    }
                }
                LOG_COUNT_TAG => {
                    if let Some((_, total)) = &mut self.log {
                        *total = value.as_i64().or(value["count"].as_i64()).unwrap_or(0);
                    }
                }
                _ => {}
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    /// The hooks, their text fields aside (bound to the state, so typing
    /// does not rebuild the page).
    pub hooks: Option<Vec<Hook>>,
    pub statuses: Option<Value>,
    pub dirty: bool,
    pub saved: bool,
    pub keyword_suggestions: Option<(usize, Vec<Value>)>,
    pub distance_suggestion: Option<(usize, Value)>,
    pub suggesting: Option<usize>,
    pub log: Option<(Vec<Value>, i64)>,
    pub log_offset: i64,
    pub find_error: Option<String>,
}

pub fn model(s: &State, statuses: Option<&Value>) -> Model {
    let blank = |h: &Hook| Hook {
        name: String::new(),
        command: String::new(),
        text: String::new(),
        ..h.clone()
    };
    Model {
        hooks: s.hooks.as_ref().map(|h| h.iter().map(blank).collect()),
        statuses: statuses.cloned(),
        dirty: s.dirty,
        saved: s.saved,
        keyword_suggestions: s.keyword_suggestions.clone(),
        distance_suggestion: s.distance_suggestion.clone(),
        suggesting: s.suggesting,
        log: s.log.clone(),
        log_offset: s.log_offset,
        find_error: s.find_error.clone(),
    }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Hooks(m))
}

/// A one-line field for one hook's `get`/`set` string, marking the edit.
fn field(placeholder: &str, get: fn(&mut Hook) -> &mut String, i: usize) -> El {
    let value = Binding::new(
        move |s: &Shell| {
            s.settings
                .hooks
                .hooks
                .as_ref()
                .and_then(|h| h.get(i))
                .map(|h| get(&mut h.clone()).clone())
                .unwrap_or_default()
        },
        move |s: &mut Shell, v| {
            if let Some(h) = s.settings.hooks.hooks.as_mut().and_then(|h| h.get_mut(i)) {
                *get(h) = v;
                s.settings.hooks.dirty = true;
            }
        },
    );
    widgets::roomy(text_field(placeholder, value))
}

/// When the hook named `name` last fired, as a unix time.
fn last_fired(statuses: Option<&Value>, name: &str) -> Option<i64> {
    let s = statuses?.as_array()?.iter().find(|s| s["hook"]["name"] == name)?;
    compact_to_unix(s["last_trigger"]["triggered_at_utc"].as_u64()?)
}

fn status_line(statuses: Option<&Value>, name: &str) -> Option<String> {
    let s = statuses?.as_array()?.iter().find(|s| s["hook"]["name"] == name)?;
    let last = &s["last_trigger"];
    let at = compact_to_unix(last["triggered_at_utc"].as_u64()?)?;
    let mut line = format!(
        "{} {} ({})",
        t("hooks.lastTrigger"),
        crate::format::when(at as f64),
        crate::format::ago(at as f64)
    );
    if let Some(label) = last["label_text"].as_str() {
        line.push_str(&format!(" • {label}"));
    }
    line.push_str(&format!(
        " • d={}",
        crate::format::decimal(last["distance"].as_f64().unwrap_or(0.0), 3)
    ));
    Some(line)
}

/// One hook: its name, whether it is on, when it last fired, its keywords
/// (and suggestions), its scenario, what it runs and says, how close a
/// match must be, how many recent labels it reads.
fn hook_card(shell: &Shell, m: &Model, i: usize, h: &Hook) -> El {
    let mut c = vec![
        hstack(
            widgets::Space::S,
            [
                field(&t("hooks.name"), |h| &mut h.name, i).fill_width(),
                button(t("hooks.remove"), act(msg(Msg::Remove(i)))),
            ],
        )
        .fill_width(),
        toggle_el(&t("hooks.enabled"), "", h.enabled, msg(Msg::Enabled(i, !h.enabled))),
    ];

    let saved_name = shell
        .settings
        .hooks
        .hooks
        .as_ref()
        .and_then(|hs| hs.get(i))
        .map(|h| h.name.clone())
        .unwrap_or_default();
    if let Some(line) = status_line(m.statuses.as_ref(), &saved_name) {
        let mut row = vec![small_el(line).fill_width()];
        if let Some(at) = last_fired(m.statuses.as_ref(), &saved_name) {
            row.push(button(t("hooks.openSession"), act(msg(Msg::OpenSession(at)))));
        }
        c.push(hstack(widgets::Space::S, row).fill_width());
        if let Some(e) = &m.find_error {
            c.push(warn_el(e.clone()));
        }
    }

    c.extend(keywords(m, i, h));
    c.push(setting_el(
        &t("hooks.scenarioLabel"),
        None,
        "",
        choices_el(
            SCENARIOS
                .iter()
                .map(|sc| (t(&format!("hooks.scenario.{sc}")), msg(Msg::Scenario(i, sc))))
                .collect(),
            SCENARIOS.iter().position(|sc| *sc == h.scenario),
        ),
    ));
    c.push(setting_el(
        &t("hooks.command"),
        None,
        "",
        field("focus_reset", |h| &mut h.command, i),
    ));
    c.push(setting_el(
        &t("hooks.text"),
        None,
        "",
        field(&t("hooks.text"), |h| &mut h.text, i),
    ));

    c.push(distance(m, i, h));
    c.push(setting_el(
        &t("hooks.recent"),
        None,
        "",
        number_el(h.recent_limit, &h.recent_limit.to_string(), (1, 1, 100), move |n| {
            msg(Msg::Recent(i, n))
        }),
    ));
    inset_group("", c).key(format!("hook{i}"))
}

/// A hook's keywords: those set, and one to add (with suggestions from the
/// labels).
fn keywords(m: &Model, i: usize, h: &Hook) -> Vec<El> {
    let mut c = vec![flow_el(h.keywords.iter().enumerate().map(|(k, kw)| {
        threers::ui::view::chip(
            kw.as_str(),
            tf("app.remove", &[("what", kw)]),
            act(msg(Msg::RemoveKeyword(i, k))),
        )
    }))];
    let draft = Binding::new(
        move |s: &Shell| s.settings.hooks.drafts.get(i).cloned().unwrap_or_default(),
        move |s: &mut Shell, v| {
            if let Some(d) = s.settings.hooks.drafts.get_mut(i) {
                *d = v;
            }
        },
    );
    c.push(
        hstack(
            widgets::Space::S,
            [
                text_field(t("hooks.addKeywordPlaceholder"), draft)
                    .on_submit(act(msg(Msg::AddKeyword(i))))
                    .fill_width()
                    .css("flex-basis: 160px"),
                button(t("hooks.keywordSuggestions"), act(msg(Msg::SuggestKeywords(i))))
                    .button_style(ButtonKind::Plain),
                button(t("hooks.addKeyword"), act(msg(Msg::AddKeyword(i)))),
            ],
        )
        .css("flex-wrap: wrap")
        .fill_width(),
    );
    if let Some((j, list)) = &m.keyword_suggestions
        && *j == i
    {
        if list.is_empty() {
            c.push(small_el(t("hooks.keywordSuggestionEmpty")));
        }
        c.push(flow_el(list.iter().map(|s| {
            let kw = s["keyword"].as_str().unwrap_or("").to_string();
            let source = match s["source"].as_str() {
                Some("both") => t("hooks.suggestionSourceBoth"),
                Some("embedding") => t("hooks.suggestionSourceEmbedding"),
                _ => t("hooks.suggestionSourceFuzzy"),
            };
            button(format!("{kw} · {source}"), act(msg(Msg::UseKeyword(i, kw)))).button_style(ButtonKind::Plain)
        })));
    }
    c
}

/// How close a match must be, and what the recordings suggest.
fn distance(m: &Model, i: usize, h: &Hook) -> El {
    let d = (h.distance_threshold * 100.0).round() as i64;
    let suggest = t(if m.suggesting == Some(i) {
        "hooks.suggesting"
    } else {
        "hooks.suggest"
    });
    let mut distance = vec![number_el(
        d,
        &crate::format::decimal(d as f64 / 100.0, 2),
        (1, 1, 100),
        move |n| msg(Msg::Threshold(i, n)),
    )];
    let mut buttons = vec![button(suggest, act(msg(Msg::SuggestThreshold(i))))];
    if let Some((j, sug)) = &m.distance_suggestion
        && *j == i
    {
        let f = |k: &str| crate::format::decimal(sug[k].as_f64().unwrap_or(0.0), 3);
        let n = |k: &str| sug[k].as_u64().unwrap_or(0).to_string();
        if sug["suggested"].as_f64().is_some() {
            buttons.push(
                button(t("hooks.applyThreshold"), act(msg(Msg::ApplyThreshold(i)))).button_style(ButtonKind::Primary),
            );
        }
        distance.push(hstack(widgets::Space::S, buttons));
        distance.push(note_el(
            format!(
                "{} {} · {} {} · p50 {} · {} {}",
                t("hooks.suggestThreshold"),
                f("suggested"),
                t("hooks.distMin"),
                f("eeg_min"),
                f("eeg_p50"),
                t("hooks.distMax"),
                f("eeg_max")
            ),
            Token::Accent,
        ));
        distance.push(small_el(tf(
            "hooks.suggestSamples",
            &[
                ("label_n", &n("label_n")),
                ("ref_n", &n("ref_n")),
                ("sample_n", &n("sample_n")),
            ],
        )));
        if let Some(note) = sug["note"].as_str().filter(|n| !n.is_empty()) {
            distance.push(warn_el(note.to_string()));
        }
    } else {
        distance.push(hstack(widgets::Space::S, buttons));
    }
    setting_el(
        &t("hooks.distance"),
        None,
        "",
        vstack(widgets::Space::S, distance).alignment(HorizontalAlignment::Trailing),
    )
}

pub fn view(shell: &Shell, m: &Model) -> Vec<El> {
    let mut head = vec![flow_el(std::iter::once(muted_el(t("hooks.examplesTitle"))).chain(
        examples().iter().enumerate().map(|(k, ex)| {
            let label = format!("{} · {}", ex.name, t(&format!("hooks.scenario.{}", ex.scenario)));
            button(label, act(msg(Msg::Example(k))))
        }),
    ))];
    let mut row = vec![button(t("hooks.addHook"), act(msg(Msg::Add)))];
    // There while there is something to save.
    if m.dirty {
        row.push(button(t("hooks.save"), act(msg(Msg::Save))).button_style(ButtonKind::Primary));
    }
    if m.saved {
        row.push(note_el(t("hooks.saved"), Token::Success));
    }
    head.push(hstack(widgets::Space::S, row));
    let mut els = vec![];
    match &m.hooks {
        None => head.push(widgets::loading_el()),
        Some(h) if h.is_empty() => head.push(muted_el(t("hooks.empty"))),
        Some(_) => {}
    }
    els.push(inset_group("", head));
    if let Some(hooks) = &m.hooks {
        els.extend(hooks.iter().enumerate().map(|(i, h)| hook_card(shell, m, i, h)));
    }

    // ── The log of firings ──
    let mut c = vec![];
    if let Some((rows, total)) = &m.log {
        if rows.is_empty() {
            c.push(muted_el(t("hooks.historyEmpty")));
        }
        for r in rows {
            let parse = |k: &str| serde_json::from_str::<Value>(r[k].as_str().unwrap_or("{}")).unwrap_or_default();
            let (hook, trigger) = (parse("hook_json"), parse("trigger_json"));
            let when = r["triggered_at_utc"]
                .as_u64()
                .and_then(compact_to_unix)
                .and_then(|u| crate::format::datetime(u as f64))
                .unwrap_or_default();
            let d = trigger["distance"]
                .as_f64()
                .map_or("—".into(), |d| crate::format::decimal(d, 3));
            c.push(row_el(hook["name"].as_str().unwrap_or("?"), &format!("{when} · d={d}")));
            if let Some(label) = trigger["label_text"].as_str() {
                c.push(small_el(label.to_string()));
            }
        }
        let mut pages = vec![];
        if m.log_offset > 0 {
            pages.push(button(
                t("hooks.logPrev"),
                act(msg(Msg::LogPage(m.log_offset - LOG_PAGE))),
            ));
        }
        pages.push(small_el(format!(
            "{}–{} / {total}",
            (m.log_offset + 1).min(*total),
            (m.log_offset + rows.len() as i64)
        )));
        if m.log_offset + LOG_PAGE < *total {
            pages.push(button(
                t("hooks.logNext"),
                act(msg(Msg::LogPage(m.log_offset + LOG_PAGE))),
            ));
        }
        c.push(hstack(widgets::Space::S, pages));
    }
    els.push(inset_group(
        "",
        [disclosure_group(
            t("hooks.history"),
            m.log.is_some(),
            |s: &mut Shell, _| s.perform(msg(Msg::ToggleLog)),
            c,
        )],
    ));
    els
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded() -> State {
        let mut s = State::default();
        s.receive(&[Fetched::Json {
            tag: TAG,
            value: json!([{ "name": "A", "enabled": true, "keywords": ["focus"], "scenario": "any",
                "command": "c", "text": "t", "distance_threshold": 0.1, "recent_limit": 12 }]),
        }]);
        s
    }

    #[test]
    fn keywords_are_added_once_and_saving_puts_the_whole_list() {
        let mut s = loaded();
        s.drafts[0] = " Focus ".into();
        s.update(Msg::AddKeyword(0));
        assert_eq!(
            s.hooks.as_ref().unwrap()[0].keywords,
            ["focus"],
            "already there, any case"
        );
        s.update(Msg::UseKeyword(0, "flow".into()));
        s.update(Msg::Threshold(0, 14));
        assert!(s.dirty);
        let sent = s.update(Msg::Save);
        assert!(
            matches!(&sent[..], [Request::Call { method: Method::Put, path, body, .. }]
            if path == PATH && body[0]["keywords"] == json!(["focus", "flow"]) && body[0]["distance_threshold"] == 0.14)
        );
        assert!(!s.dirty);
    }

    #[test]
    fn a_poll_does_not_overwrite_edits() {
        let mut s = loaded();
        s.update(Msg::Example(1));
        s.receive(&[Fetched::Json {
            tag: TAG,
            value: json!([]),
        }]);
        assert_eq!(s.hooks.as_ref().unwrap().len(), 2);
    }

    #[test]
    fn a_suggested_threshold_is_applied_and_known_keywords_are_not_suggested() {
        let mut s = loaded();
        s.update(Msg::SuggestThreshold(0));
        s.receive(&[Fetched::Json {
            tag: SUGGEST_DISTANCE_TAG,
            value: json!({ "suggested": 0.1234 }),
        }]);
        s.update(Msg::ApplyThreshold(0));
        assert_eq!(s.hooks.as_ref().unwrap()[0].distance_threshold, 0.12);
        s.drafts[0] = "fo".into();
        s.update(Msg::SuggestKeywords(0));
        s.receive(&[Fetched::Json {
            tag: SUGGEST_KEYWORDS_TAG,
            value: json!([{ "keyword": "Focus", "source": "fuzzy" }, { "keyword": "focused", "source": "both" }]),
        }]);
        let (_, list) = s.keyword_suggestions.as_ref().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["keyword"], "focused");
    }

    #[test]
    fn compact_timestamps_are_read() {
        assert_eq!(compact_to_unix(20261121103000), Some(1_795_257_000));
        assert_eq!(compact_to_unix(0), None);
    }

    #[test]
    fn open_session_finds_the_recording_when_the_hook_fired() {
        let mut s = loaded();
        let sent = s.update(Msg::OpenSession(1_795_257_000));
        assert!(
            matches!(&sent[..], [Request::Call { path, body, tag: Some(FIND_TAG), .. }]
            if path == "/v1/history/find-session" && body["timestampUnix"] == 1_795_257_000)
        );
        s.receive(&[Fetched::Called {
            tag: FIND_TAG,
            response: json!({ "csv_path": "/d/exg_1.csv" }),
        }]);
        assert_eq!(s.found, Some(("/d/exg_1.csv".into(), 1_795_257_000)));
        s.update(Msg::OpenSession(1));
        s.receive(&[Fetched::Called {
            tag: FIND_TAG,
            response: json!({ "csv_path": null }),
        }]);
        assert!(s.find_error.is_some());
    }
}
