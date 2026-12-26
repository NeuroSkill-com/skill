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
use threers::ui::{NodeId, Role, Semantics, Ui};

use crate::daemon::{Fetch, Fetched, Request, StreamEvent, Streamed};
use crate::i18n::{t, tf, tp};
use crate::pages::Action;
use crate::pages::body::SIGNALS;
use crate::shell::Shell;
use crate::widgets::{self, El, Tone, act, choices_el, dot_el, flow_el, muted_el, note_el, number_el, small_el};

pub const EEG_TAG: &str = "search.eeg";
/// The most query epochs shown, the closest.
const SHOWN: usize = 30;
const T_STATS: &str = "search.stats";
const T_TEXT: &str = "search.text";
const T_IMAGES: &str = "search.images";
const T_BODY: &str = "search.body";
const T_MODEL: &str = "search.model";
const T_UMAP: &str = "search.umap";
const T_RECORDINGS: &str = "search.recordings";
/// The map of everything searched (`/v1/analysis/umap-all/stream`).
pub const MAP_TAG: &str = "search.map";
/// A screenshot's thumbnail for the map's hover card.
const T_THUMB: &str = "search.thumb";
/// The map's kinds, in the order they stand (left to right).
const MAP_KINDS: [&str; 4] = ["text", "images", "body", "eeg"];
/// The windows offered, in minutes: the last this many (every kind of
/// search looks in the same one).
const PRESETS: [i64; 6] = [5, 30, 60, 360, 1440, 10_080];
/// `minutes` meaning the newest recording, not the last minutes.
const LAST_RECORDING: i64 = -1;

#[derive(Debug, Default)]
pub struct State {
    /// What is typed: labels and screenshots are searched by its meaning.
    pub query: String,
    /// EEG: the last this many minutes (or [`LAST_RECORDING`]).
    pub minutes: i64,
    /// A window was picked by hand (so it is not changed for the user).
    pub picked: bool,
    pub k: i64,
    pub stats: Option<Value>,
    /// The EEG model's status (`/v1/models/status`): without its weights
    /// nothing is embedded, so an EEG search can find nothing.
    pub model_status: Option<Value>,
    pub searching: bool,
    /// EEG: the query epochs whose neighbours are closest, best first (at
    /// most [`SHOWN`]: a long stretch streams hundreds).
    pub eeg: Vec<Value>,
    /// How many query epochs have come, and the span of all neighbours found.
    pub eeg_done: usize,
    pub eeg_found: Option<(i64, i64)>,
    pub eeg_started: Option<Value>,
    pub eeg_error: Option<String>,
    /// The stretch the EEG search was of (unix seconds).
    pub eeg_window: Option<(i64, i64)>,
    /// The newest recording (start, end), to offer when a stretch has none.
    pub last_recording: Option<(i64, i64)>,
    /// It and the moments found, laid out by UMAP (asked for once the search
    /// is done); `umap_pending` while that runs.
    pub umap: Option<std::sync::Arc<crate::pages::umap::Layout>>,
    pub umap_pending: bool,
    /// From where the layout is seen (turned in place).
    pub angle: crate::pages::compare::Angle,
    pub text: Option<Vec<Value>>,
    pub images: Option<Vec<Value>>,
    pub body: Body,
    /// Every moment the EEG search found, by its 10 s (the bucket of its
    /// unix time / 10): how many searched moments found it, and its best.
    pub moments: std::collections::HashMap<i64, Moment>,
    /// The recordings (start, end, file), to open a moment in History.
    pub recordings: Vec<(i64, i64, String)>,
    /// Each moment searched, as the engine sent them (else only the moments
    /// found, ranked).
    pub show_each: bool,
    /// When the words were last typed (searched a moment after).
    pub typed_at: Option<std::time::Instant>,
    /// The words last searched.
    pub searched_words: String,
    /// The map: each kind's points as laid out (x, y, z, found), or why
    /// it has none; which search it is of, and whether it is coming.
    pub map: std::collections::HashMap<String, MapCloud>,
    pub map_of: Option<String>,
    pub map_pending: bool,
    pub map_angle: crate::pages::compare::Angle,
    /// The map's edges (see [`links`]), and whether they are hidden.
    pub map_links: Vec<Link>,
    pub hide_links: bool,
    /// The point the pointer is over (kind, point), and a screenshot's
    /// thumbnail (its file, the picture once read).
    pub hover: Option<(&'static str, usize)>,
    pub thumb: Option<(String, Option<threers::ui::image::ImageRef>)>,
    /// The map coloured by EEG cluster, not by kind.
    pub by_cluster: bool,
    /// Labels, screenshots, the body: asked for, not yet answered.
    pub text_pending: bool,
    pub images_pending: bool,
    pub body_pending: bool,
}

/// A moment the brain was like the stretch searched in.
#[derive(Debug, Clone, PartialEq)]
pub struct Moment {
    /// Its closest epoch (unix seconds) and how close (cosine distance).
    pub at: i64,
    pub distance: f64,
    /// How many of the searched moments found it.
    pub hits: u32,
    pub labels: Vec<String>,
    pub device: String,
}

/// One kind's cloud on the map.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MapCloud {
    pub points: Vec<([f32; 3], bool)>,
    /// Each point's time (from, to: unix seconds; a label's its stretch).
    pub times: Vec<(f64, f64)>,
    /// Laid out in the one space every kind shares (aligned to the EEG by
    /// `pairs` moments; the EEG's own: none), not on its own.
    pub shared: bool,
    pub pairs: Option<u64>,
    /// Each point's label (a label's text, a screenshot's app and window),
    /// file (a screenshot's, for its thumbnail) and EEG cluster.
    pub labels: Vec<String>,
    pub files: Vec<String>,
    pub clusters: Vec<Option<usize>>,
    /// Why it has none (`too_few`, an error).
    pub reason: Option<String>,
}

