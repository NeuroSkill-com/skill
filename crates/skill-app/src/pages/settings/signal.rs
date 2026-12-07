// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Advanced → Raw signal: the EEG as it arrives, each channel's
//! last seconds as a trace, its power by frequency and its share in each
//! band, for checking a recording as Mind Monitor or the OpenBCI GUI would.
//! The samples come from the daemon's event stream (`EegSample`),
//! subscribed to while the tab is open, and are filtered as they come (a
//! band-pass, a mains notch: the choices above the pictures); the pictures
//! are drawn again ten times a second in place.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use threers::math::Vector2;
use threers::ui::environment::Token;
use threers::ui::image::Image;
use threers::ui::view::{button, hstack, inset_group, segmented, text, vstack};
use threers::ui::{Role, Semantics};

use crate::i18n::{t, tf};
use crate::widgets::{self, El, muted_el};

mod dsp;
mod paint;
mod replay;
mod save;
use dsp::*;
use paint::*;
pub use replay::*;
use save::*;

/// The most seconds kept (the longest window).
const KEEP: f64 = 30.0;
/// The highest frequency shown, Hz.
const TOP_HZ: f64 = 50.0;
/// The bands, slow to fast: name and edges, Hz.
const BANDS: [(&str, f64, f64); 5] = [
    ("δ", 1.0, 4.0),
    ("θ", 4.0, 8.0),
    ("α", 8.0, 13.0),
    ("β", 13.0, 30.0),
    ("γ", 30.0, 45.0),
];

/// A mark: when (unix seconds), what it is called, its label once saved.
#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    pub at: f64,
    pub text: String,
    pub id: Option<i64>,
}

/// The answer to a mark's label being made: its id.
const T_MARK: &str = "signal.mark";

/// The marks' labels as they are saved (wherever the page is).
pub fn receive(fetched: &[crate::daemon::Fetched]) {
    feed().receive(fetched);
}

impl Feed {
    /// What came that is this screen's: a recording's window, a mark's id.
    fn receive(&self, fetched: &[crate::daemon::Fetched]) {
        for f in fetched {
            // A recording's window: what is drawn, as if it had streamed in.
            if let crate::daemon::Fetched::Called {
                tag: tag @ (T_RAW | T_RAW_BESIDE),
                response,
            } = f
                && response["ok"] == true
            {
                let beside = *tag == T_RAW_BESIDE;
                let cols: Vec<VecDeque<f32>> = (response["data"].as_array().into_iter().flatten())
                    .map(|c| {
                        c.as_array()
                            .into_iter()
                            .flatten()
                            .map(|v| v.as_f64().unwrap_or(0.0) as f32)
                            .collect()
                    })
                    .collect();
                let names: Vec<String> = (response["channels"].as_array().into_iter().flatten())
                    .filter_map(|n| n.as_str().map(str::to_string))
                    .collect();
                let read = |key: &str| -> Vec<(f64, String)> {
                    (response[key].as_array().into_iter().flatten())
                        .filter_map(|l| Some((l["at"].as_f64()?, l["text"].as_str().unwrap_or("").to_string())))
                        .collect()
                };
                let labels = read("labels");
                // (all its labels: with the first windows only)
                let all_labels = response["allLabels"].is_array().then(|| read("allLabels"));
                // (how fast its samples came, by the clock, and its stated rate)
                let rate = response["rate"].as_f64().filter(|r| *r > 0.0);
                let clock = rate.and_then(|rate| {
                    let span = response["firstUtc"].as_f64().zip(response["lastUtc"].as_f64());
                    Some((pace(rate, span, cols.first().map_or(0, VecDeque::len))?, rate))
                });
                if let Ok(mut r) = self.replay.lock()
                    && let Some(r) = r.as_mut()
                {
                    if beside {
                        if let Some(b) = r.beside.as_deref_mut() {
                            b.channels = names;
                            b.labels = labels;
                            if let Some(all) = all_labels {
                                (b.all_labels, b.labels_read) = (all, true);
                            }
                            b.clock = clock.or(b.clock);
                            b.off_rate = off_rate_now(b.off_rate, clock);
                        }
                    } else {
                        if let Ok(mut n) = self.names.lock() {
                            n.clone_from(&names);
                        }
                        r.channels = names;
                        r.labels = labels;
                        if let Some(all) = all_labels {
                            (r.all_labels, r.labels_read) = (all, true);
                        }
                        r.clock = clock.or(r.clock);
                        r.off_rate = off_rate_now(r.off_rate, clock);
                    }
                }
                let lead = (response["firstUtc"].as_f64())
                    .zip(response["fromUtc"].as_f64())
                    .map_or(0.0, |(first, from)| (first - from).max(0.0));
                if let Ok(mut ring) = if beside { self.beside.lock() } else { self.ring.lock() } {
                    ring.lead = Some(lead);
                    ring.rate = rate.unwrap_or(ring.rate);
                    ring.pace = clock.map(|(pace, _)| pace);
                    ring.raw = cols;
                    ring.made_for = None;
                    ring.refilter(&self.options.lock().map(|o| *o).unwrap_or_default());
                }
                continue;
            }
            if let crate::daemon::Fetched::Called { tag: T_MARK, response } = f
                && let Some(id) = response["id"].as_i64()
                && let Ok(mut marks) = self.marks.lock()
                && let Some(m) = marks.iter_mut().rev().find(|m| m.id.is_none())
            {
                m.id = Some(id);
            }
        }
    }
}

