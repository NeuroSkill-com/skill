// SPDX-License-Identifier: GPL-3.0-only
//! Find: search what was recorded. Three of the web page's modes —
//!
//! * **EEG**: moments whose brain activity resembles a stretch of time
//!   (the last 5 minutes … 24 hours), from the daily HNSW indices; results
//!   stream in as each day is searched (`/v1/search/eeg/stream`, read as
//!   server-sent events, see `Request::Stream`).
//! * **Text**: labels by meaning (`/v1/labels/search`, the text embedder).
//! * **Images**: screenshots by the text in them (`/v1/settings/screenshot/search-text`).
//!
//! A port of the core of src/routes/search; its interactive graph, code,
//! meetings and brain modes, the 3D views and the chat-from-results are
//! still the Tauri app's.

use serde_json::{Value, json};
use threers::ui::binding::Binding;
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::input::Input;
use threers::ui::view::{button, hstack, inset_group, search_field, text, title_bar};
use threers::ui::{NodeId, Ui};

use crate::daemon::{Fetch, Fetched, Request, StreamEvent, Streamed};
use crate::i18n::{t, tf, tp};
use crate::pages::Action;
use crate::pages::body::SIGNALS;
use crate::shell::Shell;
use crate::widgets::{self, El, Tone, act, choices_el, dot_el, flow_el, muted_el, note_el, number_el, small_el};

pub const EEG_TAG: &str = "search.eeg";
const T_STATS: &str = "search.stats";
const T_TEXT: &str = "search.text";
const T_IMAGES: &str = "search.images";
const T_BODY: &str = "search.body";
/// How far back the body's signals are searched, in minutes.
const BODY_PRESETS: [i64; 4] = [60, 1440, 10_080, 43_200];

/// The EEG presets: the last this many minutes.
/// The windows offered, in minutes.
const PRESETS: [i64; 5] = [5, 30, 60, 360, 1440];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Eeg,
    Text,
    Images,
    /// The body's signals: when one was above or below a value.
    Body,
}

#[derive(Debug, Default)]
pub struct State {
    pub mode: Mode,
    /// What is typed (Text and Images).
    pub query: String,
    /// EEG: the last this many minutes.
    pub minutes: i64,
    pub k: i64,
    pub stats: Option<Value>,
    pub searching: bool,
    /// EEG: query epochs with their neighbours, as they stream in.
    pub eeg: Vec<Value>,
    pub eeg_started: Option<Value>,
    pub eeg_error: Option<String>,
    pub text: Option<Vec<Value>>,
    pub images: Option<Vec<Value>>,
    pub body: Body,
}

/// A search of the body's signals.
#[derive(Debug, Clone, PartialEq)]
pub struct Body {
    /// Which of [`SIGNALS`].
    pub signal: usize,
    pub below: bool,
    /// In hundredths.
    pub value: i64,
    pub minutes: i64,
    pub results: Option<Vec<Value>>,
}