/// An edge on the map: (kind, point) to (kind, point), and whether it joins
/// the same moment in two kinds (else a searched moment to one it found).
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub from: (&'static str, usize),
    pub to: (&'static str, usize),
    pub aligned: bool,
}

/// Points this close in time (seconds) are the same moment.
const SAME_TIME: f64 = 5.0;

/// The most edges drawn (the found points' first).
const MOST_LINKS: usize = 600;

/// The map's edges: every found point to the point of each other kind at
/// the same moment (a label's stretch holds the moments it covers), then a
/// few of the rest, so the kinds are seen lined up; and in the brain's
/// cloud, each moment searched to the moments it found. The kinds' spaces
/// are their own, so time is what joins them.
fn links(map: &std::collections::HashMap<String, MapCloud>, eeg: &[Value]) -> Vec<Link> {
    let mut out = vec![];
    let kinds: Vec<(&'static str, &MapCloud)> = MAP_KINDS
        .iter()
        .filter_map(|k| map.get(*k).filter(|c| !c.points.is_empty()).map(|c| (*k, c)))
        .collect();
    // How far apart in time two points are (0 within a stretch).
    let gap = |a: (f64, f64), b: (f64, f64)| {
        if a.0.is_nan() || b.0.is_nan() {
            return f64::INFINITY;
        }
        (a.0 - b.1).max(b.0 - a.1).max(0.0)
    };
    // The point of `c` nearest in time to `t`, if the same moment.
    let nearest = |c: &MapCloud, t: (f64, f64)| {
        c.times
            .iter()
            .enumerate()
            .map(|(i, u)| (i, gap(t, *u)))
            .filter(|(_, g)| *g <= SAME_TIME)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    };
    // Found points first, then every tenth of the rest.
    for found in [true, false] {
        for (a, ca) in &kinds {
            for (i, ((_, hit), t)) in ca.points.iter().zip(&ca.times).enumerate() {
                if *hit != found || (!found && i % 10 != 0) {
                    continue;
                }
                for (b, cb) in &kinds {
                    if a == b {
                        continue;
                    }
                    if let Some(j) = nearest(cb, *t) {
                        out.push(Link {
                            from: (*a, i),
                            to: (*b, j),
                            aligned: true,
                        });
                        if out.len() >= MOST_LINKS {
                            return out;
                        }
                    }
                }
            }
        }
    }
    // In the brain's cloud: a moment searched to those it found.
    if let Some((_, c)) = kinds.iter().find(|(k, _)| *k == "eeg") {
        for e in eeg {
            let Some(q) = e["timestamp_unix"].as_f64() else {
                continue;
            };
            let Some(i) = nearest(c, (q, q)) else { continue };
            for n in e["neighbors"].as_array().into_iter().flatten() {
                let Some(t) = n["timestamp_unix"].as_f64() else {
                    continue;
                };
                if let Some(j) = nearest(c, (t, t)).filter(|j| *j != i) {
                    out.push(Link {
                        from: ("eeg", i),
                        to: ("eeg", j),
                        aligned: false,
                    });
                    if out.len() >= MOST_LINKS {
                        return out;
                    }
                }
            }
        }
    }
    out
}

/// How long the words wait, once typed, to be searched.
const TYPING: std::time::Duration = std::time::Duration::from_millis(450);

/// How many moments found are shown, the best first.
const MOMENTS: usize = 12;

/// A search of the body's signals.
#[derive(Debug, Clone, PartialEq)]
pub struct Body {
    /// Which of [`SIGNALS`].
    pub signal: usize,
    pub below: bool,
    /// In hundredths.
    pub value: i64,
    pub results: Option<Vec<Value>>,
}

impl Default for Body {
    fn default() -> Self {
        Body {
            signal: 0,
            below: false,
            value: SIGNALS[0].from,
            results: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Last(i64),
    K(i64),
    Signal(usize),
    Below(bool),
    Value(i64),
    /// The recording a result is in, in History.
    Open(String, i64),
    /// Enter in the field.
    Submit,
    /// An EEG search of this stretch (unix seconds): the last recording's.
    SearchRange(i64, i64),
    /// Show (or not) each moment searched, not only those found.
    ToggleEach,
    /// Show (or not) the map's edges.
    ToggleLinks,
    /// The pointer moved onto a point of the map (kind, point), or off.
    Hover(Option<(&'static str, usize)>),
    /// Colour the map by EEG cluster, or by kind.
    ToggleClusters,
    Search,
}

pub fn on_enter() -> Vec<Request> {
    vec![
        Request::get("/v1/search/stats", T_STATS),
        Request::get("/v1/models/status", T_MODEL),
        Request::get("/v1/history/sessions", T_RECORDINGS),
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
            Msg::Last(minutes) => {
                self.minutes = minutes;
                self.picked = true;
                vec![]
            }
            // The body's condition changed: searched again, if it was.
            Msg::Signal(i) => {
                if i < SIGNALS.len() && i != self.body.signal {
                    self.body = Body {
                        signal: i,
                        value: SIGNALS[i].from,
                        ..Body::default()
                    };
                }
                self.body_again()
            }
            Msg::Below(on) => {
                self.body.below = on;
                self.body_again()
            }
            Msg::Value(v) => {
                let (_, least, most) = SIGNALS[self.body.signal].range;
                self.body.value = v.clamp(least, most);
                self.body_again()
            }
            // (the shell's: another screen)
            Msg::Open(..) => vec![],
            Msg::K(k) => {
                self.k = k.clamp(1, 50);
                vec![]
            }
            Msg::SearchRange(start, end) => {
                if self.searching {
                    return vec![];
                }
                self.eeg_search(start, end)
            }
            Msg::Submit | Msg::Search => self.search_all(),
            Msg::ToggleEach => {
                self.show_each = !self.show_each;
                vec![]
            }
            Msg::ToggleLinks => {
                self.hide_links = !self.hide_links;
                vec![]
            }
            Msg::ToggleClusters => {
                self.by_cluster = !self.by_cluster;
                vec![]
            }
            Msg::Hover(at) => {
                if at == self.hover {
                    return vec![];
                }
                self.hover = at;
                // A screenshot: its thumbnail, once.
                let file = at
                    .and_then(|(k, i)| self.map.get(k).and_then(|c| c.files.get(i)).cloned())
                    .filter(|f| !f.is_empty());
                match file {
                    Some(f) if self.thumb.as_ref().is_none_or(|(had, _)| *had != f) => {
                        self.thumb = Some((f.clone(), None));
                        vec![Request::Fetch(Fetch::post(
                            "/v1/analysis/map-thumb",
                            json!({ "file": f }),
                            T_THUMB,
                        ))]
                    }
                    _ => vec![],
                }
            }
        }
    }

    /// The stretch searched (unix seconds): the last minutes chosen, or
    /// the newest recording.
    fn window(&self) -> (i64, i64) {
        let end = now();
        match self.last_recording {
            Some(r) if self.minutes == LAST_RECORDING => r,
            _ => (end - self.minutes.max(1) * 60, end),
        }
    }

    /// Every kind at once, over the same stretch: the brain's moments like
    /// it and the body's, and (words typed) the labels and screenshots
    /// meaning them.
    fn search_all(&mut self) -> Vec<Request> {
        let (from, to) = self.window();
        let mut out = vec![];
        if !self.searching {
            out.extend(self.eeg_search(from, to));
        }
        out.extend(self.body_search(from, to));
        out.extend(self.words_search());
        out
    }

    /// The words typed changed: searched a moment after the last key.
    pub fn query_changed(&mut self) {
        self.typed_at = Some(std::time::Instant::now());
    }

    /// When the words typed fall due to be searched.
    pub fn deadline(&self) -> Option<std::time::Instant> {
        self.typed_at.map(|t| t + TYPING)
    }

    /// The words searched, once typing has paused (only the labels and
    /// screenshots: the brain's search is by time, and runs on Search).
    pub fn tick(&mut self, now: std::time::Instant) -> Vec<Request> {
        match self.deadline() {
            Some(due) if now >= due => {
                self.typed_at = None;
                if self.query.trim() == self.searched_words {
                    return vec![];
                }
                self.words_search()
            }
            _ => vec![],
        }
    }

    /// The labels and screenshots meaning the words typed (none typed:
    /// those sections go).
    fn words_search(&mut self) -> Vec<Request> {
        let mut out = vec![];
        let query = self.query.trim().to_string();
        self.searched_words = query.clone();
        if query.is_empty() {
            (self.text, self.images) = (None, None);
            (self.text_pending, self.images_pending) = (false, false);
        } else {
            self.text_pending = true;
            out.push(Request::Fetch(Fetch::post(
                "/v1/labels/search",
                // One row per text: auto-labels repeat a few texts hundreds of times.
                json!({ "query": query, "k": self.k.max(10), "distinct": true }),
                T_TEXT,
            )));
            // (screenshots only when some are embedded: else nothing to find)
            let screenshots = self
                .stats
                .as_ref()
                .is_none_or(|s| s["screenshot_embedded"].as_u64() > Some(0));
            if screenshots {
                self.images_pending = true;
                out.push(Request::Fetch(Fetch::post(
                    "/v1/settings/screenshot/search-text",
                    json!({ "query": query, "k": 20, "mode": "semantic" }),
                    T_IMAGES,
                )));
            } else {
                self.images = None;
            }
        }
        out
    }

    fn eeg_search(&mut self, from: i64, to: i64) -> Vec<Request> {
        self.searching = true;
        self.eeg.clear();
        self.eeg_done = 0;
        self.eeg_found = None;
        self.moments.clear();
        self.eeg_started = None;
        self.eeg_error = None;
        self.umap = None;
        self.umap_pending = false;
        self.eeg_window = Some((from, to));
        vec![Request::Stream {
            path: "/v1/search/eeg/stream".into(),
            body: json!({ "startUtc": from, "endUtc": to, "k": self.k }),
            tag: EEG_TAG,
        }]
    }

    fn body_search(&mut self, from: i64, to: i64) -> Vec<Request> {
        self.body_pending = true;
        vec![Request::Fetch(Fetch::post(
            "/v1/search/body",
            json!({
                "startUtc": from,
                "endUtc": to,
                "signal": SIGNALS[self.body.signal].id,
                "above": !self.body.below,
                "value": self.body.value as f64 / 100.0,
                "leastSecs": 5,
            }),
            T_BODY,
        ))]
    }

    /// The body searched again (its condition changed) over the stretch
    /// searched, once there has been a search.
    fn body_again(&mut self) -> Vec<Request> {
        match self.eeg_window {
            Some((from, to)) => self.body_search(from, to),
            None => vec![],
        }
    }

    /// One event of the EEG search stream; once it is done, the UMAP layout
    /// of the stretch and what was found.
    pub fn streamed(&mut self, s: &Streamed) -> Vec<Request> {
        if s.tag == MAP_TAG {
            match &s.event {
                StreamEvent::Data(v) => {
                    if let Some(kind) = v["kind"].as_str() {
                        let mut cloud = MapCloud::default();
                        for p in v["points"].as_array().into_iter().flatten() {
                            let c = |k: &str| p[k].as_f64().filter(|x| x.is_finite()).map(|x| x as f32);
                            let (Some(x), Some(y), Some(z)) = (c("x"), c("y"), c("z")) else {
                                continue;
                            };
                            let t0 = p["t0"].as_f64().unwrap_or(f64::NAN);
                            cloud.points.push(([x, y, z], p["hit"].as_bool().unwrap_or(false)));
                            cloud.times.push((t0, p["t1"].as_f64().unwrap_or(t0)));
                            cloud.labels.push(p["label"].as_str().unwrap_or("").to_string());
                            cloud.files.push(p["file"].as_str().unwrap_or("").to_string());
                            cloud.clusters.push(p["cluster"].as_u64().map(|c| c as usize));
                        }
                        cloud.reason = v["reason"].as_str().map(str::to_string);
                        cloud.shared = v["shared"].as_bool().unwrap_or(false);
                        cloud.pairs = v["pairs"].as_u64();
                        self.map.insert(kind.to_string(), cloud);
                        self.map_links = links(&self.map, &self.eeg);
                    }
                }
                StreamEvent::Done | StreamEvent::Error(_) => self.map_pending = false,
            }
            return vec![];
        }
        if s.tag != EEG_TAG {
            return vec![];
        }
        match &s.event {
            StreamEvent::Data(v) => match v["kind"].as_str() {
                Some("started") => self.eeg_started = Some(v.clone()),
                Some("result") => {
                    if let Some(e) = v.get("entry").filter(|e| e.is_object()) {
                        self.take_result(e);
                    }
                }
                Some("error") => self.eeg_error = v["error"].as_str().map(str::to_string),
                _ => {}
            },
            StreamEvent::Done => {
                self.searching = false;
                return self.ask_map();
            }
            StreamEvent::Error(e) => {
                self.searching = false;
                self.eeg_error = Some(e.clone());
            }
        }
        vec![]
    }

    /// Which search the results are of (the stretch and the words).
    fn search_id(&self) -> Option<String> {
        self.eeg_window.map(|w| format!("{w:?}:{}", self.searched_words))
    }

    /// The map of everything searched, once every kind has answered (so
    /// what it marks as found is all there), once a search.
    pub fn ask_map(&mut self) -> Vec<Request> {
        let id = self.search_id();
        if id.is_none()
            || id == self.map_of
            || self.searching
            || self.text_pending
            || self.images_pending
            || self.body_pending
        {
            return vec![];
        }
        let Some((from, to)) = self.eeg_window else {
            return vec![];
        };
        self.map_of = id;
        self.map.clear();
        self.map_links.clear();
        self.hover = None;
        self.map_pending = true;
        let mut found: Vec<i64> = self.moments.values().map(|m| m.at).collect();
        found.sort_unstable();
        found.truncate(400);
        let labels: Vec<i64> = (self.text.iter().flatten())
            .filter_map(|r| r["label_id"].as_i64().or(r["id"].as_i64()))
            .collect();
        let images: Vec<i64> = (self.images.iter().flatten())
            .filter_map(|r| r["unix_ts"].as_i64())
            .collect();
        let body: Vec<(f64, f64)> = (self.body.results.iter().flatten())
            .filter_map(|r| Some((r["start"].as_f64()?, r["end"].as_f64()?)))
            .collect();
        vec![Request::Stream {
            path: "/v1/analysis/umap-all/stream".into(),
            body: json!({
                "startUtc": from, "endUtc": to,
                "eegFound": found, "labelHits": labels, "imageHits": images, "bodyHits": body,
            }),
            tag: MAP_TAG,
        }]
    }

    /// One query epoch: counted, its neighbours' span taken in, and kept if
    /// it is among the [`SHOWN`] closest.
    fn take_result(&mut self, e: &Value) {
        self.eeg_done += 1;
        let neighbors = e["neighbors"].as_array().map_or(&[][..], Vec::as_slice);
        for n in neighbors {
            let Some(t) = n["timestamp_unix"].as_i64() else {
                continue;
            };
            self.eeg_found = Some(self.eeg_found.map_or((t, t), |(lo, hi)| (lo.min(t), hi.max(t))));
            // (one moment a 10 s: its closest epoch)
            let d = n["distance"].as_f64().unwrap_or(1.0);
            let m = self.moments.entry(t.div_euclid(10)).or_insert_with(|| Moment {
                at: t,
                distance: d,
                hits: 0,
                labels: vec![],
                device: n["device_name"].as_str().unwrap_or("").to_string(),
            });
            m.hits += 1;
            if d < m.distance {
                (m.at, m.distance) = (t, d);
            }
            for l in n["labels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l["text"].as_str())
            {
                if m.labels.len() < 3 && !m.labels.iter().any(|x| x == l) {
                    m.labels.push(l.to_string());
                }
            }
        }
        let best = |e: &Value| {
            e["neighbors"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|n| n["distance"].as_f64())
                .fold(f64::INFINITY, f64::min)
        };
        let d = best(e);
        if !d.is_finite() {
            return;
        }
        if self.eeg.len() >= SHOWN && self.eeg.last().is_some_and(|w| best(w) <= d) {
            return;
        }
        let at = self.eeg.partition_point(|x| best(x) <= d);
        self.eeg.insert(at, e.clone());
        self.eeg.truncate(SHOWN);
    }

    pub fn receive(&mut self, fetched: &[Fetched], error: Option<&str>) {
        for f in fetched {
            let Fetched::Json { tag, value } = f else { continue };
            match *tag {
                T_STATS => self.stats = Some(value.clone()),
                T_MODEL => self.model_status = Some(value.clone()),
                // The newest recording that can be searched: 30 s or more,
                // with embeddings (the engine counts them; an older engine
                // does not say, and any is taken).
                T_RECORDINGS => {
                    self.recordings = value
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|r| {
                            Some((
                                r["session_start_utc"].as_i64()?,
                                r["session_end_utc"].as_i64()?,
                                r["csv_path"].as_str()?.to_string(),
                            ))
                        })
                        .collect();
                    self.last_recording = value
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|r| r["embedded"].as_u64().is_none_or(|n| n > 0))
                        .filter_map(|r| Some((r["session_start_utc"].as_i64()?, r["session_end_utc"].as_i64()?)))
                        .filter(|(a, b)| b - a >= 30)
                        .max_by_key(|r| r.1);
                    // Nothing recorded in the window offered: the newest
                    // recording is, unless the user picked one.
                    let mins = if self.minutes == 0 { 60 } else { self.minutes };
                    match self.last_recording {
                        Some((_, end)) if !self.picked && end < now() - mins * 60 => self.minutes = LAST_RECORDING,
                        None if self.minutes == LAST_RECORDING => self.minutes = 60,
                        _ => {}
                    }
                }
                T_UMAP => {
                    self.umap_pending = false;
                    self.umap = crate::pages::umap::read(value).map(std::sync::Arc::new);
                }
                T_TEXT => {
                    self.text_pending = false;
                    // `{ results }`, or a bare list from older daemons.
                    let list = value.get("results").unwrap_or(value);
                    self.text = Some(one_per_text(list.as_array().cloned().unwrap_or_default()));
                }
                T_BODY => {
                    self.body_pending = false;
                    self.body.results = Some(value["results"].as_array().cloned().unwrap_or_default());
                }
                // (a small PNG: read here, as it arrives)
                T_THUMB => {
                    use base64::Engine as _;
                    let picture = value["png"]
                        .as_str()
                        .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
                        .and_then(|b| threers::decode_png(&b).ok())
                        .and_then(|p| threers::ui::image::Image::new(p.width, p.height, p.rgba).ok());
                    if let Some((_, slot)) = self.thumb.as_mut() {
                        *slot = picture;
                    }
                }
                T_IMAGES => {
                    self.images_pending = false;
                    self.images = Some(value.as_array().cloned().unwrap_or_default());
                }
                _ => {}
            }
        }
        // (a search that failed is not still coming)
        if let Some(e) = error {
            self.text_pending &= !e.contains("labels/search");
            self.images_pending &= !e.contains("search-text");
            self.body_pending &= !e.contains("search/body");
        }
        if error.is_some_and(|e| e.contains(crate::pages::umap::PATH)) {
            self.umap_pending = false;
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub map: Vec<(&'static str, MapCloud)>,
    pub map_links: Vec<Link>,
    pub hide_links: bool,
    pub hover: Option<(&'static str, usize)>,
    pub thumb: Option<(String, Option<threers::ui::image::ImageRef>)>,
    pub by_cluster: bool,
    pub map_pending: bool,
    pub map_angle: crate::pages::compare::Angle,
    pub moments: Vec<(Moment, Option<String>)>,
    pub show_each: bool,
    pub minutes: i64,
    pub k: i64,
    pub stats: Option<Value>,
    pub model_status: Option<Value>,
    pub searching: bool,
    pub eeg: Vec<Value>,
    pub eeg_done: usize,
    pub eeg_started: Option<Value>,
    pub eeg_error: Option<String>,
    pub umap: Option<std::sync::Arc<crate::pages::umap::Layout>>,
    pub umap_pending: bool,
    pub angle: crate::pages::compare::Angle,
    pub eeg_window: Option<(i64, i64)>,
    pub last_recording: Option<(i64, i64)>,
    pub text: Option<Vec<Value>>,
    pub body: Body,
    pub images: Option<Vec<Value>>,
    pub text_pending: bool,
    pub images_pending: bool,
    pub body_pending: bool,
}

pub fn model(s: &State) -> Model {
    // The moments found, ranked: found by the most searched moments, then
    // the closest; each with its recording (to open in History).
    let mut moments: Vec<(Moment, Option<String>)> = s
        .moments
        .values()
        .map(|m| {
            let file = s
                .recordings
                .iter()
                .find(|(a, b, _)| (*a..=*b).contains(&m.at))
                .map(|r| r.2.clone());
            (m.clone(), file)
        })
        .collect();
    moments.sort_by(|a, b| b.0.hits.cmp(&a.0.hits).then(a.0.distance.total_cmp(&b.0.distance)));
    moments.truncate(MOMENTS);
    Model {
        map: MAP_KINDS
            .iter()
            .filter_map(|k| s.map.get(*k).map(|c| (*k, c.clone())))
            .collect(),
        map_pending: s.map_pending,
        map_angle: s.map_angle.clone(),
        map_links: if s.hide_links { vec![] } else { s.map_links.clone() },
        hide_links: s.hide_links,
        hover: s.hover,
        thumb: s.thumb.clone(),
        by_cluster: s.by_cluster,
        moments,
        show_each: s.show_each,
        text_pending: s.text_pending,
        images_pending: s.images_pending,
        body_pending: s.body_pending,
        minutes: if s.minutes == 0 { 60 } else { s.minutes },
        k: if s.k == 0 { 5 } else { s.k },
        stats: s.stats.clone(),
        model_status: s.model_status.clone(),
        searching: s.searching,
        eeg: s.eeg.clone(),
        eeg_done: s.eeg_done,
        eeg_started: s.eeg_started.clone(),
        eeg_error: s.eeg_error.clone(),
        umap: s.umap.clone(),
        umap_pending: s.umap_pending,
        eeg_window: s.eeg_window,
        last_recording: s.last_recording,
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
        |s: &mut Shell, q| {
            s.search.query = q;
            s.search.query_changed();
        },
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
    // (an EEG search's progress: of how many moments, how many done)
    let total = m
        .eeg_started
        .as_ref()
        .and_then(|v| v["query_count"].as_u64())
        .unwrap_or(0);
    let label = if m.searching && total > 0 {
        tf(
            "app.search.progress",
            &[("done", &m.eeg_done.to_string()), ("total", &total.to_string())],
        )
    // (the words' searches show in their sections: the button is the brain's)
    } else if m.searching {
        t("search.searching")
    } else {
        t("common.search")
    };
    let go = button(label, act(msg(Msg::Search)))
        .button_style(ButtonKind::Primary)
        .disabled(m.searching);
    let mut els = vec![];
    // What there is to search: every kind, on one line.
    if let Some(s) = m.stats.as_ref() {
        let n = |k: &str| s[k].as_u64().unwrap_or(0);
        els.push(muted_el(
            [
                tp("app.search.eegDays", n("eeg_days"), &[]),
                tp(
                    "app.search.labels",
                    n("label_total"),
                    &[("model", s["label_embed_model"].as_str().unwrap_or(""))],
                ),
                tf(
                    "app.search.embedded",
                    &[
                        ("done", &n("screenshot_embedded").to_string()),
                        ("total", &n("screenshot_total").to_string()),
                    ],
                ),
            ]
            .join(" · "),
        ));
    }
    // When: one stretch for every kind (and, once there is one, the newest
    // recording); how many neighbours a moment.
    let mut choices: Vec<(String, Action)> = PRESETS
        .iter()
        .map(|mins| {
            let label = match mins / 1440 {
                0 | 1 if *mins < 10_080 => crate::format::span(*mins as u64),
                days => tp("app.body.days", days as u64, &[]),
            };
            (label, msg(Msg::Last(*mins)))
        })
        .collect();
    let mut at = PRESETS.iter().position(|mins| *mins == m.minutes);
    if m.last_recording.is_some() {
        if m.minutes == LAST_RECORDING {
            at = Some(choices.len());
        }
        choices.push((t("app.search.lastRecording"), msg(Msg::Last(LAST_RECORDING))));
    }
    let bar = vec![
        text(t("search.last")).foreground(Token::SecondaryText),
        choices_el(choices, at),
        number_el(m.k, &format!("{} {}", m.k, t("search.kNeighbors")), (1, 1, 50), |v| {
            msg(Msg::K(v))
        }),
        go,
    ];
    let mut group = vec![flow_el(bar)];
    // Under way: how far (of the moments searched), or a bar sliding while
    // the indexes are made.
    if m.searching {
        group.push(if total > 0 {
            widgets::progress_el(m.eeg_done as f32 / total as f32)
        } else {
            widgets::busy_bar_el(t("search.searching"))
        });
    }
    els.push(inset_group("", group));
    // Before any search, what it does.
    let searched = m.eeg_started.is_some() || m.eeg_error.is_some() || m.searching;
    // (gone as soon as anything is asked: typing searches the words)
    let asked = m.text_pending || m.images_pending || m.body_pending;
    if !searched && !asked && m.text.is_none() && m.images.is_none() && m.body.results.is_none() {
        els.push(nothing_el(t("common.search"), t("app.search.allHint")));
    }
    // What was asked for in words first (labels, screenshots), then the
    // body's (a short list), then the brain's moments like the stretch.
    // (which search this is: its sections and rows arrive anew with it)
    let search = format!("{:?}", m.eeg_window);
    // Everything searched, in one scene: a cluster a kind.
    if !m.map.is_empty() || m.map_pending {
        let found = m.map.iter().map(|(_, c)| c.points.len()).sum::<usize>();
        els.push(section_el(
            Kind::Map,
            m.map_pending,
            (!m.map_pending).then_some(found),
            map_el(m),
            &search,
        ));
    }
    let words = m.text.is_some() || m.text_pending;
    if words {
        let mut body = text_results(m.text.as_deref());
        if m.text_pending && m.text.is_none() {
            body.push(widgets::loading_el());
        }
        els.push(section_el(
            Kind::Text,
            m.text_pending,
            m.text.as_ref().map(Vec::len),
            body,
            &search,
        ));
    }
    if m.images.is_some() || m.images_pending {
        let mut body = image_results(m.images.as_deref());
        if m.images_pending && m.images.is_none() {
            body.push(widgets::loading_el());
        }
        els.push(section_el(
            Kind::Images,
            m.images_pending,
            m.images.as_ref().map(Vec::len),
            body,
            &search,
        ));
    }
    if searched || m.body.results.is_some() {
        let mut body = vec![body_condition(m)];
        body.extend(body_results(&m.body));
        if m.body_pending && m.body.results.is_none() {
            body.push(widgets::loading_el());
        }
        els.push(section_el(
            Kind::Body,
            m.body_pending,
            m.body.results.as_ref().map(Vec::len),
            body,
            &search,
        ));
    }
    if searched {
        let body = if eeg_model_missing(m) {
            vec![no_eeg_model_el()]
        } else {
            eeg_results(m)
        };
        // (its count is in its summary: of how many moments, the closest)
        els.push(section_el(Kind::Eeg, m.searching, None, body, &search));
    }
    els
}

/// The kinds a search finds, each a section of its own.
#[derive(Clone, Copy)]
enum Kind {
    Map,
    Text,
    Images,
    Body,
    Eeg,
}

impl Kind {
    fn title(self) -> String {
        t(match self {
            Kind::Map => "app.search.map",
            Kind::Text => "search.modeText",
            Kind::Images => "search.modeImages",
            Kind::Body => "app.body.title",
            Kind::Eeg => "search.modeEeg",
        })
    }

    /// Its icon's SVG paths (24×24).
    fn icon(self) -> &'static str {
        match self {
            Kind::Map => {
                r#"<circle cx="6" cy="12" r="2.5"/><circle cx="18" cy="7" r="2.5"/><circle cx="16" cy="17" r="2.5"/><path d="M8.3 11l7.4-3M8.3 13l5.5 3"/>"#
            }
            Kind::Text => r#"<path d="M4 7V5h16v2M9 19h6M12 5v14"/>"#,
            Kind::Images => {
                r#"<rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="9" cy="10" r="2"/><path d="M21 16l-5-5-9 9"/>"#
            }
            Kind::Body => r#"<path d="M3 12h4l2-5 4 10 2-5h6"/>"#,
            Kind::Eeg => {
                r#"<path d="M9 4a3 3 0 0 0-3 3 3 3 0 0 0-2 5 3 3 0 0 0 2 5 3 3 0 0 0 3 3h1V4z"/><path d="M15 4a3 3 0 0 1 3 3 3 3 0 0 1 2 5 3 3 0 0 1-2 5 3 3 0 0 1-3 3h-1V4z"/>"#
            }
        }
    }
}

/// A kind's section: its icon and name, a spinner while it is searched or
/// how many it found, then what it found; it slides in when it first shows.
fn section_el(kind: Kind, pending: bool, found: Option<usize>, body: Vec<El>, search: &str) -> El {
    let title = kind.title();
    let mut head = vec![
        threers::ui::view::icon(kind.icon(), 16.0, 1.8).modify(widgets::accent_text),
        text(title.clone())
            .css("font-size: 15px; font-weight: 700")
            .semantics(Semantics::new(Role::Heading(2)).label(title.clone())),
    ];
    if pending {
        head.push(widgets::spinner_el(title.clone(), 14.0));
    } else if let Some(n) = found {
        head.push(
            small_el(n.to_string()).css("padding: 1px 7px; border-radius: 9px; background: rgba(127,127,127,0.16)"),
        );
    }
    let head = hstack(widgets::Space::S, head)
        .vertical_alignment(threers::ui::view::VerticalAlignment::Center)
        .css("padding: 6px 4px 2px");
    let arrived = arrive(format!("section:{title}:{search}"));
    threers::ui::view::vstack(widgets::Space::S, std::iter::once(head).chain(body).chain([arrived]))
        .alignment(threers::ui::view::HorizontalAlignment::Leading)
        .fill_width()
        .key(format!("section:{title}"))
}

/// Put in a box: the box slides up and fades in the first time `key` is
/// shown (the app's views build hosts anew at each update, so which have
/// arrived is kept here, or it would start over each time).
fn arrive(key: String) -> El {
    thread_local! {
        static ARRIVED: std::cell::RefCell<std::collections::HashSet<String>> = Default::default();
    }
    El::host(format!("arrive:{key}"), move |ui, _, _, node| {
        let first = ARRIVED.with(|a| {
            let mut a = a.borrow_mut();
            if a.len() > 2000 {
                a.clear();
            }
            a.insert(key.clone())
        });
        if first && let Some(parent) = ui.parent(node) {
            ui.appear(parent, threers::ui::transitions::Transition::from_below(10.0), 0.22);
        }
    })
    .css("position: absolute; width: 0px; height: 0px")
}

/// A map kind's colour, and its name.
fn map_kind(kind: &str) -> (threers::ui::Rgba, String) {
    match kind {
        "text" => ([0.62, 0.45, 0.98, 1.0], t("search.modeText")),
        "images" => ([0.25, 0.78, 0.55, 1.0], t("search.modeImages")),
        "body" => ([0.96, 0.42, 0.42, 1.0], t("app.body.title")),
        _ => ([0.30, 0.60, 1.0, 1.0], t("search.modeEeg")),
    }
}

/// Every kind's cloud in one scene, side by side (each laid out on its own:
/// their spaces are not one), found points bright, the rest dim; under it
/// each kind's colour, name, count, and why one has none.
fn map_el(m: &Model) -> Vec<El> {
    let shown: Vec<&(&'static str, MapCloud)> = m.map.iter().filter(|(_, c)| !c.points.is_empty()).collect();
    let mut clouds = vec![];
    // Which (kind, point) each drawn point is, cloud by cloud (for hover).
    let mut index: Vec<Vec<(&'static str, usize)>> = vec![];
    // Coloured by EEG cluster: a cloud a cluster (every kind's points in it).
    let by_cluster = m.by_cluster && shown.iter().any(|(_, c)| c.clusters.iter().any(Option::is_some));
    // (a cluster's points, and which (kind, point) each is)
    type Members = (Vec<[f32; 3]>, Vec<(&'static str, usize)>);
    let mut cluster_clouds: std::collections::BTreeMap<usize, Members> = Default::default();
    let mut placed_of: std::collections::HashMap<&str, Vec<[f32; 3]>> = Default::default();
    // In one space (aligned): fitted together, round the middle; else each
    // on its own, side by side.
    let shared = !shown.is_empty() && shown.iter().all(|(_, c)| c.shared);
    let together: Vec<([f32; 3], bool)> = if shared {
        fit_cloud(
            &shown.iter().flat_map(|(_, c)| c.points.clone()).collect::<Vec<_>>(),
            0.0,
            0.85,
        )
    } else {
        vec![]
    };
    let mut offset = 0;
    for (i, (kind, cloud)) in shown.iter().enumerate() {
        let (colour, _) = map_kind(kind);
        // (spread along x, each in a box of its own)
        let centre = if shown.len() == 1 {
            0.0
        } else {
            -0.75 + 1.5 * i as f32 / (shown.len() - 1) as f32
        };
        let radius = if shown.len() == 1 {
            0.8
        } else {
            0.9 / shown.len() as f32
        };
        let placed = if shared {
            let mine = together[offset..offset + cloud.points.len()].to_vec();
            offset += cloud.points.len();
            mine
        } else {
            fit_cloud(&cloud.points, centre, radius)
        };
        placed_of.insert(*kind, placed.iter().map(|p| p.0).collect());
        if by_cluster {
            for (i, p) in placed.iter().enumerate() {
                if let Some(c) = cloud.clusters.get(i).copied().flatten() {
                    let e = cluster_clouds.entry(c).or_default();
                    e.0.push(p.0);
                    e.1.push((*kind, i));
                }
            }
            continue;
        }
        let (mut hits, mut rest) = (vec![], vec![]);
        for (i, p) in placed.iter().enumerate() {
            if p.1 {
                hits.push((p.0, (*kind, i)));
            } else {
                rest.push((p.0, (*kind, i)));
            }
        }
        let dim = [colour[0], colour[1], colour[2], 0.45];
        index.push(rest.iter().map(|r| r.1).collect());
        clouds.push((rest.into_iter().map(|p| p.0).collect::<Vec<_>>(), dim));
        // (found: bright, drawn last, on top)
        index.push(hits.iter().map(|r| r.1).collect());
        clouds.push((hits.into_iter().map(|p| p.0).collect(), [1.0, 0.85, 0.3, 1.0]));
    }
    for (c, (points, who)) in cluster_clouds {
        clouds.push((points, cluster_colour(c)));
        index.push(who);
    }
    // The point hovered, ringed in white, on top.
    let hovered = m
        .hover
        .and_then(|(k, i)| placed_of.get(k).and_then(|p| p.get(i)).copied().map(|p| (p, (k, i))));
    if let Some((p, who)) = hovered {
        clouds.push((vec![p], [1.0, 1.0, 1.0, 1.0]));
        index.push(vec![who]);
    }
    // The edges: the same moment across kinds (in the two kinds' colours'
    // mean), a searched moment to one it found (yellow).
    let at = |(k, i): (&str, usize)| placed_of.get(k).and_then(|p| p.get(i)).copied();
    let edges: Vec<super::scatter3d::Edge> = m
        .map_links
        .iter()
        .filter_map(|l| {
            let (a, b) = (at(l.from)?, at(l.to)?);
            let colour = if l.aligned {
                let (ca, cb) = (map_kind(l.from.0).0, map_kind(l.to.0).0);
                [
                    (ca[0] + cb[0]) / 2.0,
                    (ca[1] + cb[1]) / 2.0,
                    (ca[2] + cb[2]) / 2.0,
                    0.32,
                ]
            } else {
                [1.0, 0.85, 0.3, 0.22]
            };
            Some((a, b, colour))
        })
        .collect();
    let mut out = vec![];
    if !clouds.is_empty() {
        // (a drawn point is told back as the (kind, point) it is)
        let on_hover: super::scatter3d::OnHover = std::rc::Rc::new(move |s: &mut Shell, at: Option<(usize, usize)>| {
            let who = at.and_then(|(c, i)| index.get(c).and_then(|v| v.get(i)).copied());
            s.perform(msg(Msg::Hover(who)));
        });
        out.push(super::scatter3d::view_hovered(
            t("app.search.map"),
            clouds,
            edges,
            widgets::color::MUTED(),
            m.map_angle.0.clone(),
            Some(on_hover),
        ));
    }
    out.extend(hover_card(m));
    let legend = MAP_KINDS.iter().map(|kind| {
        let (colour, name) = map_kind(kind);
        let cloud = m.map.iter().find(|(k, _)| k == kind).map(|(_, c)| c);
        let said = match cloud {
            None if m.map_pending => t("app.search.mapComing"),
            None => String::new(),
            Some(c) if c.points.is_empty() => match c.reason.as_deref() {
                Some("too_few") | None => t("app.search.mapNone"),
                Some(r) if r.starts_with("unaligned") => tf(
                    "app.search.mapUnaligned",
                    &[("n", r.trim_start_matches("unaligned:").trim())],
                ),
                Some(r) => r.to_string(),
            },
            Some(c) => {
                let hits = c.points.iter().filter(|p| p.1).count();
                let count = tf(
                    "app.search.mapCount",
                    &[("n", &c.points.len().to_string()), ("hits", &hits.to_string())],
                );
                match c.pairs {
                    Some(n) => format!("{count} · {}", tf("app.search.mapAligned", &[("n", &n.to_string())])),
                    None => count,
                }
            }
        };
        hstack(
            widgets::Space::XS,
            [
                text(String::new()).css(&format!(
                    "width: 9px; height: 9px; border-radius: 5px; background: {}",
                    widgets::css_rgba(colour)
                )),
                text(name).css("font-size: 12px; font-weight: 600"),
                small_el(said),
            ],
        )
        .vertical_alignment(threers::ui::view::VerticalAlignment::Center)
    });
    let found = hstack(
        widgets::Space::XS,
        [
            text(String::new()).css("width: 9px; height: 9px; border-radius: 5px; background: rgb(255,217,77)"),
            small_el(t("app.search.mapFound")),
        ],
    )
    .vertical_alignment(threers::ui::view::VerticalAlignment::Center);
    // (colour by EEG cluster: its toggle, once there are clusters, and each
    // cluster's colour and size)
    let has_clusters = m.map.iter().any(|(_, c)| c.clusters.iter().any(Option::is_some));
    let cluster_toggle = has_clusters.then(|| {
        button(
            if m.by_cluster {
                t("app.search.byKind")
            } else {
                t("app.search.byCluster")
            },
            act(msg(Msg::ToggleClusters)),
        )
        .button_style(ButtonKind::Plain)
    });
    let cluster_legend: Vec<El> = if m.by_cluster {
        let mut sizes: std::collections::BTreeMap<usize, usize> = Default::default();
        for (_, c) in &m.map {
            for k in c.clusters.iter().flatten() {
                *sizes.entry(*k).or_default() += 1;
            }
        }
        sizes
            .into_iter()
            .map(|(k, n)| {
                hstack(
                    widgets::Space::XS,
                    [
                        text(String::new()).css(&format!(
                            "width: 9px; height: 9px; border-radius: 5px; background: {}",
                            widgets::css_rgba(cluster_colour(k))
                        )),
                        small_el(tf(
                            "app.search.cluster",
                            &[("n", &(k + 1).to_string()), ("size", &n.to_string())],
                        )),
                    ],
                )
                .vertical_alignment(threers::ui::view::VerticalAlignment::Center)
            })
            .collect()
    } else {
        vec![]
    };
    // (the edges' toggle, once there are some)
    let toggle = (!m.map_links.is_empty() || m.hide_links).then(|| {
        button(
            if m.hide_links {
                t("app.search.showLinks")
            } else {
                tf("app.search.hideLinks", &[("n", &m.map_links.len().to_string())])
            },
            act(msg(Msg::ToggleLinks)),
        )
        .button_style(ButtonKind::Plain)
    });
    out.push(
        hstack(
            widgets::Space::L,
            legend.chain([found]).chain(toggle).chain(cluster_toggle),
        )
        .vertical_alignment(threers::ui::view::VerticalAlignment::Center)
        // (as wide as the page: it wraps, rather than running off the edge)
        .css("flex-wrap: wrap; row-gap: 4px")
        .fill_width(),
    );
    if !cluster_legend.is_empty() {
        out.push(hstack(widgets::Space::M, cluster_legend).css("flex-wrap: wrap; row-gap: 4px"));
    }
    let note = if shared {
        t("app.search.mapSharedNote")
    } else {
        t("app.search.mapNote")
    };
    out.push(muted_el(format!("{note} {}", t("app.search.linksNote"))));
    out
}

/// An EEG cluster's colour (a fixed wheel, so cluster 1 is always the same).
fn cluster_colour(k: usize) -> threers::ui::Rgba {
    const WHEEL: [[f32; 3]; 8] = [
        [0.31, 0.62, 1.0],
        [1.0, 0.55, 0.25],
        [0.35, 0.82, 0.5],
        [0.93, 0.36, 0.55],
        [0.7, 0.5, 1.0],
        [0.95, 0.82, 0.3],
        [0.3, 0.8, 0.85],
        [0.75, 0.75, 0.75],
    ];
    let c = WHEEL[k % WHEEL.len()];
    [c[0], c[1], c[2], 0.8]
}

/// The hovered point, said: its kind (in its colour), when, whether the
/// search found it, its label or app, its EEG cluster, a screenshot's
/// thumbnail.
fn hover_card(m: &Model) -> Option<El> {
    let (kind, i) = m.hover?;
    let cloud = m.map.iter().find(|(k, _)| *k == kind).map(|(_, c)| c)?;
    let (colour, name) = map_kind(kind);
    let (t0, t1) = cloud.times.get(i).copied()?;
    let when = if t1 > t0 + 1.0 {
        format!("{} – {}", crate::format::when_exact(t0), crate::format::when_exact(t1))
    } else {
        crate::format::when_exact(t0)
    };
    let mut head = vec![
        text(String::new()).css(&format!(
            "width: 9px; height: 9px; border-radius: 5px; background: {}",
            widgets::css_rgba(colour)
        )),
        text(name).css("font-size: 13px; font-weight: 600"),
        small_el(when),
    ];
    if cloud.points.get(i).is_some_and(|p| p.1) {
        head.push(small_el(t("app.search.mapFound")).modify(widgets::accent_text));
    }
    if let Some(c) = cloud.clusters.get(i).copied().flatten() {
        head.push(small_el(tf("app.search.clusterOf", &[("n", &(c + 1).to_string())])));
    }
    let mut body = vec![
        hstack(widgets::Space::S, head)
            .vertical_alignment(threers::ui::view::VerticalAlignment::Center)
            .css("flex-wrap: wrap; row-gap: 2px"),
    ];
    if let Some(label) = cloud.labels.get(i).filter(|l| !l.is_empty()) {
        body.push(text(label.clone()).wraps().css("font-size: 13px"));
    }
    let file = cloud.files.get(i).filter(|f| !f.is_empty());
    if let Some(f) = file {
        match m.thumb.as_ref().filter(|(had, _)| had == f) {
            Some((_, Some(picture))) => body.push(threers::ui::view::image(
                format!("thumb:{f}"),
                picture.clone(),
                "max-width: 240px; max-height: 160px; border-radius: 6px",
            )),
            _ => body.push(widgets::spinner_el(t("app.search.mapPreview"), 14.0)),
        }
    }
    Some(
        threers::ui::view::vstack(widgets::Space::XS, body)
            .alignment(threers::ui::view::HorizontalAlignment::Leading)
            .css("padding: 8px 12px; border-radius: 10px; background: rgba(127,127,127,0.12)")
            .fill_width(),
    )
}

/// A cloud centred and scaled into a box of `radius` round (`centre`, 0, 0)
/// (UMAP's units are its own; a stray point does not squeeze the rest).
fn fit_cloud(points: &[([f32; 3], bool)], centre: f32, radius: f32) -> Vec<([f32; 3], bool)> {
    if points.is_empty() {
        return vec![];
    }
    let n = points.len() as f32;
    let mid: [f32; 3] = std::array::from_fn(|k| points.iter().map(|p| p.0[k]).sum::<f32>() / n);
    let mut reach: Vec<f32> = points
        .iter()
        .flat_map(|p| (0..3).map(move |k| (p.0[k] - mid[k]).abs()))
        .collect();
    reach.sort_by(f32::total_cmp);
    let most = reach[(reach.len() - 1) * 98 / 100].max(1e-6);
    points
        .iter()
        .map(|(p, hit)| {
            let q: [f32; 3] = std::array::from_fn(|k| ((p[k] - mid[k]) / most).clamp(-1.0, 1.0) * radius);
            ([q[0] + centre, q[1], q[2]], *hit)
        })
        .collect()
}

/// The body's condition: which signal, above or below what (searched in
/// the same stretch as the rest, and again when it changes).
fn body_condition(m: &Model) -> El {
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
    flow_el([which, side, value])
}

/// The stretches found: when, how long, the mean and how far it went.
fn body_results(b: &Body) -> Vec<El> {
    let Some(found) = &b.results else { return vec![] };
    if found.is_empty() {
        // (one line: the condition above says what was looked for)
        return vec![muted_el(format!("{} — {}", t("app.body.none"), t("app.body.noneHint")))];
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
    // Only once a search found no embeddings: ones made before, with the
    // weights since gone, are still found, so it is not said beforehand.
    let found_none = m
        .eeg_started
        .as_ref()
        .is_some_and(|v| v["query_count"].as_u64() == Some(0));
    // (and something was recorded then: else "nothing recorded" says why)
    let recorded_then = m
        .eeg_window
        .zip(m.last_recording)
        .is_none_or(|((from, _), (_, end))| end >= from);
    found_none
        && recorded_then
        && m.model_status.as_ref().is_some_and(|s| {
            let on = |k: &str| s[k].as_bool() == Some(true);
            !on("weights_found") && !on("encoder_loaded") && !on("downloading_weights")
        })
}

/// A neighbour's distance: three places, or (closer than that) its first
/// figures, so near moments are not all "0.000".
fn distance(d: f64) -> String {
    if d > 0.0 && d < 0.001 {
        format!("{d:.1e}")
    } else {
        crate::format::decimal(d, 3)
    }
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
        let (from, to) = m.eeg_window.unwrap_or((end - m.minutes * 60, end));
        let mut card = vec![widgets::empty_el(
            r#"<circle cx="11" cy="11" r="7"/><path d="M21 21l-4.3-4.3"/>"#,
            tf(
                "search.noResults",
                &[
                    ("start", &crate::format::when(from as f64)),
                    ("end", &crate::format::when(to as f64)),
                ],
            ),
            // (recorded then but not embedded: the EEG model was not running)
            if m.last_recording.is_some_and(|(_, end)| end >= from) {
                t("app.search.notEmbedded")
            } else {
                t("app.search.nothingRecorded")
            },
        )];
        // Nothing recorded then: the newest recording, a click away.
        if let Some((a, b)) = m.last_recording.filter(|r| Some(*r) != m.eeg_window) {
            let when = format!("{} – {}", crate::format::when(a as f64), crate::format::when(b as f64));
            card.push(hstack(
                widgets::Space::S,
                [button(
                    tf("app.search.searchLast", &[("when", &when)]),
                    act(msg(Msg::SearchRange(a, b))),
                )
                .button_style(ButtonKind::Primary)],
            ));
        }
        out.push(inset_group("", card));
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
    // Searched, and nothing elsewhere alike (a first recording has nothing
    // else to be like).
    if m.eeg.is_empty() && m.eeg_done > 0 && !m.searching {
        out.push(nothing_el(t("app.search.noneAlike"), t("app.search.noneAlikeHint")));
        return out;
    }
    // The moments found, ranked: each once, how many searched moments
    // found it, how close; a click opens it in History.
    if !m.moments.is_empty() {
        out.push(moments_el(&m.moments, m.eeg_done, &format!("{:?}", m.eeg_window)));
    }
    if !m.eeg.is_empty() {
        out.push(
            button(
                if m.show_each {
                    t("app.search.hideEach")
                } else {
                    t("app.search.showEach")
                },
                act(msg(Msg::ToggleEach)),
            )
            .button_style(ButtonKind::Plain),
        );
    }
    // The stretch and the moments found, laid out (under the list: the
    // list says what was found, the layout how it sits).
    out.extend(umap_el(m));
    if !m.show_each {
        return out;
    }
    if !m.eeg.is_empty() {
        out.push(muted_el(tf(
            "app.search.closest",
            &[("shown", &m.eeg.len().to_string()), ("total", &m.eeg_done.to_string())],
        )));
    }
    for entry in &m.eeg {
        let at = entry["timestamp_unix"].as_i64().unwrap_or(0);
        let mut card = vec![
            text(format!(
                "{} {}",
                t("search.query"),
                crate::format::when_exact(at as f64)
            ))
            .bold(),
        ];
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
                    text(crate::format::when_exact(n["timestamp_unix"].as_f64().unwrap_or(0.0)))
                        .css("width: 170px; flex-shrink: 0"),
                    small_el(distance(d)).css("width: 60px; flex-shrink: 0"),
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

/// The moments found, best first: when (to the second), found by how many
/// of the `searched`, how close (a bar, the closest full), labels, device;
/// a row opens its recording in History. New rows slide in.
fn moments_el(moments: &[(Moment, Option<String>)], searched: usize, search: &str) -> El {
    let (lo, hi) = moments.iter().fold((f64::INFINITY, 0.0f64), |(lo, hi), (m, _)| {
        (lo.min(m.distance), hi.max(m.distance))
    });
    let rows = moments.iter().map(|(m, file)| {
        // (how close among these: the closest a full bar)
        let near = if hi > lo {
            1.0 - (m.distance - lo) / (hi - lo)
        } else {
            1.0
        };
        let mut row = vec![
            text(crate::format::when_exact(m.at as f64))
                .css("width: 180px; flex-shrink: 0; font-variant-numeric: tabular-nums"),
            widgets::meter_el((0.15 + 0.85 * near) as f32, widgets::color::ACCENT()).css("width: 72px; flex-shrink: 0"),
            small_el(distance(m.distance)).css("width: 52px; flex-shrink: 0"),
            small_el(format!("×{}", m.hits))
                .help(tp("app.search.foundBy", u64::from(m.hits), &[]))
                .css("width: 40px; flex-shrink: 0"),
            note_el(m.labels.join(" · "), Token::Text)
                .modify(widgets::accent_text)
                .css("min-width: 0; overflow: hidden; white-space: nowrap; text-overflow: ellipsis")
                .fill_width(),
            small_el(m.device.as_str()),
        ];
        if let Some(file) = file {
            row.push(
                button(t("hooks.openSession"), act(msg(Msg::Open(file.clone(), m.at)))).button_style(ButtonKind::Plain),
            );
        }
        hstack(
            widgets::Space::M,
            row.into_iter()
                .chain([arrive(format!("moment:{search}:{}", m.at.div_euclid(10)))]),
        )
        .vertical_alignment(threers::ui::view::VerticalAlignment::Center)
        .css("flex-wrap: wrap; row-gap: 4px; padding: 2px 0")
        .fill_width()
        .key(format!("moment:{}", m.at.div_euclid(10)))
        .as_row()
    });
    inset_group(
        tf(
            "app.search.momentsFound",
            &[("shown", &moments.len().to_string()), ("total", &searched.to_string())],
        ),
        rows,
    )
}

/// The stretch searched and the moments found, laid out by UMAP.
fn umap_el(m: &Model) -> Option<El> {
    use crate::pages::umap;
    let title = t("app.umap.title");
    if m.umap_pending {
        return Some(inset_group(title, [widgets::busy_el(t("app.umap.computing"))]));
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
    // (how many: in the section's heading)
    let mut out = vec![];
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
        return vec![nothing_el(t("search.imageNoResults"), "")];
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
        let Some(Request::Stream { body, .. }) = sent.iter().find(|r| matches!(r, Request::Stream { .. })) else {
            panic!("{sent:?}")
        };
        assert_eq!(
            body["endUtc"].as_i64().unwrap() - body["startUtc"].as_i64().unwrap(),
            300
        );
        assert_eq!(body["k"], 5);
        assert!(
            !s.update(Msg::Search)
                .iter()
                .any(|r| matches!(r, Request::Stream { .. })),
            "one EEG search at a time"
        );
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
        assert_eq!((s.eeg.len(), s.eeg_done), (0, 2), "counted, none with neighbours kept");
        assert!(!s.searching);
    }

    /// Of many query epochs, the closest few are kept, best first.
    #[test]
    fn only_the_closest_results_are_kept() {
        let mut s = State::default();
        for i in 0..500 {
            let d = f64::from((i * 37) % 500) / 500.0;
            s.take_result(
                &json!({ "timestamp_unix": i, "neighbors": [{ "distance": d, "timestamp_unix": 9000 + i }] }),
            );
        }
        assert_eq!((s.eeg.len(), s.eeg_done), (SHOWN, 500));
        let d: Vec<f64> = s
            .eeg
            .iter()
            .map(|e| e["neighbors"][0]["distance"].as_f64().unwrap())
            .collect();
        assert!(d.windows(2).all(|w| w[0] <= w[1]) && d[0] == 0.0, "{d:?}");
        assert_eq!(s.eeg_found, Some((9000, 9499)));
    }

    /// The moments found are gathered by their 10 s, counted, ranked by
    /// how many found them then how close, and carry their recording.
    #[test]
    fn moments_found_are_gathered_and_ranked() {
        let mut s = State {
            recordings: vec![(1000, 2000, "a.csv".into())],
            ..State::default()
        };
        let n = |t: i64, d: f64| json!({ "timestamp_unix": t, "distance": d, "labels": [{ "text": "coding" }] });
        s.take_result(&json!({ "neighbors": [n(1500, 0.3), n(1800, 0.1)] }));
        s.take_result(&json!({ "neighbors": [n(1503, 0.2), n(5000, 0.05)] }));
        let m = model(&s);
        assert_eq!(m.moments.len(), 3, "1500 and 1503 are one moment");
        assert_eq!(
            (m.moments[0].0.hits, m.moments[0].0.at),
            (2, 1503),
            "found twice, its closest epoch"
        );
        assert_eq!(m.moments[0].1.as_deref(), Some("a.csv"));
        assert_eq!(m.moments[1].0.at, 5000, "then the closest");
        assert_eq!(m.moments[1].1, None, "in no recording known");
        assert_eq!(m.moments[0].0.labels, vec!["coding".to_string()]);
    }

    /// Typing searches the words (labels, screenshots) once it pauses, not
    /// the brain; the same words twice, once.
    #[test]
    fn typing_searches_the_words_when_it_pauses() {
        let mut s = State {
            query: "focus".into(),
            ..State::default()
        };
        s.query_changed();
        let now = std::time::Instant::now();
        assert!(s.tick(now).is_empty(), "still typing");
        let sent = s.tick(now + TYPING + std::time::Duration::from_millis(1));
        assert_eq!(sent.len(), 2, "labels and screenshots: {sent:?}");
        assert!(!sent.iter().any(|r| matches!(r, Request::Stream { .. })));
        s.query_changed();
        assert!(
            s.tick(now + 2 * TYPING + std::time::Duration::from_secs(1)).is_empty(),
            "same words"
        );
        s.query = String::new();
        s.query_changed();
        assert!(s.tick(now + 3 * TYPING + std::time::Duration::from_secs(2)).is_empty());
        assert!(s.text.is_none() && !s.text_pending, "words gone: their sections go");
    }

    /// A finished search with moments found asks for the stretch and them
    /// laid out by UMAP; nothing found, nothing asked.
    #[test]
    fn a_finished_search_asks_for_its_map() {
        let mut s = State::default();
        s.update(Msg::Search);
        let (start, end) = s.eeg_window.unwrap();
        s.streamed(&event(
            json!({ "kind": "result", "entry": { "timestamp_unix": end, "neighbors": [
            { "timestamp_unix": 1000, "distance": 0.1 }, { "timestamp_unix": 4000, "distance": 0.2 },
        ] } }),
        ));
        let done = Streamed {
            tag: EEG_TAG,
            event: StreamEvent::Done,
        };
        assert!(s.streamed(&done).is_empty(), "the body has not answered yet");
        s.receive(
            &[Fetched::Json {
                tag: T_BODY,
                value: json!({ "results": [] }),
            }],
            None,
        );
        let sent = s.ask_map();
        let [Request::Stream { path, body, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert!(path.contains("umap-all"));
        assert_eq!(
            (body["startUtc"].as_i64(), body["endUtc"].as_i64()),
            (Some(start), Some(end))
        );
        assert_eq!(body["eegFound"], json!([1000, 4000]));
        assert!(s.map_pending);
        assert!(s.ask_map().is_empty(), "once a search");
        // Its kinds stream in, each a cloud.
        s.streamed(&Streamed {
            tag: MAP_TAG,
            event: StreamEvent::Data(json!({ "kind": "eeg", "points": [{ "x": 1, "y": 2, "z": 3, "hit": true }] })),
        });
        s.streamed(&Streamed {
            tag: MAP_TAG,
            event: StreamEvent::Data(json!({ "kind": "images", "points": [], "reason": "too_few" })),
        });
        s.streamed(&Streamed {
            tag: MAP_TAG,
            event: StreamEvent::Done,
        });
        let m = model(&s);
        assert!(!m.map_pending);
        assert_eq!(
            m.map.iter().map(|(k, _)| *k).collect::<Vec<_>>(),
            vec!["images", "eeg"],
            "in their order"
        );
        assert_eq!(m.map[1].1.points, vec![([1.0, 2.0, 3.0], true)]);
        assert!(!map_el(&m).is_empty());
    }

    /// A found point is joined to each other kind's point at the same moment
    /// (a label to the moments it covers), not to ones further off; in the
    /// brain's cloud, a searched moment to those it found.
    #[test]
    fn the_map_joins_the_same_moment_across_kinds() {
        let cloud = |pts: &[(bool, (f64, f64))]| MapCloud {
            points: pts.iter().map(|(h, _)| ([0.0; 3], *h)).collect(),
            times: pts.iter().map(|(_, t)| *t).collect(),
            shared: false,
            pairs: None,
            labels: vec![],
            files: vec![],
            clusters: vec![],
            reason: None,
        };
        let mut map = std::collections::HashMap::new();
        map.insert(
            "eeg".to_string(),
            cloud(&[(true, (100.0, 100.0)), (false, (200.0, 200.0)), (false, (300.0, 300.0))]),
        );
        map.insert(
            "body".to_string(),
            cloud(&[(false, (102.0, 102.0)), (false, (500.0, 500.0))]),
        );
        map.insert("text".to_string(), cloud(&[(false, (90.0, 150.0))]));
        let eeg = vec![json!({ "timestamp_unix": 200, "neighbors": [{ "timestamp_unix": 300 }] })];
        let l = links(&map, &eeg);
        let has = |from: (&str, usize), to: (&str, usize), aligned: bool| {
            l.iter().any(|x| x.from == from && x.to == to && x.aligned == aligned)
        };
        assert!(has(("eeg", 0), ("body", 0), true), "2 s apart: one moment {l:?}");
        assert!(has(("eeg", 0), ("text", 0), true), "inside the label's stretch");
        assert!(!l.iter().any(|x| x.to == ("body", 1)), "500 is no moment of these");
        assert!(has(("eeg", 1), ("eeg", 2), false), "searched to found");
        assert!(l.len() <= MOST_LINKS);
    }

    /// Hovering a screenshot asks for its thumbnail once and keeps it;
    /// hovering a label asks for nothing; the card says what the point is.
    #[test]
    fn hovering_a_point_says_what_it_is() {
        let mut s = State::default();
        let cloud = |label: &str, file: &str| MapCloud {
            points: vec![([0.0; 3], true)],
            times: vec![(100.0, 100.0)],
            labels: vec![label.into()],
            files: vec![file.into()],
            clusters: vec![Some(2)],
            ..MapCloud::default()
        };
        s.map
            .insert("images".into(), cloud("Editor — notes.md", "20261223/a.webp"));
        s.map.insert("text".into(), cloud("deep focus", ""));
        let sent = s.update(Msg::Hover(Some(("images", 0))));
        assert!(format!("{sent:?}").contains("map-thumb"), "{sent:?}");
        assert!(s.update(Msg::Hover(Some(("images", 0)))).is_empty(), "the same point");
        assert!(
            s.update(Msg::Hover(Some(("text", 0)))).is_empty(),
            "a label has no picture"
        );
        s.update(Msg::Hover(Some(("images", 0))));
        // (a 1x1 PNG)
        let png = {
            let mut out = std::io::Cursor::new(vec![]);
            let img = threers::encode_png(1, 1, &[255, 0, 0, 255]);
            out.get_mut().extend(img);
            out.into_inner()
        };
        use base64::Engine as _;
        s.receive(
            &[Fetched::Json {
                tag: T_THUMB,
                value: json!({ "png": base64::engine::general_purpose::STANDARD.encode(png) }),
            }],
            None,
        );
        assert!(
            s.thumb
                .as_ref()
                .is_some_and(|(f, p)| f == "20261223/a.webp" && p.is_some())
        );
        assert!(hover_card(&model(&s)).is_some());
        s.update(Msg::Hover(None));
        assert!(hover_card(&model(&s)).is_none());
    }

    /// Clouds are fitted into their own box, round their centre.
    #[test]
    fn a_cloud_is_fitted_into_its_box() {
        let pts: Vec<([f32; 3], bool)> = (0..100).map(|i| ([i as f32, -(i as f32), 5.0], i == 3)).collect();
        let out = fit_cloud(&pts, 0.5, 0.2);
        assert!(
            out.iter()
                .all(|(p, _)| (p[0] - 0.5).abs() <= 0.2 + 1e-6 && p[1].abs() <= 0.2 + 1e-6)
        );
        assert!(out[3].1, "found stays found");
    }

    /// One search asks every kind, over one stretch: the brain's and the
    /// body's always, the labels and screenshots when words are typed.
    #[test]
    fn one_search_asks_every_kind() {
        let paths = |sent: &[Request]| -> Vec<String> {
            sent.iter()
                .map(|r| match r {
                    Request::Stream { path, .. } => path.to_string(),
                    other => format!("{other:?}"),
                })
                .collect()
        };
        let mut s = State {
            query: "focus".into(),
            ..State::default()
        };
        let sent = paths(&s.update(Msg::Submit));
        assert_eq!(sent.len(), 4, "{sent:?}");
        for p in [
            "search/eeg/stream",
            "search/body",
            "labels/search",
            "screenshot/search-text",
        ] {
            assert!(sent.iter().any(|s| s.contains(p)), "{p} in {sent:?}");
        }
        assert!(s.text_pending && s.images_pending && s.body_pending && s.searching);
        // No screenshot embedded: none asked for.
        let mut s = State {
            query: "focus".into(),
            stats: Some(json!({ "screenshot_embedded": 0 })),
            ..State::default()
        };
        let sent = paths(&s.update(Msg::Submit));
        assert!(!sent.iter().any(|p| p.contains("search-text")), "{sent:?}");
        let mut s = State::default();
        let sent = paths(&s.update(Msg::Submit));
        assert_eq!(sent.len(), 2, "nothing typed: brain and body only: {sent:?}");
        // The body's condition changed after a search: it alone, again.
        let again = s.update(Msg::Below(true));
        assert!(matches!(&again[..], [Request::Fetch(_)]), "{again:?}");
    }

    #[test]
    fn text_search_reads_the_results_wrapper() {
        let mut s = State::default();
        let labels = |sent: Vec<Request>| {
            sent.iter()
                .filter(|r| format!("{r:?}").contains("labels/search"))
                .count()
        };
        assert_eq!(labels(s.update(Msg::Search)), 0, "nothing typed");
        s.query = "focus".into();
        assert_eq!(labels(s.update(Msg::Search)), 1);
        s.receive(
            &[Fetched::Json {
                tag: T_TEXT,
                value: json!({ "results": [{ "text": "deep focus", "distance": 0.25 }] }),
            }],
            None,
        );
        assert_eq!(s.text.as_ref().unwrap().len(), 1);
        assert!(!s.text_pending);
    }

    /// Without the EEG model's weights, a search that finds no embeddings
    /// says why; with them (or on their way) it does not, nor before one.
    #[test]
    fn no_eeg_model_is_said_instead_of_nothing_found() {
        let mut s = State::default();
        s.receive(
            &[Fetched::Json {
                tag: T_MODEL,
                value: json!({ "weights_found": false }),
            }],
            None,
        );
        assert!(!eeg_model_missing(&model(&s)), "not before a search");
        s.eeg_started = Some(json!({ "query_count": 0 }));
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
        // Nothing recorded in the stretch searched: not the model's fault.
        s.receive(&[status(false, false)], None);
        s.eeg_started = Some(json!({ "query_count": 0 }));
        s.eeg_window = Some((5000, 6000));
        s.last_recording = Some((1000, 2000));
        assert!(!eeg_model_missing(&model(&s)), "nothing recorded then");
        s.last_recording = Some((5500, 5900));
        assert!(eeg_model_missing(&model(&s)), "recorded then, and no model");
        // Embeddings found (made before the weights went): no card.
        s.receive(&[status(false, false)], None);
        s.eeg_started = Some(json!({ "query_count": 12 }));
        assert!(!eeg_model_missing(&model(&s)));
        assert_eq!(
            (distance(0.00011), distance(0.25), distance(0.0)),
            ("1.1e-4".into(), "0.250".to_string(), "0.000".into())
        );
        assert!(!view(&model(&s)).is_empty());
    }

    /// The newest recording of 30 s or more is offered when a stretch has
    /// none, and searching it asks for exactly its time.
    #[test]
    fn an_empty_stretch_offers_the_last_recording() {
        let mut s = State::default();
        s.receive(
            &[Fetched::Json {
                tag: T_RECORDINGS,
                value: json!([
                    { "session_start_utc": 100, "session_end_utc": 700 },
                    { "session_start_utc": 900, "session_end_utc": 905 },
                    { "session_start_utc": 800, "session_end_utc": 850 },
                    { "session_start_utc": 1000, "session_end_utc": 1900, "embedded": 0 },
                ]),
            }],
            None,
        );
        assert_eq!(s.last_recording, Some((800, 850)), "the newest long enough");
        let sent = s.update(Msg::SearchRange(800, 850));
        let [Request::Stream { body, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(
            (body["startUtc"].as_i64(), body["endUtc"].as_i64()),
            (Some(800), Some(850))
        );
        assert_eq!(s.eeg_window, Some((800, 850)));
    }

    /// With nothing in the window offered, the newest recording is chosen,
    /// and searched; a window picked by hand stays.
    #[test]
    fn an_old_recording_is_the_window_unless_one_was_picked() {
        let recs = json!([{ "session_start_utc": 1000, "session_end_utc": 2000 }]);
        let got = |s: &mut State| {
            s.receive(
                &[Fetched::Json {
                    tag: T_RECORDINGS,
                    value: recs.clone(),
                }],
                None,
            );
        };
        let mut s = State::default();
        got(&mut s);
        assert_eq!(s.minutes, LAST_RECORDING);
        let sent = s.update(Msg::Submit);
        let Some(Request::Stream { body, .. }) = sent.iter().find(|r| matches!(r, Request::Stream { .. })) else {
            panic!("{sent:?}")
        };
        assert_eq!(
            (body["startUtc"].as_i64(), body["endUtc"].as_i64()),
            (Some(1000), Some(2000))
        );
        let mut s = State::default();
        s.update(Msg::Last(30));
        got(&mut s);
        assert_eq!(s.minutes, 30, "picked by hand");
    }

    #[test]
    fn text_search_asks_for_one_row_per_text() {
        let mut s = State {
            query: "focus".into(),
            ..State::default()
        };
        let sent = s.update(Msg::Search);
        let Some(f) = sent.iter().find(|r| format!("{r:?}").contains("labels/search")) else {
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