/// What is shown, and how it is filtered (kept between runs, but Pause).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Options {
    /// Seconds across: 5, 10 or 30.
    pub seconds: u32,
    /// Each row ± this many µV; 0: each row fitted to its signal.
    pub scale: u32,
    /// 1–45 Hz band-pass.
    pub band: bool,
    /// Mains notch, Hz (0: none).
    pub notch: u32,
    /// The pictures held still (the samples still come).
    #[serde(skip)]
    pub paused: bool,
}

/// Where the choices are kept: beside the app's other files.
fn saved_path() -> Option<std::path::PathBuf> {
    Some(crate::single::dir()?.join("raw-signal.json"))
}

fn load() -> Option<Options> {
    serde_json::from_slice(&std::fs::read(saved_path()?).ok()?).ok()
}

fn save(o: &Options) {
    if let (Some(path), Ok(json)) = (saved_path(), serde_json::to_vec_pretty(o)) {
        let _ = path.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(path, json);
    }
}

/// The mains frequency the EXG settings filter out (50, 60, or 0: none).
fn mains(filter: &serde_json::Value) -> u32 {
    match filter["notch"].as_str() {
        Some("Hz50") => 50,
        Some("Hz60") => 60,
        _ => 0,
    }
}

impl Default for Options {
    fn default() -> Self {
        Options {
            seconds: 5,
            scale: 0,
            band: true,
            notch: 0,
            paused: false,
        }
    }
}

/// The samples arrived lately, by channel: as they came, and filtered.
#[derive(Default)]
struct Ring {
    raw: Vec<VecDeque<f32>>,
    shown: Vec<VecDeque<f32>>,
    chains: Vec<Chain>,
    rate: f64,
    /// The filters the chains were made for (band, notch, rate).
    made_for: Option<(bool, u32, u64)>,
    /// A recording's window: the seconds into it its samples begin (drawn
    /// from there, not up to the right edge as live ones are).
    lead: Option<f64>,
    /// A recording's window: how many samples a second came, by the clock
    /// (drawn so; `rate` if not known).
    pace: Option<f64>,
}

impl Ring {
    /// `samples`, one of its rows, to draw or save.
    fn row<'a>(&self, samples: &'a VecDeque<f32>) -> Row<'a> {
        (
            samples,
            self.rate,
            self.lead.map(|l| (l, self.pace.unwrap_or(self.rate))),
        )
    }

    /// The filters as `o` asks, the kept samples filtered again through them.
    fn refilter(&mut self, o: &Options) {
        let key = (o.band, o.notch, self.rate.to_bits());
        if self.made_for == Some(key) && self.chains.len() == self.raw.len() {
            return;
        }
        self.made_for = Some(key);
        self.chains = vec![Chain::new(o, self.rate); self.raw.len()];
        self.shown = (self.raw.iter().zip(&mut self.chains))
            .map(|(raw, c)| raw.iter().map(|&x| c.run(f64::from(x)) as f32).collect())
            .collect();
    }

    fn push(&mut self, values: &[f32], o: &Options) {
        if self.raw.len() != values.len() {
            self.raw = vec![VecDeque::new(); values.len()];
            self.made_for = None;
        }
        self.refilter(o);
        let keep = (self.rate.max(1.0) * KEEP) as usize;
        let rows = self.raw.iter_mut().zip(&mut self.shown).zip(&mut self.chains);
        for (((raw, shown), c), &v) in rows.zip(values) {
            raw.push_back(v);
            shown.push_back(c.run(f64::from(v)) as f32);
            for q in [raw, shown] {
                while q.len() > keep {
                    q.pop_front();
                }
            }
        }
    }
}

