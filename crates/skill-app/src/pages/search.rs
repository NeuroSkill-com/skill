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
const T_MODEL: &str = "search.model";
const T_UMAP: &str = "search.umap";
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
    /// The EEG model's status (`/v1/models/status`): without its weights
    /// nothing is embedded, so an EEG search can find nothing.
    pub model_status: Option<Value>,
    pub searching: bool,
    /// EEG: query epochs with their neighbours, as they stream in.
    pub eeg: Vec<Value>,
    pub eeg_started: Option<Value>,
    pub eeg_error: Option<String>,
    /// The stretch the EEG search was of (unix seconds).
    pub eeg_window: Option<(i64, i64)>,
    /// It and the moments found, laid out by UMAP (asked for once the search
    /// is done); `umap_pending` while that runs.
    pub umap: Option<std::sync::Arc<crate::pages::umap::Layout>>,
    pub umap_pending: bool,
    /// From where the layout is seen (turned in place).
    pub angle: crate::pages::compare::Angle,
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
    vec![
        Request::get("/v1/search/stats", T_STATS),
        Request::get("/v1/models/status", T_MODEL),
    ]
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
                        self.umap = None;
                        self.umap_pending = false;
                        let end = now();
                        self.eeg_window = Some((end - self.minutes * 60, end));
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
                            // One row per text: auto-labels repeat a few texts hundreds of times.
                            json!({ "query": query, "k": self.k.max(10), "distinct": true }),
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

    /// One event of the EEG search stream; once it is done, the UMAP layout
    /// of the stretch and what was found.
    pub fn streamed(&mut self, s: &Streamed) -> Vec<Request> {
        if s.tag != EEG_TAG {
            return vec![];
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
            StreamEvent::Done => {
                self.searching = false;
                return self.ask_umap();
            }
            StreamEvent::Error(e) => {
                self.searching = false;
                self.eeg_error = Some(e.clone());
            }
        }
        vec![]
    }

    /// The searched stretch (A) beside the span of the moments found (B).
    fn ask_umap(&mut self) -> Vec<Request> {
        let Some(window) = self.eeg_window else { return vec![] };
        let found: Vec<i64> = self
            .eeg
            .iter()
            .flat_map(|e| e["neighbors"].as_array().cloned().unwrap_or_default())
            .filter_map(|n| n["timestamp_unix"].as_i64())
            .collect();
        let (Some(&lo), Some(&hi)) = (found.iter().min(), found.iter().max()) else {
            return vec![];
        };
        self.umap_pending = true;
        // (an epoch's moment is its start: take in the whole of the last one)
        vec![crate::pages::umap::request(window, (lo, hi + 5), T_UMAP)]
    }

    pub fn receive(&mut self, fetched: &[Fetched], error: Option<&str>) {
        for f in fetched {
            let Fetched::Json { tag, value } = f else { continue };
            match *tag {
                T_STATS => self.stats = Some(value.clone()),
                T_MODEL => self.model_status = Some(value.clone()),
                T_UMAP => {
                    self.umap_pending = false;
                    self.umap = crate::pages::umap::read(value).map(std::sync::Arc::new);
                }
                T_TEXT => {
                    self.searching = false;
                    // `{ results }`, or a bare list from older daemons.
                    let list = value.get("results").unwrap_or(value);
                    self.text = Some(one_per_text(list.as_array().cloned().unwrap_or_default()));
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
        if error.is_some_and(|e| e.contains(crate::pages::umap::PATH)) {
            self.umap_pending = false;
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub mode: Mode,
    pub minutes: i64,
    pub k: i64,
    pub stats: Option<Value>,
    pub model_status: Option<Value>,
    pub searching: bool,
    pub eeg: Vec<Value>,
    pub eeg_started: Option<Value>,
    pub eeg_error: Option<String>,
    pub umap: Option<std::sync::Arc<crate::pages::umap::Layout>>,
    pub umap_pending: bool,
    pub angle: crate::pages::compare::Angle,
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
        model_status: s.model_status.clone(),
        searching: s.searching,
        eeg: s.eeg.clone(),
        eeg_started: s.eeg_started.clone(),
        eeg_error: s.eeg_error.clone(),
        umap: s.umap.clone(),
        umap_pending: s.umap_pending,
        angle: s.angle.clone(),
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
    // No EEG model, no embeddings: say so before (and instead of) "nothing found".
    if m.mode == Mode::Eeg && eeg_model_missing(m) {
        els.push(no_eeg_model_el());
        return els;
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

/// One row per text (nearest first), with `count` and `last_at` as the
/// daemon's `distinct` gives them; a daemon from before that sends repeats.
fn one_per_text(hits: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    for h in hits {
        let key = h["text"].as_str().unwrap_or("").trim().to_lowercase();
        let n = h["count"].as_u64().unwrap_or(1);
        let at = h["last_at"].as_i64().or(h["created_at"].as_i64()).unwrap_or(0);
        match out
            .iter_mut()
            .find(|o| o["text"].as_str().unwrap_or("").trim().to_lowercase() == key)
        {
            Some(o) => {
                o["count"] = (o["count"].as_u64().unwrap_or(1) + n).into();
                if at > o["last_at"].as_i64().unwrap_or(0) {
                    o["last_at"] = at.into();
                }
            }
            None => {
                let mut h = h;
                h["count"] = n.into();
                h["last_at"] = at.into();
                out.push(h);
            }
        }
    }
    out
}

/// The EEG model has no weights and none are coming: nothing gets embedded.
fn eeg_model_missing(m: &Model) -> bool {
    m.model_status.as_ref().is_some_and(|s| {
        let on = |k: &str| s[k].as_bool() == Some(true);
        !on("weights_found") && !on("encoder_loaded") && !on("downloading_weights")
    })
}

/// Why an EEG search finds nothing, and where to fix it.
fn no_eeg_model_el() -> El {
    use crate::pages::settings::{Msg as SettingsMsg, Tab};
    inset_group(
        "",
        [
            widgets::empty_el(
                r#"<circle cx="11" cy="11" r="7"/><path d="M21 21l-4.3-4.3"/>"#,
                t("app.search.noEegModel"),
                t("app.search.noEegModelHint"),
            ),
            hstack(
                widgets::Space::S,
                [button(t("app.search.eegModelSettings"), |s: &mut Shell| {
                    s.settings_msg(SettingsMsg::Tab(Tab::Exg));
                    s.navigate(crate::pages::Route::Settings);
                })
                .button_style(ButtonKind::Primary)],
            ),
        ],
    )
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
    out.extend(umap_el(m));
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

/// The stretch searched and the moments found, laid out by UMAP.
fn umap_el(m: &Model) -> Option<El> {
    use crate::pages::umap;
    let title = t("app.umap.title");
    if m.umap_pending {
        return Some(inset_group(title, [muted_el(t("app.umap.computing"))]));
    }
    let l = m.umap.as_ref()?;
    if l.is_empty() {
        let why = l.reason.as_deref().map(umap::why)?;
        return Some(inset_group(title, [muted_el(why)]));
    }
    let names = (t("app.umap.searched"), t("app.umap.found"));
    Some(inset_group(
        title.clone(),
        umap::view(title, l, names, m.angle.0.clone()),
    ))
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
    let mut out = vec![muted_el(tp("app.search.results", results.len() as u64, &[]))];
    out.extend(results.iter().map(|r| {
        // Cosine distance → how alike, as the web page shows it.
        let pct = (1.0 - r["distance"].as_f64().unwrap_or(1.0)).clamp(0.0, 1.0) * 100.0;
        // A text labelled many times: how often, and the latest.
        let count = r["count"].as_u64().unwrap_or(1);
        let at = if count > 1 { r["last_at"].as_f64() } else { None };
        let at = at.or(r["eeg_start"].as_f64()).unwrap_or(0.0);
        let mut row = vec![
            similarity(pct),
            text(r["text"].as_str().unwrap_or("")).wraps().fill_width(),
        ];
        if count > 1 {
            row.push(small_el(format!("×{count}")));
        }
        row.push(small_el(crate::format::when(at)));
        let mut card = vec![hstack(widgets::Space::M, row).fill_width()];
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

    /// A finished search with moments found asks for the stretch and them
    /// laid out by UMAP; nothing found, nothing asked.
    #[test]
    fn a_finished_eeg_search_asks_for_its_layout() {
        let mut s = State::default();
        s.update(Msg::Search);
        let (start, end) = s.eeg_window.unwrap();
        s.streamed(&event(
            json!({ "kind": "result", "entry": { "timestamp_unix": end, "neighbors": [
            { "timestamp_unix": 1000 }, { "timestamp_unix": 4000 },
        ] } }),
        ));
        let sent = s.streamed(&Streamed {
            tag: EEG_TAG,
            event: StreamEvent::Done,
        });
        let [Request::Fetch(f)] = &sent[..] else {
            panic!("{sent:?}")
        };
        let asked = format!("{f:?}");
        for want in [start.to_string(), end.to_string(), "1000".into(), "4005".into()] {
            assert!(asked.contains(&want), "{want} in {asked}");
        }
        assert!(s.umap_pending);

        let mut s = State::default();
        s.update(Msg::Search);
        assert!(
            s.streamed(&Streamed {
                tag: EEG_TAG,
                event: StreamEvent::Done
            })
            .is_empty()
        );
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

    /// Without the EEG model's weights the EEG mode says why it can find
    /// nothing; with them (or on their way) it does not.
    #[test]
    fn no_eeg_model_is_said_instead_of_nothing_found() {
        let mut s = State::default();
        let status = |found: bool, downloading: bool| Fetched::Json {
            tag: T_MODEL,
            value: json!({ "weights_found": found, "encoder_loaded": false, "downloading_weights": downloading }),
        };
        s.receive(&[status(false, false)], None);
        assert!(eeg_model_missing(&model(&s)));
        s.receive(&[status(false, true)], None);
        assert!(!eeg_model_missing(&model(&s)));
        s.receive(&[status(true, false)], None);
        assert!(!eeg_model_missing(&model(&s)));
        // (text search is not concerned)
        s.receive(&[status(false, false)], None);
        s.mode = Mode::Text;
        assert!(!view(&model(&s)).is_empty());
    }

    #[test]
    fn text_search_asks_for_one_row_per_text() {
        let mut s = State {
            mode: Mode::Text,
            query: "focus".into(),
            ..State::default()
        };
        let sent = s.update(Msg::Search);
        let [Request::Fetch(f)] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert!(format!("{f:?}").contains("distinct"), "{f:?}");
        // A daemon that repeats texts anyway: one row each, counted.
        s.receive(
            &[Fetched::Json {
                tag: T_TEXT,
                value: json!({ "results": [
                    { "text": "file saved", "distance": 0.1, "created_at": 5 },
                    { "text": "editing rust", "distance": 0.2, "created_at": 9 },
                    { "text": "File saved", "distance": 0.3, "created_at": 7 },
                ] }),
            }],
            None,
        );
        let rows = s.text.as_ref().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            (rows[0]["count"].as_u64(), rows[0]["last_at"].as_i64()),
            (Some(2), Some(7))
        );
    }
}