impl Default for Body {
    fn default() -> Self {
        Body {
            signal: 0,
            below: false,
            value: SIGNALS[0].from,
            minutes: 10_080,
            results: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Mode(Mode),
    Last(i64),
    K(i64),
    Signal(usize),
    Below(bool),
    Value(i64),
    BodyLast(i64),
    /// The recording a result is in, in History.
    Open(String, i64),
    /// Enter in the field.
    Submit,
    Search,
}

pub fn on_enter() -> Vec<Request> {
    vec![Request::get("/v1/search/stats", T_STATS)]
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

impl State {
    fn defaults(&mut self) {
        if self.minutes == 0 {
            self.minutes = 60;
        }
        if self.k == 0 {
            self.k = 5;
        }
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        self.defaults();
        match msg {
            Msg::Mode(m) => {
                self.mode = m;
                vec![]
            }
            Msg::Last(minutes) => {
                self.minutes = minutes;
                vec![]
            }
            Msg::Signal(i) => {
                if i < SIGNALS.len() && i != self.body.signal {
                    self.body = Body {
                        signal: i,
                        value: SIGNALS[i].from,
                        minutes: self.body.minutes,
                        ..Body::default()
                    };
                }
                vec![]
            }
            Msg::Below(on) => {
                self.body.below = on;
                vec![]
            }
            Msg::Value(v) => {
                let (_, least, most) = SIGNALS[self.body.signal].range;
                self.body.value = v.clamp(least, most);
                vec![]
            }
            Msg::BodyLast(minutes) => {
                self.body.minutes = minutes;
                vec![]
            }
            // (the shell's: another screen)
            Msg::Open(..) => vec![],
            Msg::K(k) => {
                self.k = k.clamp(1, 50);
                vec![]
            }
            // Words are no search of the EEG by time: they look in the labels.
            Msg::Submit => {
                if matches!(self.mode, Mode::Eeg | Mode::Body) && !self.query.trim().is_empty() {
                    self.mode = Mode::Text;
                }
                self.update(Msg::Search)
            }
            Msg::Search => {
                let query = self.query.trim().to_string();
                match self.mode {
                    Mode::Eeg => {
                        if self.searching {
                            return vec![];
                        }
                        self.searching = true;
                        self.eeg.clear();
                        self.eeg_started = None;
                        self.eeg_error = None;
                        let end = now();
                        vec![Request::Stream {
                            path: "/v1/search/eeg/stream".into(),
                            body: json!({ "startUtc": end - self.minutes * 60, "endUtc": end, "k": self.k }),
                            tag: EEG_TAG,
                        }]
                    }
                    Mode::Body => {
                        self.searching = true;
                        let end = now();
                        vec![Request::Fetch(Fetch::post(
                            "/v1/search/body",
                            json!({
                                "startUtc": end - self.body.minutes * 60,
                                "endUtc": end,
                                "signal": SIGNALS[self.body.signal].id,
                                "above": !self.body.below,
                                "value": self.body.value as f64 / 100.0,
                                "leastSecs": 5,
                            }),
                            T_BODY,
                        ))]
                    }
                    _ if query.is_empty() => vec![],
                    Mode::Text => {
                        self.searching = true;
                        vec![Request::Fetch(Fetch::post(
                            "/v1/labels/search",
                            json!({ "query": query, "k": self.k.max(10) }),
                            T_TEXT,
                        ))]
                    }
                    Mode::Images => {
                        self.searching = true;
                        vec![Request::Fetch(Fetch::post(
                            "/v1/settings/screenshot/search-text",
                            json!({ "query": query, "k": 20, "mode": "semantic" }),
                            T_IMAGES,
                        ))]
                    }
                }
            }
        }
    }

    /// One event of the EEG search stream.
    pub fn streamed(&mut self, s: &Streamed) {
        if s.tag != EEG_TAG {
            return;
        }
        match &s.event {
            StreamEvent::Data(v) => match v["kind"].as_str() {
                Some("started") => self.eeg_started = Some(v.clone()),
                Some("result") => {
                    if let Some(e) = v.get("entry").filter(|e| e.is_object()) {
                        self.eeg.push(e.clone());
                    }
                }
                Some("error") => self.eeg_error = v["error"].as_str().map(str::to_string),
                _ => {}
            },
            StreamEvent::Done => self.searching = false,
            StreamEvent::Error(e) => {
                self.searching = false;
                self.eeg_error = Some(e.clone());
            }
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched], error: Option<&str>) {
        for f in fetched {
            let Fetched::Json { tag, value } = f else { continue };
            match *tag {
                T_STATS => self.stats = Some(value.clone()),
                T_TEXT => {
                    self.searching = false;
                    // `{ results }`, or a bare list from older daemons.
                    let list = value.get("results").unwrap_or(value);
                    self.text = Some(list.as_array().cloned().unwrap_or_default());
                }
                T_BODY => {
                    self.searching = false;
                    self.body.results = Some(value["results"].as_array().cloned().unwrap_or_default());
                }
                T_IMAGES => {
                    self.searching = false;
                    self.images = Some(value.as_array().cloned().unwrap_or_default());
                }
                _ => {}
            }
        }
        if error.is_some_and(|e| e.contains("labels/search") || e.contains("search-text")) {
            self.searching = false;
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub mode: Mode,
    pub minutes: i64,
    pub k: i64,
    pub stats: Option<Value>,
    pub searching: bool,
    pub eeg: Vec<Value>,
    pub eeg_started: Option<Value>,
    pub eeg_error: Option<String>,
    pub text: Option<Vec<Value>>,
    pub body: Body,
    pub images: Option<Vec<Value>>,
}

pub fn model(s: &State) -> Model {
    Model {
        mode: s.mode,
        minutes: if s.minutes == 0 { 60 } else { s.minutes },
        k: if s.k == 0 { 5 } else { s.k },
        stats: s.stats.clone(),
        searching: s.searching,
        eeg: s.eeg.clone(),
        eeg_started: s.eeg_started.clone(),
        eeg_error: s.eeg_error.clone(),
        text: s.text.clone(),
        body: s.body.clone(),
        images: s.images.clone(),
    }
}

fn msg(m: Msg) -> Action {
    Action::Search(m)
}

/// The query box (kept across redraws); Enter searches.
pub fn frame(ui: &mut Ui, input: &mut Input<Shell>, shell: &Shell, parent: NodeId) -> NodeId {
    let query = Binding::new(
        |s: &Shell| s.search.query.clone(),
        |s: &mut Shell, q| s.search.query = q,
    );
    // Built once: the box keeps its text and caret as the results redraw.
    widgets::mount(
        ui,
        input,
        shell,
        parent,
        vec![
            title_bar(crate::pages::Route::Search.title(), "", []),
            search_field(t("search.textQueryPlaceholder"), query).on_submit(act(msg(Msg::Submit))),
        ],
    );
    widgets::vstack(ui, parent, widgets::Space::M)
}

pub fn view(m: &Model) -> Vec<El> {
    let modes = [
        (Mode::Eeg, "search.modeEeg"),
        (Mode::Text, "search.modeText"),
        (Mode::Images, "search.modeImages"),
        (Mode::Body, "app.body.title"),
    ];
    let mut head = vec![choices_el(
        modes.iter().map(|(md, k)| (t(k), msg(Msg::Mode(*md)))).collect(),
        modes.iter().position(|(md, _)| *md == m.mode),
    )];
    let go = |m: &Model| {
        let label = if m.searching {
            "search.searching"
        } else {
            "common.search"
        };
        button(t(label), act(msg(Msg::Search)))
            .button_style(ButtonKind::Primary)
            .disabled(m.searching && m.mode == Mode::Eeg)
    };
    // Only the EEG's has more to say than where to look.
    if !matches!(m.mode, Mode::Eeg | Mode::Body) {
        head.extend([threers::ui::view::spacer(), go(m)]);
    }
    let mut els = vec![hstack(widgets::Space::S, head).fill_width()];
    // What there is to search.
    if let Some(s) = m.stats.as_ref().filter(|_| m.mode != Mode::Body) {
        let n = |k: &str| s[k].as_u64().unwrap_or(0);
        els.push(muted_el(match m.mode {
            Mode::Eeg => tp("app.search.eegDays", n("eeg_days"), &[]),
            Mode::Text => tp(
                "app.search.labels",
                n("label_total"),
                &[("model", s["label_embed_model"].as_str().unwrap_or(""))],
            ),
            Mode::Body => String::new(),
            Mode::Images => tf(
                "app.search.embedded",
                &[
                    ("done", &n("screenshot_embedded").to_string()),
                    ("total", &n("screenshot_total").to_string()),
                ],
            ),
        }));
    }
    let mut bar = vec![];
    if m.mode == Mode::Eeg {
        bar.push(text(t("search.last")).foreground(Token::SecondaryText));
        bar.push(choices_el(
            PRESETS
                .iter()
                .map(|mins| (crate::format::span(*mins as u64), msg(Msg::Last(*mins))))
                .collect(),
            PRESETS.iter().position(|mins| *mins == m.minutes),
        ));
        bar.push(number_el(
            m.k,
            &format!("{} {}", m.k, t("search.kNeighbors")),
            (1, 1, 50),
            |v| msg(Msg::K(v)),
        ));
    }
    if m.mode == Mode::Eeg {
        bar.push(go(m));
        els.push(inset_group("", [flow_el(bar)]));
    }
    if m.mode == Mode::Body {
        els.push(body_bar(m, go(m)));
    }
    // Before any search, what to do.
    let hint = match m.mode {
        Mode::Eeg if m.eeg_started.is_none() && m.eeg_error.is_none() => Some("search.emptyState"),
        Mode::Text if m.text.is_none() => Some("labels.search.semanticHint"),
        Mode::Images if m.images.is_none() => Some("app.search.imagesHint"),
        Mode::Body if m.body.results.is_none() => Some("app.body.hint"),
        _ => None,
    };
    if let Some(hint) = hint.filter(|_| !m.searching) {
        let mode = modes.iter().find(|(md, _)| *md == m.mode).map_or("", |(_, k)| *k);
        els.push(nothing_el(t(mode), t(hint)));
    }
    els.extend(match m.mode {
        Mode::Eeg => eeg_results(m),
        Mode::Text => text_results(m.text.as_deref()),
        Mode::Images => image_results(m.images.as_deref()),
        Mode::Body => body_results(&m.body),
    });
    els
}

/// Which signal, above or below what, and since when.
fn body_bar(m: &Model, go: El) -> El {
    let b = &m.body;
    let sig = &SIGNALS[b.signal];
    let names = SIGNALS.iter().map(crate::pages::body::Signal::name).collect();
    let which = threers::ui::view::picker_menu(t("app.body.signal"), names, Some(b.signal), |s: &mut Shell, i| {
        s.perform(msg(Msg::Signal(i)));
    });
    let side = choices_el(
        vec![
            (t("app.body.above"), msg(Msg::Below(false))),
            (t("app.body.below"), msg(Msg::Below(true))),
        ],
        Some(usize::from(b.below)),
    );
    let value = number_el(b.value, &sig.shown(b.value as f64 / 100.0), sig.range, |v| {
        msg(Msg::Value(v))
    });
    let since = choices_el(
        BODY_PRESETS
            .iter()
            .map(|mins| {
                let label = match mins / 1440 {
                    0 => crate::format::span(*mins as u64),
                    days => tp("app.body.days", days as u64, &[]),
                };
                (label, msg(Msg::BodyLast(*mins)))
            })
            .collect(),
        BODY_PRESETS.iter().position(|p| *p == b.minutes),
    );
    inset_group(
        "",
        [
            flow_el([which, side, value]),
            flow_el([text(t("search.last")).foreground(Token::SecondaryText), since, go]),
        ],
    )
}

/// The stretches found: when, how long, the mean and how far it went.
fn body_results(b: &Body) -> Vec<El> {
    let Some(found) = &b.results else { return vec![] };
    if found.is_empty() {
        return vec![nothing_el(t("app.body.none"), t("app.body.noneHint"))];
    }
    let sig = &SIGNALS[b.signal];
    let rows = found.iter().map(|r| {
        let n = |k: &str| r[k].as_f64().unwrap_or(0.0);
        let path = r["csv_path"].as_str().unwrap_or("").to_string();
        hstack(
            widgets::Space::M,
            [
                text(crate::format::when(n("start"))).css("width: 170px; flex-shrink: 0"),
                small_el(crate::format::elapsed((n("end") - n("start")).max(0.0) as u64))
                    .css("width: 70px; flex-shrink: 0"),
                text(sig.shown(n("peak"))).bold(),
                small_el(tf("app.body.mean", &[("v", &sig.shown(n("mean")))])).fill_width(),
                button(t("hooks.openSession"), act(msg(Msg::Open(path, n("start") as i64)))),
            ],
        )
        .css("flex-wrap: wrap; row-gap: 4px")
        .fill_width()
        .as_row()
    });
    vec![inset_group(tp("app.body.found", found.len() as u64, &[]), rows)]
}

/// A result's similarity, in the accent, a fixed width so the rows line up.
fn similarity(pct: f64) -> El {
    text(format!("{pct:.0}%"))
        .bold()
        .modify(widgets::accent_text)
        .css("width: 44px; flex-shrink: 0")
}

fn eeg_results(m: &Model) -> Vec<El> {
    let mut out = vec![];
    if let Some(e) = &m.eeg_error {
        out.push(widgets::error_el(e.as_str()));
    }
    let Some(started) = &m.eeg_started else { return out };
    let queries = started["query_count"].as_u64().unwrap_or(0);
    let days = started["searched_days"].as_array().map_or(0, |d| d.len());
    if queries == 0 && !m.searching {
        let end = now();
        out.push(nothing_el(
            tf(
                "search.noResults",
                &[
                    ("start", &crate::format::when((end - m.minutes * 60) as f64)),
                    ("end", &crate::format::when(end as f64)),
                ],
            ),
            "",
        ));
        return out;
    }
    out.push(muted_el(tf(
        "search.querySummary",
        &[
            ("queries", &queries.to_string()),
            ("k", &m.k.to_string()),
            ("days", &days.to_string()),
        ],
    )));
    for entry in &m.eeg {
        let at = entry["timestamp_unix"].as_i64().unwrap_or(0);
        let mut card = vec![text(format!("{} {}", t("search.query"), crate::format::when(at as f64))).bold()];
        for n in entry["neighbors"].as_array().into_iter().flatten() {
            let d = n["distance"].as_f64().unwrap_or(1.0);
            let tone = if d < 0.1 {
                Tone::Good
            } else if d < 0.3 {
                Tone::Warn
            } else {
                Tone::Idle
            };
            let labels: Vec<&str> = n["labels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l["text"].as_str())
                .collect();
            card.push(hstack(
                widgets::Space::M,
                [
                    dot_el(tone),
                    text(crate::format::when(n["timestamp_unix"].as_f64().unwrap_or(0.0)))
                        .css("width: 170px; flex-shrink: 0"),
                    small_el(crate::format::decimal(d, 3)).css("width: 60px; flex-shrink: 0"),
                    note_el(labels.join(", "), Token::Text)
                        .modify(widgets::accent_text)
                        .fill_width(),
                    small_el(n["device_name"].as_str().unwrap_or("")),
                ],
            ));
        }
        out.push(inset_group("", card));
    }
    out
}

/// Nothing found (`title`), and `hint` why or what then.
fn nothing_el(title: impl Into<String>, hint: impl Into<String>) -> El {
    inset_group(
        "",
        [widgets::empty_el(
            r#"<circle cx="11" cy="11" r="7"/><path d="M21 21l-4.3-4.3"/>"#,
            title,
            hint,
        )],
    )
}

fn text_results(results: Option<&[Value]>) -> Vec<El> {
    let Some(results) = results else { return vec![] };
    if results.is_empty() {
        return vec![nothing_el(t("search.textNoResults"), t("search.textNoResultsHint"))];
    }
    let mut out = vec![muted_el(format!("{} {}", results.len(), t("search.textResultsCount")))];
    out.extend(results.iter().map(|r| {
        // Cosine distance → how alike, as the web page shows it.
        let pct = (1.0 - r["distance"].as_f64().unwrap_or(1.0)).clamp(0.0, 1.0) * 100.0;
        let mut card = vec![
            hstack(
                widgets::Space::M,
                [
                    similarity(pct),
                    text(r["text"].as_str().unwrap_or("")).wraps().fill_width(),
                    small_el(crate::format::when(r["eeg_start"].as_f64().unwrap_or(0.0))),
                ],
            )
            .fill_width(),
        ];
        if let Some(c) = r["context"].as_str().filter(|c| !c.is_empty()) {
            card.push(muted_el(c));
        }
        inset_group("", card)
    }));
    out
}

fn image_results(results: Option<&[Value]>) -> Vec<El> {
    let Some(results) = results else { return vec![] };
    if results.is_empty() {
        return vec![nothing_el(t("search.textNoResults"), "")];
    }
    results
        .iter()
        .map(|r| {
            let mut card = vec![
                hstack(
                    widgets::Space::M,
                    [
                        similarity(r["similarity"].as_f64().unwrap_or(0.0) * 100.0),
                        text(r["app_name"].as_str().unwrap_or("")).bold(),
                        text(r["window_title"].as_str().unwrap_or(""))
                            .foreground(Token::SecondaryText)
                            .fill_width(),
                        small_el(crate::format::when(r["unix_ts"].as_f64().unwrap_or(0.0))),
                    ],
                )
                .fill_width(),
            ];
            let ocr: String = r["ocr_text"].as_str().unwrap_or("").chars().take(240).collect();
            if !ocr.trim().is_empty() {
                card.push(small_el(ocr));
            }
            inset_group("", card)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(v: Value) -> Streamed {
        Streamed {
            tag: EEG_TAG,
            event: StreamEvent::Data(v),
        }
    }

    #[test]
    fn eeg_results_stream_in_for_the_chosen_stretch() {
        let mut s = State::default();
        s.update(Msg::Last(5));
        let sent = s.update(Msg::Search);
        let [Request::Stream { body, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(
            body["endUtc"].as_i64().unwrap() - body["startUtc"].as_i64().unwrap(),
            300
        );
        assert_eq!(body["k"], 5);
        assert!(s.update(Msg::Search).is_empty(), "one search at a time");
        s.streamed(&event(
            json!({ "kind": "started", "query_count": 2, "searched_days": ["20261121"] }),
        ));
        s.streamed(&event(
            json!({ "kind": "result", "entry": { "timestamp_unix": 1, "neighbors": [] } }),
        ));
        s.streamed(&event(
            json!({ "kind": "result", "entry": { "timestamp_unix": 2, "neighbors": [] } }),
        ));
        s.streamed(&Streamed {
            tag: EEG_TAG,
            event: StreamEvent::Done,
        });
        assert_eq!(s.eeg.len(), 2);
        assert!(!s.searching);
    }

    #[test]
    fn words_typed_on_the_eeg_search_look_in_the_labels() {
        let mut s = State {
            query: "focus".into(),
            ..State::default()
        };
        let sent = s.update(Msg::Submit);
        assert!(matches!(&sent[..], [Request::Fetch(_)]), "{sent:?}");
        assert_eq!(s.mode, Mode::Text);
        let mut s = State::default();
        assert!(matches!(&s.update(Msg::Submit)[..], [Request::Stream { .. }]));
    }

    #[test]
    fn text_search_reads_the_results_wrapper() {
        let mut s = State {
            mode: Mode::Text,
            ..State::default()
        };
        assert!(s.update(Msg::Search).is_empty(), "nothing typed");
        s.query = "focus".into();
        assert_eq!(s.update(Msg::Search).len(), 1);
        s.receive(
            &[Fetched::Json {
                tag: T_TEXT,
                value: json!({ "results": [{ "text": "deep focus", "distance": 0.25 }] }),
            }],
            None,
        );
        assert_eq!(s.text.as_ref().unwrap().len(), 1);
        assert!(!s.searching);
    }
}