/// How many samples a second came, `n` of them from the first to the last
/// of `span` (unix seconds): a recording's clock may run a little off its
/// stated `rate` (a slow virtual device). Far off (a gap), not known.
fn pace(rate: f64, span: Option<(f64, f64)>, n: usize) -> Option<f64> {
    let (first, last) = span?;
    let pace = (n as f64 - 1.0) / (last - first);
    (n >= 2 && last > first && (pace / rate - 1.0).abs() <= 0.1).then_some(pace)
}

struct Feed {
    ring: Mutex<Ring>,
    /// The window of the recording drawn beside the one looked back at.
    beside: Mutex<Ring>,
    options: Mutex<Options>,
    /// Each channel's contact, as the status said last.
    quality: Mutex<Vec<String>>,
    /// Asked for (the tab was drawn) lately, in unix seconds.
    wanted: AtomicU64,
    running: AtomicBool,
    /// The pictures drawn last (off the window's thread), not yet shown.
    drawn: Mutex<Option<Frame>>,
    /// The channels' names, as last shown (live or a recording's).
    names: Mutex<Vec<String>>,
    /// The marks made here: lines on the traces, a list to rename them in.
    marks: Mutex<Vec<Mark>>,
    /// A mark being renamed: its label's id, and its name as typed.
    renaming: Mutex<Option<(i64, String)>>,
    /// Its box is to take the focus when next drawn (just opened).
    focus_rename: AtomicBool,
    /// A recording looked back at, in place of the live stream.
    replay: Mutex<Option<Replay>>,
    /// It plays (a second a second), and since when it last stepped.
    playing: AtomicBool,
    stepped: Mutex<Option<std::time::Instant>>,
    /// Where each recording looked back at was left (this run): it opens
    /// there again.
    positions: Mutex<std::collections::HashMap<String, f64>>,
    /// Its window moved (by the slider) and when: read once it rests.
    moved: Mutex<Option<std::time::Instant>>,
    /// What the next mark is called, as typed.
    mark_name: Mutex<String>,
    drawing: AtomicBool,
}

fn feed() -> &'static Feed {
    static FEED: std::sync::OnceLock<Feed> = std::sync::OnceLock::new();
    FEED.get_or_init(|| Feed::new(load().unwrap_or_default()))
}

impl Feed {
    /// No rows of what was shown (live or a recording's window): those to
    /// come may be of other channels.
    fn clear_rings(&self) {
        for ring in [&self.ring, &self.beside] {
            if let Ok(mut ring) = ring.lock() {
                *ring = Ring::default();
            }
        }
    }

    fn new(options: Options) -> Feed {
        Feed {
            ring: Mutex::new(Ring::default()),
            beside: Mutex::new(Ring::default()),
            options: Mutex::new(options),
            quality: Mutex::new(vec![]),
            wanted: AtomicU64::new(0),
            running: AtomicBool::new(false),
            drawn: Mutex::new(None),
            marks: Mutex::new(vec![]),
            names: Mutex::new(vec![]),
            renaming: Mutex::new(None),
            focus_rename: AtomicBool::new(false),
            replay: Mutex::new(None),
            playing: AtomicBool::new(false),
            stepped: Mutex::new(None),
            moved: Mutex::new(None),
            positions: Mutex::new(std::collections::HashMap::new()),
            mark_name: Mutex::new(String::new()),
            drawing: AtomicBool::new(false),
        }
    }
}

fn options() -> Options {
    feed().options.lock().map(|o| *o).unwrap_or_default()
}

/// Changes what is shown; the samples kept are filtered again at once.
fn set_options(change: impl FnOnce(&mut Options)) {
    let f = feed();
    let o = match f.options.lock() {
        Ok(mut o) => {
            change(&mut o);
            *o
        }
        Err(_) => return,
    };
    save(&o);
    for ring in [&f.ring, &f.beside] {
        if let Ok(mut r) = ring.lock() {
            r.refilter(&o);
        }
    }
}

fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Keeps the samples coming while the tab is shown (at `rate` Hz); the
/// stream is let go a few seconds after it last was.
pub fn want(rate: f64) {
    let f = feed();
    f.wanted.store(now_s(), Ordering::Relaxed);
    if let Ok(mut r) = f.ring.lock()
        && rate > 0.0
        && r.rate != rate
    {
        r.rate = rate;
        r.made_for = None;
    }
    // The pictures drawn ten times a second on a thread of their own (a big
    // cap's take a good part of a frame), for as long as the tab is shown.
    if !f.drawing.swap(true, Ordering::SeqCst) {
        std::thread::Builder::new()
            .name("raw-signal-draw".into())
            .spawn(|| {
                let f = feed();
                while now_s().saturating_sub(f.wanted.load(Ordering::Relaxed)) < 4 {
                    let o = options();
                    if !o.paused
                        && let Some(frame) = draw(&o, W, BW, ROW, TALLEST)
                        && let Ok(mut slot) = f.drawn.lock()
                    {
                        *slot = Some(frame);
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                f.drawing.store(false, Ordering::SeqCst);
            })
            .ok();
    }
    if f.running.swap(true, Ordering::SeqCst) {
        return;
    }
    let base = crate::daemon::DaemonClient::from_env().base_url().to_string();
    std::thread::Builder::new()
        .name("raw-signal".into())
        .spawn(move || {
            follow(&base);
            feed().running.store(false, Ordering::SeqCst);
        })
        .ok();
}

/// The daemon's events, `EegSample` asked for, into the ring until no one looks.
fn follow(base: &str) {
    // Never chosen here: the notch the EXG settings use.
    if load().is_none()
        && let Ok(filter) = crate::daemon::DaemonClient::from_env().get::<serde_json::Value>(super::exg::FILTER_PATH)
        && let Ok(mut o) = feed().options.lock()
    {
        o.notch = mains(&filter);
    }
    let Ok(token) = crate::daemon::load_token() else { return };
    let Ok((mut socket, _)) = tungstenite::connect(crate::events::url(base, &token)) else {
        return;
    };
    let ask = serde_json::json!({ "command": "subscribe", "events": ["EegSample"] }).to_string();
    if socket.send(tungstenite::Message::Text(ask.into())).is_err() {
        return;
    }
    if let tungstenite::stream::MaybeTlsStream::Plain(s) = socket.get_ref() {
        let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
    }
    let f = feed();
    while now_s().saturating_sub(f.wanted.load(Ordering::Relaxed)) < 4 {
        let msg = match socket.read() {
            Ok(m) => m,
            Err(tungstenite::Error::Io(e))
                if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(_) => return,
        };
        let tungstenite::Message::Text(text) = msg else {
            continue;
        };
        let Some(e) = crate::events::parse(&text) else { continue };
        if e.r#type != "EegSample" {
            continue;
        }
        let Some(values) = e.payload["channels"].as_array() else {
            continue;
        };
        let values: Vec<f32> = values.iter().map(|v| v.as_f64().unwrap_or(0.0) as f32).collect();
        let o = options();
        // (a recording looked back at: the live stream waits)
        if f.replay.lock().is_ok_and(|r| r.is_some()) {
            continue;
        }
        if let Ok(mut r) = f.ring.lock() {
            r.push(&values, &o);
        }
    }
    let _ = socket.close(None);
}

/// The live pictures: traces, then spectra beside band shares, each row a
/// channel named (with its contact) on the left; drawn again in place.
fn live(names: Vec<String>, o: Options, replaying: bool) -> El {
    const SHOWN_ROW: f32 = 60.0;
    let key = format!("signal:{names:?}:{}:{}:{replaying}", o.seconds, o.scale);
    El::host(key, move |ui, input, _, node| {
        let blank = || Image::new(1, 1, vec![0; 4]).ok();
        let (Some(a), Some(b), Some(c)) = (blank(), blank(), blank()) else {
            return;
        };
        let head = |ui: &mut threers::ui::Ui, words: String, first: bool| {
            let h = ui.add_box(node, threers::style! { font-size: 12px; font-weight: 600; margin-top: 12px; });
            if first {
                ui.update_style(h, |s| s.margin.top = 0.0);
            }
            ui.add_text(h, words);
        };
        let mut dots = vec![];
        // A row: the channels' names (with their contact), then pictures.
        let row = |ui: &mut threers::ui::Ui, dots: &mut Vec<_>| {
            let r = ui.add_box(node, threers::style! { display: flex; flex-direction: row; gap: 8px; });
            let col = ui.add_box(
                r,
                threers::style! { display: flex; flex-direction: column; flex-shrink: 0; width: 64px; },
            );
            for n in &names {
                let cell = ui.add_box(
                    col,
                    threers::style! { display: flex; flex-direction: row; align-items: center; gap: 6px; height: 60px; font-size: 11px; font-weight: 600; },
                );
                let dot = ui.add_box(
                    cell,
                    threers::style! { width: 7px; height: 7px; border-radius: 4px; flex-shrink: 0; },
                );
                dots.push(dot);
                ui.add_text(cell, n.clone());
            }
            r
        };
        // An axis under a picture: labels spread across it.
        let axis = |ui: &mut threers::ui::Ui, labels: &[String], right: f32| {
            let a = ui.add_box(
                node,
                threers::style! { display: flex; flex-direction: row; justify-content: space-between; margin-left: 72px; margin-top: 2px; font-size: 11px; },
            );
            ui.update_style(a, |s| s.margin.right = right);
            ui.token_style(a, &[("color", Token::SecondaryText)]);
            for l in labels {
                let t = ui.add_box(a, threers::style! { font-size: 11px; });
                ui.add_text(t, l.clone());
            }
        };
        let height = threers::ui::Length::Px(SHOWN_ROW * names.len().max(1) as f32);
        let picture = threers::style! { flex-grow: 1; min-width: 0; object-fit: fill; };
        let across = tf(
            if replaying { "app.signal.windowN" } else { "app.signal.tracesN" },
            &[("n", &o.seconds.to_string())],
        );
        head(ui, across.clone(), true);
        let r = row(ui, &mut dots);
        let traces = ui.add_image(r, picture.clone(), a.into());
        let secs = o.seconds as f32;
        // (a recording: seconds from the window's start; live: back from now)
        let ticks = if replaying {
            ["0 s".to_string(), format!("{} s", secs / 2.0), format!("{secs:.0} s")]
        } else {
            [format!("−{secs:.0} s"), format!("−{} s", secs / 2.0), t("app.signal.now")]
        };
        axis(ui, &ticks, 0.0);
        head(ui, t("app.signal.spectraHead"), false);
        let r = row(ui, &mut dots);
        let spectra = ui.add_image(r, picture, b.into());
        let bands = ui.add_image(
            r,
            threers::style! { width: 160px; flex-shrink: 0; object-fit: fill; },
            c.into(),
        );
        let hz: Vec<String> = (0..=5).map(|k| if k == 5 { "50 Hz".into() } else { (k * 10).to_string() }).collect();
        axis(ui, &hz, 168.0);
        for n in [traces, spectra, bands] {
            ui.update_style(n, |s| s.height = height);
        }
        ui.set_semantics(traces, Semantics::new(Role::Image).label(across));
        ui.set_semantics(spectra, Semantics::new(Role::Image).label(t("app.signal.spectraHead")));
        let names = names.clone();
        // (ten times a second, for as long as the page is there)
        input.every_for(node, 0.1, move |s, ui| {
            if !ui.contains(traces) {
                return;
            }
            tick_replay(s);
            let quality = feed().quality.lock().map(|q| q.clone()).unwrap_or_default();
            for (k, &d) in dots.iter().enumerate() {
                let q = quality.get(k % names.len().max(1)).map_or("", String::as_str);
                let c = quality_colour(q);
                ui.update_style(d, |s| s.background = Some([c[0], c[1], c[2], 1.0]));
            }
            // Still shown: the samples and the drawing go on (the page is
            // built again only when what it says changes, which is seldom).
            let rate = feed().ring.lock().map_or(0.0, |r| r.rate);
            want(rate);
            // (the newest drawn, if one has been since)
            let Some(f) = feed().drawn.lock().ok().and_then(|mut d| d.take()) else {
                return;
            };
            for (node, w, px) in [(traces, W, f.traces), (spectra, W, f.spectra), (bands, BW, f.bands)] {
                if let Ok(img) = Image::new(w, f.height, px) {
                    ui.set_image(node, img);
                }
            }
            // Read out: each channel's band shares, as words.
            let said: Vec<String> = (names.iter().zip(&f.shares))
                .map(|(n, s)| {
                    let parts: Vec<String> = (BANDS.iter().zip(s))
                        .map(|((b, _, _), v)| format!("{b} {:.0}%", v * 100.0))
                        .collect();
                    format!("{n}: {}", parts.join(", "))
                })
                .collect();
            ui.set_semantics(bands, Semantics::new(Role::Image).label(said.join("; ")));
        });
    })
    // (time and frequency run left to right in every language: the
    // pictures are drawn so, and their axes and names go with them)
    .css("display: flex; flex-direction: column; align-self: stretch; min-width: 0; direction: ltr")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    /// The channels' names, and how many a second.
    pub channels: Vec<String>,
    pub rate: f64,
    pub streaming: bool,
    pub options: Options,
    /// In a window of its own (no Pop out).
    pub own_window: bool,
    pub marks: Vec<Mark>,
    pub renaming: Option<(i64, String)>,
    pub replay: Option<Replay>,
    /// The recording plays on.
    pub playing: bool,
    /// When the recording under way started (unix seconds): marks say how
    /// far into it they were.
    pub recording_start: Option<f64>,
}

pub fn model(status: Option<&skill_daemon_common::StatusResponse>) -> Model {
    let streaming = status.is_some_and(|s| matches!(s.state.as_str(), "connected" | "streaming"));
    if let (Some(s), Ok(mut q)) = (status, feed().quality.lock()) {
        q.clone_from(&s.channel_quality);
    }
    if feed().replay.lock().is_ok_and(|r| r.is_none())
        && let (Some(s), Ok(mut n)) = (status, feed().names.lock())
    {
        n.clone_from(&s.channel_names);
    }
    Model {
        channels: status.map(|s| s.channel_names.clone()).unwrap_or_default(),
        rate: status.map_or(0.0, |s| s.eeg_sample_rate_hz),
        streaming,
        options: options(),
        own_window: false,
        marks: feed().marks.lock().map(|m| m.clone()).unwrap_or_default(),
        renaming: feed().renaming.lock().map(|r| r.clone()).unwrap_or_default(),
        replay: feed().replay.lock().map(|r| r.clone()).unwrap_or_default(),
        playing: feed().playing.load(Ordering::Relaxed),
        // (its file is named by its start: `exg_<unix>.csv`)
        recording_start: status.and_then(|s| s.csv_path.as_deref()).and_then(|p| {
            std::path::Path::new(p)
                .file_stem()?
                .to_str()?
                .strip_prefix("exg_")?
                .parse()
                .ok()
        }),
    }
}

/// The choices above the pictures: each changes what is shown at once.
fn controls(o: &Options, own_window: bool, live: bool) -> El {
    let pick = |label: String, el: El| {
        hstack(
            widgets::Space::S,
            [text(label).css("font-size: 12px").foreground(Token::SecondaryText), el],
        )
        .vertical_alignment(threers::ui::view::VerticalAlignment::Center)
    };
    const SECONDS: [u32; 3] = [5, 10, 30];
    const SCALES: [u32; 4] = [0, 50, 100, 200];
    const NOTCH: [u32; 3] = [0, 50, 60];
    let off = t("app.signal.off");
    let pause = if o.paused {
        t("app.signal.resume")
    } else {
        t("app.signal.pause")
    };
    type Sh = crate::shell::Shell;
    widgets::flow_el(
        [
            pick(
                t("app.signal.window"),
                segmented(
                    SECONDS.map(|s| format!("{s} s")),
                    SECONDS.iter().position(|s| *s == o.seconds),
                    |_: &mut Sh, i| set_options(|o| o.seconds = SECONDS[i]),
                ),
            ),
            pick(
                t("app.signal.scale"),
                segmented(
                    SCALES.map(|s| {
                        if s == 0 {
                            t("app.signal.auto")
                        } else {
                            format!("±{s} µV")
                        }
                    }),
                    SCALES.iter().position(|s| *s == o.scale),
                    |_: &mut Sh, i| set_options(|o| o.scale = SCALES[i]),
                ),
            ),
            pick(
                t("app.signal.filter"),
                segmented(
                    [off.clone(), "1–45 Hz".into()],
                    Some(usize::from(o.band)),
                    |_: &mut Sh, i| set_options(|o| o.band = i == 1),
                ),
            ),
            pick(
                t("app.signal.notch"),
                segmented(
                    NOTCH.map(|n| if n == 0 { off.clone() } else { format!("{n} Hz") }),
                    NOTCH.iter().position(|n| *n == o.notch),
                    |_: &mut Sh, i| set_options(|o| o.notch = NOTCH[i]),
                ),
            ),
        ]
        .into_iter()
        // (live only: holding still and marking a moment)
        .chain(
            live.then(|| {
                [
                    button(pause, |_: &mut Sh| set_options(|o| o.paused = !o.paused)),
                    // A label at this moment (a blink, a clench: to find it again),
                    // named as typed beside it; Return marks too.
                    hstack(
                        widgets::Space::S,
                        [
                            threers::ui::view::text_field(
                                t("app.signal.markName"),
                                threers::ui::binding::Binding::new(
                                    |_: &Sh| feed().mark_name.lock().map(|n| n.clone()).unwrap_or_default(),
                                    |_: &mut Sh, v: String| {
                                        if let Ok(mut n) = feed().mark_name.lock() {
                                            *n = v;
                                        }
                                    },
                                ),
                            )
                            .on_submit(mark)
                            .css("width: 160px; flex-shrink: 0"),
                            button(t("app.signal.mark"), mark).help(t("app.signal.markHelp")),
                        ],
                    )
                    .vertical_alignment(threers::ui::view::VerticalAlignment::Center),
                ]
            })
            .into_iter()
            .flatten(),
        )
        // (what is shown, kept: for a report)
        .chain([threers::ui::view::menu(
            t("app.signal.save"),
            None,
            vec![t("app.signal.savePicture"), t("app.signal.saveData")],
            |_: &mut Sh, i| {
                let saved = if i == 0 { save_picture() } else { save_data() };
                if let Some(p) = saved {
                    crate::pages::history::reveal(&p.display().to_string());
                }
            },
        )])
        // (beside other apps while recording)
        .chain((!own_window).then(|| {
            button(t("app.signal.popOut"), |s: &mut Sh| {
                s.perform(crate::pages::Action::Navigate(crate::pages::Route::Signal));
            })
        })),
    )
}

/// A label now, named as typed (else "Mark"), and a line on the traces.
fn mark(s: &mut crate::shell::Shell) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    let typed = feed()
        .mark_name
        .lock()
        .map(|mut n| std::mem::take(&mut *n))
        .unwrap_or_default();
    let text = if typed.trim().is_empty() {
        t("app.signal.markLabel")
    } else {
        typed.trim().to_string()
    };
    if let Ok(mut m) = feed().marks.lock() {
        m.push(Mark {
            at: now,
            text: text.clone(),
            id: None,
        });
        // (the last few: a list, not a log)
        let extra = m.len().saturating_sub(MARKS_KEPT);
        m.drain(..extra);
    }
    s.send(
        crate::daemon::Request::post(
            "/v1/labels",
            serde_json::json!({ "text": text, "context": "", "labelStartUtc": now as i64 }),
        )
        .tagged(T_MARK),
    );
}

/// The box to rename a mark in, when it has just opened (to type in at once).
pub fn take_focus(ui: &threers::ui::Ui, under: threers::ui::NodeId) -> Option<threers::ui::NodeId> {
    if !feed().focus_rename.swap(false, Ordering::SeqCst) {
        return None;
    }
    let name = t("app.signal.newName");
    let mut stack = vec![under];
    while let Some(n) = stack.pop() {
        if ui
            .semantics(n)
            .is_some_and(|s| s.role == Role::TextBox && s.label.as_deref() == Some(name.as_str()))
        {
            return Some(n);
        }
        stack.extend_from_slice(ui.children(n));
    }
    None
}

/// How many marks the list keeps.
const MARKS_KEPT: usize = 8;

/// The marks made, newest first: each a name and a time, a menu to rename
/// or delete it (its label), or the box to rename it in.
fn marks_list(marks: &[Mark], renaming: &Option<(i64, String)>, recording_start: Option<f64>) -> El {
    use crate::daemon::{Fetch, Method, Request};
    type Sh = crate::shell::Shell;
    // (a name used more than once: numbered, in the order made)
    let numbered: Vec<String> = marks
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let same = marks.iter().filter(|o| o.text == m.text).count();
            let nth = marks[..=i].iter().filter(|o| o.text == m.text).count();
            if same > 1 {
                format!("{} ({nth})", m.text)
            } else {
                m.text.clone()
            }
        })
        .collect();
    let rows = marks.iter().zip(numbered).rev().map(|(m, shown)| {
        let mut when = chrono::DateTime::from_timestamp(m.at as i64, 0)
            .map(|d| d.with_timezone(&chrono::Local).format("%H:%M:%S").to_string())
            .unwrap_or_default();
        // (and how far into the recording: what to look for in History)
        if let Some(start) = recording_start.filter(|s| m.at >= *s) {
            let into = (m.at - start) as u64;
            when = format!("{when} · +{}:{:02}", into / 60, into % 60);
        }
        let id = m.id;
        if let (Some(id), Some((editing, _))) = (id, renaming)
            && id == *editing
        {
            let save = move |s: &mut Sh| {
                let Some((id, text)) = feed().renaming.lock().ok().and_then(|mut r| r.take()) else {
                    return;
                };
                let text = text.trim().to_string();
                if text.is_empty() {
                    return;
                }
                if let Ok(mut marks) = feed().marks.lock() {
                    marks
                        .iter_mut()
                        .filter(|m| m.id == Some(id))
                        .for_each(|m| m.text = text.clone());
                }
                s.send(Request::Call {
                    method: Method::Put,
                    path: format!("/v1/labels/{id}"),
                    body: serde_json::json!({ "text": text, "context": "" }),
                    tag: None,
                    then: vec![Fetch::Labels],
                });
            };
            return hstack(
                widgets::Space::S,
                [
                    threers::ui::view::text_field(
                        t("app.signal.newName"),
                        threers::ui::binding::Binding::new(
                            |_: &Sh| {
                                feed()
                                    .renaming
                                    .lock()
                                    .ok()
                                    .and_then(|r| r.as_ref().map(|(_, t)| t.clone()))
                                    .unwrap_or_default()
                            },
                            |_: &mut Sh, v: String| {
                                if let Ok(mut r) = feed().renaming.lock()
                                    && let Some((_, t)) = r.as_mut()
                                {
                                    *t = v;
                                }
                            },
                        ),
                    )
                    .on_submit(save)
                    .css("width: 180px; flex-shrink: 0"),
                    button(t("labels.saveEdit"), save).button_style(threers::ui::components::ButtonKind::Primary),
                    button(t("common.cancel"), |_: &mut Sh| {
                        if let Ok(mut r) = feed().renaming.lock() {
                            *r = None;
                        }
                    })
                    .button_style(threers::ui::components::ButtonKind::Plain),
                ],
            )
            .vertical_alignment(threers::ui::view::VerticalAlignment::Center);
        }
        let name = m.text.clone();
        let more = threers::ui::view::menu(
            t("app.chat.more"),
            Some(widgets::MORE_ICON),
            vec![t("labels.edit"), t("history.delete")],
            move |s: &mut Sh, i| {
                // (not saved yet: nothing to rename or delete)
                let Some(id) = id else { return };
                if i == 0 {
                    if let Ok(mut r) = feed().renaming.lock() {
                        *r = Some((id, name.clone()));
                    }
                    feed().focus_rename.store(true, Ordering::SeqCst);
                    return;
                }
                if let Ok(mut marks) = feed().marks.lock() {
                    marks.retain(|m| m.id != Some(id));
                }
                s.send(Request::Call {
                    method: Method::Delete,
                    path: format!("/v1/labels/{id}"),
                    body: serde_json::Value::Null,
                    tag: None,
                    then: vec![Fetch::Labels],
                });
            },
        );
        hstack(
            widgets::Space::S,
            [
                text(shown).bold().css("font-size: 13px"),
                text(when).css("font-size: 12px").foreground(Token::SecondaryText),
                more,
            ],
        )
        .vertical_alignment(threers::ui::view::VerticalAlignment::Center)
    });
    vstack(widgets::Space::XS, rows)
        .alignment(threers::ui::view::HorizontalAlignment::Leading)
        .semantics(Semantics::new(Role::List).label(t("app.signal.marks")))
}

/// The bands' colours and edges, once for every row.
fn legend() -> El {
    widgets::flow_el(BANDS.iter().enumerate().map(|(i, (name, lo, hi))| {
        let c = widgets::color::RAMP(i);
        let swatch = format!(
            "width: 10px; height: 10px; border-radius: 3px; background: rgb({:.0},{:.0},{:.0})",
            c[0] * 255.0,
            c[1] * 255.0,
            c[2] * 255.0
        );
        hstack(
            widgets::Space::XS,
            [
                vstack(0.0, Vec::<El>::new())
                    .css(&swatch)
                    .semantics(Semantics::new(Role::Generic).hidden()),
                text(format!("{name} {lo:.0}–{hi:.0} Hz")).css("font-size: 11px"),
            ],
        )
        .vertical_alignment(threers::ui::view::VerticalAlignment::Center)
    }))
}

pub fn view(m: &Model) -> Vec<El> {
    if let Some(r) = &m.replay {
        return replay_view(m, r);
    }
    if !m.streaming || m.channels.is_empty() {
        return vec![inset_group(
            "",
            [
                muted_el(t("app.signal.none")),
                widgets::next_steps(&[crate::pages::Route::Dashboard, crate::pages::Route::VirtualDevices]),
            ],
        )];
    }
    want(m.rate);
    let o = &m.options;
    let scale = if o.scale == 0 {
        t("app.signal.fitted")
    } else {
        tf("app.signal.fixed", &[("uv", &o.scale.to_string())])
    };
    vec![controls(o, m.own_window, true)]
        .into_iter()
        .chain((!m.marks.is_empty()).then(|| {
            inset_group(
                t("app.signal.marks"),
                [marks_list(&m.marks, &m.renaming, m.recording_start)],
            )
        }))
        .chain([
            inset_group("", [live(m.channels.clone(), *o, false), legend()]),
            text(format!(
                "{} · {:.0} Hz · {scale} · {}",
                m.channels.join(" · "),
                m.rate,
                t("app.signal.spectraNote")
            ))
            .css("font-size: 11px")
            .foreground(Token::SecondaryText)
            .wraps(),
        ])
        .collect()
}

#[cfg(test)]
mod tests;
