// SPDX-License-Identifier: GPL-3.0-only
//! History: the days with recordings, a day's sessions (when, how long, the
//! device, signal quality, size), one opened to its averages and how they
//! moved through the session (threers sparklines), and deleting one. A
//! port of the core of src/routes/history; its calendar views, heat map,
//! activity, screenshots, sleep staging, labels per session, compare and
//! BIDS export are still the Tauri app's.

use crate::prelude::*;
use std::sync::Arc;

use threers::ui::view::adaptive_grid;

use crate::widgets::{color, confirm_el};

const SESSIONS: &str = "/v1/history/sessions";
const T_STATS: &str = "history.stats";
const T_DAYS: &str = "history.days";
const T_DAY: &str = "history.day";
const T_DETAIL: &str = "history.detail";
const T_BODY: &str = "history.body";
const T_EXPORTED: &str = "history.exported";

/// The session averages shown, in order: the key in the summary, and its
/// name's i18n key.
pub const METRICS: [(&str, &str); 10] = [
    ("relaxation", "dashboard.relaxation"),
    ("engagement", "dashboard.engagement"),
    ("meditation", "dashboard.meditation"),
    ("cognitive_load", "dashboard.cognitiveLoad"),
    ("drowsiness", "dashboard.drowsiness"),
    ("mood", "dashboard.mood"),
    ("rel_alpha", "app.history.relAlpha"),
    ("rel_beta", "app.history.relBeta"),
    ("apf", "compare.apf"),
    ("hr", "dashboard.hr"),
];

/// The trends drawn: the time series' key, and its name's i18n key.
pub const TRENDS: [(&str, &str); 5] = [
    ("relaxation", "dashboard.relaxation"),
    ("engagement", "dashboard.engagement"),
    ("med", "dashboard.meditation"),
    ("ra", "sd.alpha"),
    ("rb", "sd.beta"),
];

/// `METRICS` or `TRENDS` with their names in the current language.
pub fn named<const N: usize>(table: [(&'static str, &str); N]) -> [(&'static str, String); N] {
    table.map(|(key, name)| (key, t(name)))
}

#[derive(Debug, Default)]
pub struct State {
    pub stats: Option<Value>,
    pub days: Option<Vec<Value>>,
    pub day: Option<String>,
    pub sessions: Option<Vec<Value>>,
    /// The recordings shorter than [`SHORT`] are shown (else folded away).
    pub show_short: bool,
    /// The session opened (its file), and what the daemon read of it.
    pub open: Option<String>,
    /// (thousands of rows: shared, so that telling whether it changed and
    /// handing it on cost nothing)
    pub detail: Option<Arc<Value>>,
    /// Its body signals.
    pub body: Option<Arc<Value>>,
    pub confirm_delete: Option<String>,
    /// The month the calendar shows (year, 1–12), when moved from the
    /// chosen day's.
    pub month: Option<(i32, u32)>,
    /// An export: of what (a recording's path, or [`DAY`]), under way
    /// (`None`) or where it went (or why not).
    pub export: Option<(String, Option<Result<String, String>>)>,
    /// How far the export under way has got, 0–1 (from its progress events).
    pub export_progress: Option<f64>,
    /// Asking before the day's short recordings are deleted.
    pub confirm_prune: bool,
}

/// What a whole day's export is shown under.
const DAY: &str = "day";

/// How recordings are exported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// A BIDS dataset (BrainVision files, its labels as events).
    Bids,
    /// One EDF file each.
    Edf,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Day(String),
    /// Show this month in the calendar.
    Month(i32, u32),
    Open(String),
    AskDelete(String),
    /// The session shown under its first chunk's path, and every chunk's
    /// file (a long recording rolled over into several).
    Delete(String, Vec<String>),
    CancelDelete,
    /// Export recordings: shown under `what` (a path, or [`DAY`]).
    Export {
        what: String,
        paths: Vec<String>,
        format: Format,
    },
    /// Show a file or folder in the system's file manager.
    Reveal(String),
    /// Stop the export under way.
    CancelExport,
    /// Ask before deleting the day's recordings shorter than [`SHORT`].
    AskPrune,
    CancelPrune,
    /// Delete these files (the short recordings' every chunk).
    Prune(Vec<String>),
    DismissExport,
    /// Show or fold away the recordings shorter than [`SHORT`].
    ToggleShort,
}

/// This machine's offset from UTC, as the daemon groups days by it.
fn tz_offset() -> i64 {
    i64::from(chrono::Local::now().offset().local_minus_utc())
}

fn post_read(body: Value, tag: &'static str) -> Fetch {
    Fetch::post(SESSIONS, body, tag)
}

fn day_read(key: &str) -> Fetch {
    post_read(json!({ "tzOffsetSecs": tz_offset(), "localKey": key }), T_DAY)
}

pub fn on_enter() -> Vec<Request> {
    vec![
        Request::get("/v1/history/stats", T_STATS),
        Request::Fetch(post_read(json!({ "tzOffsetSecs": tz_offset() }), T_DAYS)),
    ]
}

impl State {
    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        match msg {
            Msg::Month(y, m) => {
                self.month = Some((y, m));
                vec![]
            }
            Msg::Day(key) => {
                self.month = None;
                self.day = Some(key.clone());
                self.sessions = None;
                self.open = None;
                vec![Request::Fetch(day_read(&key))]
            }
            Msg::ToggleShort => {
                self.show_short = !self.show_short;
                vec![]
            }
            Msg::Open(path) => {
                if self.open.as_deref() == Some(&path) {
                    self.open = None;
                    return vec![];
                }
                self.open = Some(path.clone());
                self.detail = None;
                self.body = None;
                let mut reads = vec![Request::Fetch(Fetch::post(
                    "/v1/analysis/csv-metrics",
                    json!({ "csvPath": path }),
                    T_DETAIL,
                ))];
                let session = self
                    .sessions
                    .iter()
                    .flatten()
                    .find(|s| s["csv_path"].as_str() == Some(path.as_str()));
                if let Some((a, b)) =
                    session.and_then(|s| Some((s["session_start_utc"].as_i64()?, s["session_end_utc"].as_i64()?)))
                {
                    reads.push(Request::Fetch(Fetch::post(
                        "/v1/analysis/body",
                        json!({ "startUtc": a, "endUtc": b }),
                        T_BODY,
                    )));
                }
                reads
            }
            Msg::Export { what, paths, format } => {
                self.export = Some((what, None));
                self.export_progress = Some(0.0);
                let (route, body) = match format {
                    Format::Bids => (
                        "/v1/history/export/bids",
                        json!({
                            "recordings": paths,
                            "tzOffsetSecs": tz_offset(),
                            "includeEvents": true,
                            "includePpg": true,
                            "includeImu": true,
                        }),
                    ),
                    Format::Edf => (
                        "/v1/history/export/edf",
                        json!({ "recordings": paths, "tzOffsetSecs": tz_offset() }),
                    ),
                };
                vec![Request::post(route, body).tagged(T_EXPORTED)]
            }
            Msg::Reveal(path) => {
                crate::files::reveal(&path);
                vec![]
            }
            Msg::CancelExport => vec![Request::post("/v1/history/export/cancel", json!({}))],
            Msg::AskPrune => {
                self.confirm_prune = true;
                vec![]
            }
            Msg::CancelPrune => {
                self.confirm_prune = false;
                vec![]
            }
            Msg::Prune(files) => {
                self.confirm_prune = false;
                let mut then = vec![
                    Fetch::get("/v1/history/stats", T_STATS),
                    post_read(json!({ "tzOffsetSecs": tz_offset() }), T_DAYS),
                ];
                if let Some(d) = &self.day {
                    then.push(day_read(d));
                }
                let n = files.len();
                files
                    .into_iter()
                    .enumerate()
                    .map(|(i, c)| {
                        let r = Request::post("/v1/history/sessions/delete", json!({ "csvPath": c }));
                        if i + 1 == n { r.then(then.clone()) } else { r }
                    })
                    .collect()
            }
            Msg::DismissExport => {
                self.export = None;
                vec![]
            }
            Msg::AskDelete(path) => {
                self.confirm_delete = Some(path);
                vec![]
            }
            Msg::CancelDelete => {
                self.confirm_delete = None;
                vec![]
            }
            Msg::Delete(path, chunks) => {
                self.confirm_delete = None;
                if self.open.as_deref() == Some(&path) {
                    self.open = None;
                }
                let mut then = vec![
                    Fetch::get("/v1/history/stats", T_STATS),
                    post_read(json!({ "tzOffsetSecs": tz_offset() }), T_DAYS),
                ];
                if let Some(d) = &self.day {
                    then.push(day_read(d));
                }
                // Each chunk's files; the lists read again after the last.
                let n = chunks.len();
                chunks
                    .into_iter()
                    .enumerate()
                    .map(|(i, c)| {
                        let r = Request::post("/v1/history/sessions/delete", json!({ "csvPath": c }));
                        if i + 1 == n { r.then(then.clone()) } else { r }
                    })
                    .collect()
            }
        }
    }

    /// An export's progress (`bids-export-progress`, `edf-export-progress`).
    pub fn event(&mut self, e: &skill_daemon_common::EventEnvelope) {
        if matches!(e.r#type.as_str(), "bids-export-progress" | "edf-export-progress")
            && self.export.as_ref().is_some_and(|(_, done)| done.is_none())
            && let Some(f) = e.payload["fraction"].as_f64()
        {
            self.export_progress = Some(f.clamp(0.0, 1.0));
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched]) -> Vec<Request> {
        let mut out = vec![];
        for f in fetched {
            if let Fetched::Called {
                tag: T_EXPORTED,
                response,
            } = f
                && let Some((_, done)) = self.export.as_mut()
            {
                self.export_progress = None;
                *done = Some(match response["summary"]["outDir"].as_str() {
                    Some(dir) if response["ok"] == true => Ok(dir.to_string()),
                    _ => Err(response["error"].as_str().unwrap_or("the export failed").to_string()),
                });
                continue;
            }
            let Fetched::Json { tag, value } = f else { continue };
            match *tag {
                T_STATS => self.stats = Some(value.clone()),
                T_DAYS => {
                    let mut days = value.as_array().cloned().unwrap_or_default();
                    // Newest first.
                    days.sort_by_key(|d| std::cmp::Reverse(d["start_utc"].as_i64().unwrap_or(0)));
                    let keys: Vec<String> = days
                        .iter()
                        .filter_map(|d| d["key"].as_str().map(str::to_string))
                        .collect();
                    // The newest day, unless one still listed is chosen.
                    if self.day.as_ref().is_none_or(|d| !keys.contains(d))
                        && let Some(first) = keys.first()
                    {
                        out.extend(self.update(Msg::Day(first.clone())));
                    }
                    if keys.is_empty() {
                        self.day = None;
                        self.sessions = Some(vec![]);
                    }
                    self.days = Some(days);
                }
                T_DAY => {
                    let mut s = value.as_array().cloned().unwrap_or_default();
                    s.sort_by_key(|x| std::cmp::Reverse(x["session_start_utc"].as_i64().unwrap_or(0)));
                    self.sessions = Some(s);
                }
                T_BODY => self.body = Some(Arc::new(value.clone())),
                T_DETAIL => self.detail = Some(Arc::new(value.clone())),
                _ => {}
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub stats: Option<Value>,
    pub days: Option<Vec<Value>>,
    pub day: Option<String>,
    pub sessions: Option<Vec<Value>>,
    pub show_short: bool,
    pub open: Option<String>,
    pub body: Option<Arc<Value>>,
    pub detail: Option<Arc<Value>>,
    pub confirm_delete: Option<String>,
    pub month: Option<(i32, u32)>,
    pub confirm_prune: bool,
    pub export_progress: Option<f64>,
    pub export: Option<(String, Option<Result<String, String>>)>,
    /// Today, for the streak and the calendar's mark.
    pub today: chrono::NaiveDate,
}

pub fn model(s: &State) -> Model {
    Model {
        stats: s.stats.clone(),
        days: s.days.clone(),
        day: s.day.clone(),
        sessions: s.sessions.clone(),
        open: s.open.clone(),
        show_short: s.show_short,
        body: s.body.clone(),
        detail: s.detail.clone(),
        confirm_delete: s.confirm_delete.clone(),
        month: s.month,
        export: s.export.clone(),
        export_progress: s.export_progress,
        confirm_prune: s.confirm_prune,
        today: chrono::Local::now().date_naive(),
    }
}

/// Days in a row with a recording, ending today (or yesterday, as today's
/// may be still to come).
pub fn streak(keys: &[String], today: chrono::NaiveDate) -> u32 {
    let has = |d: chrono::NaiveDate| keys.iter().any(|k| *k == d.format("%Y-%m-%d").to_string());
    let mut day = if has(today) {
        today
    } else {
        today.pred_opt().unwrap_or(today)
    };
    let mut n = 0;
    while has(day) {
        n += 1;
        day = match day.pred_opt() {
            Some(d) => d,
            None => break,
        };
    }
    n
}

/// The month before or after (`step` −1 or 1) `(year, month)`.
fn step_month((y, m): (i32, u32), step: i32) -> (i32, u32) {
    let i = y * 12 + m as i32 - 1 + step;
    (i.div_euclid(12), i.rem_euclid(12) as u32 + 1)
}

/// The streak and the totals, as the web page's banner.
fn banner(stats: &Value, keys: &[String], today: chrono::NaiveDate) -> El {
    let n = |k: &str| stats[k].as_f64().unwrap_or(0.0);
    let days = streak(keys, today);
    let cheer = match days {
        0 => "",
        1..=2 => "history.streakGreatStart",
        3..=6 => "history.streakKeepGoing",
        _ => "history.streakAmazing",
    };
    let figure = |value: String, caption: String| threers::ui::view::stat(value, crate::format::sentence(&caption));
    let flame = r#"<path d="M8.5 14.5A2.5 2.5 0 0 0 11 12c0-1.38-.5-2-1-3-1.07-2.14-.22-4.05 2-6 .5 2.5 2 4.9 4 6.5 2 1.6 3 3.5 3 5.5a7 7 0 1 1-14 0c0-1.15.43-2.29 1-3a2.5 2.5 0 0 0 2.5 2.5z"/>"#;
    hstack(
        widgets::Space::L,
        [
            threers::ui::view::icon(flame, 26.0, 2.0)
                .css("padding: 14px; border-radius: 14px; flex-shrink: 0; color: #ffffff; background: #f97316"),
            vstack(
                4.0,
                [text(
                    crate::i18n::tf("history.streakDays", &[("n", &days.to_string())]).trim_end_matches(if days == 0 {
                        "!"
                    } else {
                        ""
                    }),
                )
                .css("font-size: 18px; font-weight: 700")]
                .into_iter()
                .chain((!cheer.is_empty()).then(|| muted_el(t(cheer)))),
            )
            .alignment(HorizontalAlignment::Leading)
            .css("flex: 1 1 170px; min-width: 0"),
            hstack(
                widgets::Space::L,
                [
                    figure(keys.len().to_string(), t("history.days")),
                    figure(crate::format::decimal(n("total_secs") / 3600.0, 1), t("history.hours")),
                    figure(format!("{}", n("total_sessions") as u64), t("history.sessions")),
                    figure(
                        // (in hours, as the figure before it)
                        format!("{} h", crate::format::decimal(n("this_week_secs") / 3600.0, 1)),
                        t("history.thisWeek"),
                    ),
                ],
            )
            // (under the rest in a narrow window)
            .css("flex: 0 1 auto; flex-wrap: wrap; row-gap: 10px"),
        ],
    )
    .css("flex-wrap: wrap; row-gap: 14px")
    .padding(20.0)
    .corner_radius(18.0)
    .css("align-self: stretch; border: 1px solid; border-color: var(--border); background: var(--surface)")
}

/// A month of days, the ones with a recording lit to choose; the chosen
/// one outlined.
fn calendar(m: &Model, keys: &[String]) -> El {
    use chrono::Datelike;
    let shown = m.month.unwrap_or_else(|| {
        let d = m
            .day
            .as_deref()
            .and_then(|k| chrono::NaiveDate::parse_from_str(k, "%Y-%m-%d").ok())
            .unwrap_or(m.today);
        (d.year(), d.month())
    });
    let Some(first) = chrono::NaiveDate::from_ymd_opt(shown.0, shown.1, 1) else {
        return muted_el("");
    };
    let (ny, nm) = step_month(shown, 1);
    let days_in = chrono::NaiveDate::from_ymd_opt(ny, nm, 1).map_or(30, |next| (next - first).num_days() as u32);
    let months: Vec<String> = t("app.history.months")
        .split(',')
        .map(str::trim)
        .map(str::to_string)
        .collect();
    let title = format!(
        "{} {}",
        months.get(shown.1 as usize - 1).cloned().unwrap_or_default(),
        shown.0
    );
    let (prev, next) = (step_month(shown, -1), step_month(shown, 1));
    let head = hstack(
        widgets::Space::S,
        [
            widgets::icon_button(
                r#"<path d="M15 18l-6-6 6-6"/>"#,
                &t("app.history.prevMonth"),
                msg(Msg::Month(prev.0, prev.1)),
            )
            .flips_for_right_to_left(),
            text(title).css("font-size: 15px; font-weight: 700").fill_width(),
            widgets::icon_button(
                r#"<path d="M9 18l6-6-6-6"/>"#,
                &t("app.history.nextMonth"),
                msg(Msg::Month(next.0, next.1)),
            )
            .flips_for_right_to_left(),
        ],
    )
    .fill_width();
    let mut cells: Vec<El> = t("app.history.weekdays")
        .split(',')
        .map(|w| {
            text(w.trim())
                .css("font-size: 10px; text-align: center")
                .foreground(Token::SecondaryText)
        })
        .collect();
    // Sunday first, as the web page's.
    let lead = first.weekday().num_days_from_sunday();
    cells.extend((0..lead).map(|_| El::div("")));
    for d in 1..=days_in {
        let date = first.with_day(d).unwrap_or(first);
        let key = date.format("%Y-%m-%d").to_string();
        let has = keys.contains(&key);
        let chosen = m.day.as_deref() == Some(key.as_str());
        let mut cell = text(d.to_string())
            // 36 px: the month and the day's timeline under it fit a window.
            .css("height: 36px; box-sizing: border-box; border-radius: 9px; display: flex; align-items: center; justify-content: center; font-size: 13px; font-weight: 600")
            // Chosen, in the accent; recorded on, washed in it.
            .background(if chosen { Token::Accent } else { Token::Surface })
            .foreground(if chosen { Token::OnAccent } else { Token::SecondaryText })
            .when(has && !chosen, |e| e.css(widgets::CHOSEN).modify(widgets::accent_text))
            .when(date == m.today && !chosen, |e| e.border(Token::Border, 1.0))
            .semantics(Semantics::new(if has { Role::Button } else { Role::StaticText }).label(day_label(&key)).selected(chosen));
        if has {
            let open = msg(Msg::Day(key));
            cell = cell
                .css("cursor: pointer")
                .hover("opacity: 0.85")
                .on_click(move |s: &mut crate::shell::Shell, _| s.perform(open.clone()));
        }
        cells.push(cell);
    }
    inset_group(
        "",
        [
            head,
            El::div("display: grid; grid-template-columns: 1fr 1fr 1fr 1fr 1fr 1fr 1fr; gap: 6px; align-self: stretch")
                .children(cells),
        ],
    )
}

fn msg(m: Msg) -> Action {
    Action::page(m)
}

fn clock(unix: i64) -> String {
    chrono::DateTime::from_timestamp(unix, 0)
        .map(|d| d.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_default()
}

/// How many samples a recording holds: as its sidecar says; for one never
/// closed properly (the app ended without saying so: its sidecar still
/// says 0), about its length times its rate.
fn samples_of(s: &Value) -> String {
    match s["total_samples"].as_u64().filter(|n| *n > 0) {
        Some(n) => crate::format::grouped(n),
        None => {
            let secs = s["session_duration_s"].as_f64().unwrap_or(0.0);
            let rate = s["sample_rate_hz"].as_f64().unwrap_or(0.0);
            let about = (secs * rate).round() as u64;
            if about > 0 {
                format!("≈ {}", crate::format::grouped(about))
            } else {
                crate::format::grouped(0)
            }
        }
    }
}

/// Recordings shorter than this, seconds, are offered to remove.
const SHORT: u64 = 30;

/// A recording finished and shorter than [`SHORT`].
fn is_short(s: &Value) -> bool {
    s["in_progress"] != true && s["session_duration_s"].as_u64().is_some_and(|d| d < SHORT)
}

/// Every file of a session: its chunks (a long recording rolled over into
/// several), else its one.
fn chunks_of(s: &Value) -> Vec<String> {
    match s["chunks"].as_array() {
        Some(c) if !c.is_empty() => c.iter().filter_map(|p| p.as_str().map(str::to_string)).collect(),
        _ => s["csv_path"].as_str().map(str::to_string).into_iter().collect(),
    }
}

/// A day key (`2026-11-21`) as a short date in the language (`Sat, Nov 21`).
fn day_label(key: &str) -> String {
    chrono::NaiveDate::parse_from_str(key, "%Y-%m-%d").map_or_else(|_| key.to_string(), crate::format::day)
}

pub fn view(m: &Model) -> Vec<El> {
    let mut els = vec![title_bar(crate::pages::Route::History.title(), "", [])];
    let Some(days) = &m.days else {
        els.push(widgets::loading_el());
        return els;
    };
    if days.is_empty() {
        els.push(inset_group(
            "",
            [
                widgets::empty_el(
                    r#"<circle cx="12" cy="12" r="10"/><path d="M12 6v6l4 2"/>"#,
                    t("history.noSessions"),
                    t("history.noSessionsHint"),
                ),
                widgets::next_steps(&[crate::pages::Route::Dashboard]).css("align-self: center"),
            ],
        ));
        return els;
    }

    // ── The streak and the month ─────────────────────────────────────────
    let keys: Vec<String> = days
        .iter()
        .filter_map(|d| d["key"].as_str().map(str::to_string))
        .collect();
    if let Some(stats) = &m.stats {
        els.push(banner(stats, &keys, m.today));
    }
    els.push(calendar(m, &keys));

    // ── The day's sessions ───────────────────────────────────────────────
    let Some(sessions) = &m.sessions else {
        els.push(widgets::loading_el());
        return els;
    };
    if !sessions.is_empty() {
        els.push(timeline(m, sessions));
        // The whole day, exported at once.
        let paths: Vec<String> = (sessions.iter()).flat_map(chunks_of).collect();
        let export = |label: String, format: Format| {
            let go = msg(Msg::Export {
                what: DAY.into(),
                paths: paths.clone(),
                format,
            });
            threers::ui::view::button(label, move |s: &mut crate::shell::Shell| s.perform(go.clone()))
        };
        // The day's short ones (a headset switched on and off): to remove.
        let short: Vec<&Value> = sessions.iter().filter(|s| is_short(s)).collect();
        let mut row = vec![
            small_el(tp("app.history.dayRecordings", paths.len() as u64, &[])).fill_width(),
            export(t("app.history.exportDayBids"), Format::Bids),
            export(t("app.history.exportDayEdf"), Format::Edf),
        ];
        if !short.is_empty() {
            let ask = msg(Msg::AskPrune);
            row.push(
                threers::ui::view::button(
                    tp("app.history.pruneShort", short.len() as u64, &[]),
                    move |s: &mut crate::shell::Shell| s.perform(ask.clone()),
                )
                .button_style(threers::ui::components::ButtonKind::Plain),
            );
        }
        els.push(
            hstack(widgets::Space::S, row)
                .vertical_alignment(threers::ui::view::VerticalAlignment::Center)
                .css("flex-wrap: wrap; row-gap: 6px")
                .fill_width(),
        );
        els.extend(export_status(m, DAY));
        // Which they are, before they go.
        if m.confirm_prune && !short.is_empty() {
            let files: Vec<String> = short.iter().flat_map(|s| chunks_of(s)).collect();
            let which: Vec<String> = short
                .iter()
                .map(|s| {
                    let start = s["session_start_utc"].as_i64().unwrap_or(0);
                    let secs = s["session_duration_s"].as_u64().unwrap_or(0);
                    format!(
                        "{} · {secs} s · {}",
                        clock(start),
                        s["device_name"].as_str().unwrap_or("")
                    )
                })
                .collect();
            els.push(inset_group(
                "",
                std::iter::once(text(tp("app.history.pruneAsk", short.len() as u64, &[])).bold().wraps())
                    .chain(which.into_iter().map(|w| small_el(w)))
                    .chain([confirm_el(
                        &t("app.history.pruneSure"),
                        &t("history.yesDelete"),
                        msg(Msg::Prune(files)),
                        msg(Msg::CancelPrune),
                    )]),
            ));
        }
    }
    // A few seconds each (a device tried, a stop pressed): folded away, the
    // one open always shown.
    let folded = sessions
        .iter()
        .filter(|s| is_short(s) && m.open.as_deref() != s["csv_path"].as_str())
        .count();
    for s in sessions {
        if !m.show_short && is_short(s) && m.open.as_deref() != s["csv_path"].as_str() {
            continue;
        }
        let path = s["csv_path"].as_str().unwrap_or("").to_string();
        let start = s["session_start_utc"].as_i64().unwrap_or(0);
        let end = s["session_end_utc"].as_i64().unwrap_or(start);
        let open = m.open.as_deref() == Some(&path);
        let when = format!("{} – {}", clock(start), clock(end));
        let chevron = threers::ui::view::chevron(
            if open {
                threers::ui::view::Chevron::Down
            } else {
                threers::ui::view::Chevron::Forward
            },
            14.0,
        )
        .foreground(Token::SecondaryText);
        // (in a narrow window, on two lines)
        let mut head = vec![
            text(when.clone()).bold().css("white-space: nowrap"),
            text(crate::format::elapsed(
                s["session_duration_s"].as_u64().unwrap_or((end - start).max(0) as u64),
            ))
            .foreground(Token::SecondaryText),
            text(s["device_name"].as_str().unwrap_or("—"))
                .foreground(Token::SecondaryText)
                .css("flex: 1 0 auto"),
        ];
        let recording = s["in_progress"].as_bool() == Some(true);
        if recording {
            head.push(hstack(
                widgets::Space::S,
                [
                    dot_el(Tone::Bad),
                    small_el(t("app.history.recording")).css("white-space: nowrap"),
                ],
            ));
        }
        if let Some(snr) = s["avg_snr_db"].as_f64() {
            let tone = if snr >= 15.0 {
                Tone::Good
            } else if snr >= 5.0 {
                Tone::Warn
            } else {
                Tone::Bad
            };
            head.push(hstack(
                widgets::Space::S,
                [
                    dot_el(tone),
                    small_el(format!("SNR {snr:.0} dB")).css("white-space: nowrap"),
                ],
            ));
        }
        head.push(
            small_el(crate::format::bytes(s["file_size_bytes"].as_u64().unwrap_or(0))).css("white-space: nowrap"),
        );
        // What else: its channels' names (the montage screen, for this
        // recording), or to delete it.
        let one = |format| {
            msg(Msg::Export {
                what: path.clone(),
                paths: chunks_of(s),
                format,
            })
        };
        let acts = [
            one(Format::Bids),
            one(Format::Edf),
            msg(Msg::Reveal(path.clone())),
            Action::page(crate::pages::compare::Msg::Choose(
                crate::pages::compare::Side::A,
                start,
                end,
            )),
            Action::page(crate::pages::montage::Msg::Open(Some(path.clone()))),
            msg(Msg::AskDelete(path.clone())),
        ];
        // (the question begun: which recording, said as the user would)
        let day = chrono::DateTime::from_timestamp(start, 0)
            .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string())
            .unwrap_or_default();
        let question = tf(
            "app.history.askQuestion",
            &[
                ("day", &day_label(&day)),
                ("start", &clock(start)),
                ("end", &clock(end)),
            ],
        );
        let (path_for_raw, raw_name) = (path.clone(), when.clone());
        let more = threers::ui::view::menu(
            t("app.chat.more"),
            Some(widgets::MORE_ICON),
            vec![
                t("app.history.askAbout"),
                t("app.history.rawSignal"),
                t("app.history.exportBids"),
                t("app.history.exportEdf"),
                t("app.history.reveal"),
                t("app.history.compareWith"),
                t("app.history.sideBySideWith"),
                t("settings.montageOpen"),
                t("history.delete"),
            ],
            move |s: &mut crate::shell::Shell, i| {
                if i == 0 {
                    return crate::pages::chat::draft_question(s, question.clone());
                }
                if i == 1 {
                    return crate::pages::settings::signal::open_recording(
                        s,
                        path_for_raw.clone(),
                        raw_name.clone(),
                        start as f64,
                        end as f64,
                    );
                }
                // (side by side with…: as Compare with…, and once the other
                // is chosen there, Raw Signal on both)
                let side_by_side = i == 6;
                if side_by_side {
                    crate::pages::compare::state_mut(s).side_by_side_next();
                }
                let act = acts[if side_by_side {
                    3
                } else if i > 6 {
                    i - 3
                } else {
                    i - 2
                }
                .min(acts.len() - 1)]
                .clone();
                let compare = act.msg::<crate::pages::compare::Msg>().is_some();
                s.perform(act);
                // (then on to Compare, to choose what to set beside it)
                if compare {
                    s.perform(Action::Navigate(crate::pages::Route::Compare));
                }
            },
        );
        let head = [
            chevron,
            hstack(widgets::Space::M, head).css("flex: 1 1 0; min-width: 0; flex-wrap: wrap; row-gap: 2px"),
            more,
        ];
        let mut card = vec![
            hstack(widgets::Space::M, head)
                .fill_width()
                .css("cursor: pointer; min-height: 24px")
                .semantics(Semantics::new(Role::Button).label(when).expanded(open))
                .on_click({
                    let open_it = msg(Msg::Open(path.clone()));
                    move |s: &mut crate::shell::Shell, _| s.perform(open_it.clone())
                }),
        ];
        // How it went, at a glance: its mean scores and its labels.
        card.extend(glance(s));
        // Its export: under way, or where it went.
        card.extend(export_status(m, &path));
        if m.confirm_delete.as_deref() == Some(&path) {
            card.push(confirm_el(
                &t("history.confirmDelete"),
                &t("history.yesDelete"),
                msg(Msg::Delete(path.clone(), chunks_of(s))),
                msg(Msg::CancelDelete),
            ));
        }
        if open {
            card.extend(detail(m.detail.as_deref(), s));
            card.extend(m.body.as_deref().map(crate::pages::body::view).unwrap_or_default());
        }
        els.push(inset_group("", card).key(path));
    }
    if folded > 0 {
        let label = if m.show_short {
            t("app.history.hideShort")
        } else {
            tp("app.history.shortRecordings", folded as u64, &[])
        };
        els.push(
            threers::ui::view::button(label, move |s: &mut crate::shell::Shell| {
                s.perform(msg(Msg::ToggleShort));
            })
            .button_style(threers::ui::components::ButtonKind::Plain),
        );
    }
    els
}

/// A recording's mean engagement, relaxation and mood (the engine's
/// `summary`) and its labels, on a line under its time; `None` with neither.
fn glance(s: &Value) -> Option<El> {
    let sum = &s["summary"];
    let mut parts: Vec<El> = [
        ("engagement", "dashboard.engagement"),
        ("relaxation", "dashboard.relaxation"),
        ("mood", "dashboard.mood"),
    ]
    .iter()
    .filter_map(|(k, name)| {
        let v = sum[*k].as_f64()?;
        Some(
            hstack(
                widgets::Space::XS,
                [
                    small_el(t(name)),
                    text(format!("{v:.0}")).css("font-size: 12px; font-weight: 600"),
                ],
            )
            .css("white-space: nowrap"),
        )
    })
    .collect();
    let labels: Vec<&str> = s["labels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| l["text"].as_str().or(l.as_str()))
        .take(3)
        .collect();
    if !labels.is_empty() {
        parts.push(
            small_el(labels.join(" · "))
                .modify(widgets::accent_text)
                .css("min-width: 0; overflow: hidden; white-space: nowrap; text-overflow: ellipsis"),
        );
    }
    (!parts.is_empty()).then(|| {
        hstack(widgets::Space::M, parts)
            .css("flex-wrap: wrap; row-gap: 2px; padding-left: 26px")
            .fill_width()
    })
}

/// An export of `what` (a recording's path, or the day): under way, or
/// where it went (to show), or why not.
fn export_status(m: &Model, what: &str) -> Option<El> {
    let (_, done) = m.export.as_ref().filter(|(w, _)| w == what)?;
    Some(match done {
        None => {
            let cancel = msg(Msg::CancelExport);
            let pct = m.export_progress.unwrap_or(0.0);
            hstack(
                widgets::Space::M,
                [
                    vstack(
                        widgets::Space::XS,
                        [
                            small_el(format!("{} {:.0}%", t("app.history.exporting"), pct * 100.0)),
                            widgets::progress_el(pct as f32),
                        ],
                    )
                    .fill_width(),
                    threers::ui::view::button(t("common.cancel"), move |s: &mut crate::shell::Shell| {
                        s.perform(cancel.clone());
                    }),
                ],
            )
            .vertical_alignment(threers::ui::view::VerticalAlignment::Center)
            .fill_width()
        }
        Some(Err(e)) if e == "export cancelled" => muted_el(t("app.history.exportCancelled")),
        Some(Ok(dir)) => {
            let (show, ok) = (msg(Msg::Reveal(dir.clone())), msg(Msg::DismissExport));
            hstack(
                widgets::Space::M,
                [
                    text(tf("app.history.exported", &[("dir", dir)])).wraps().fill_width(),
                    threers::ui::view::button(t("app.history.reveal"), move |s: &mut crate::shell::Shell| {
                        s.perform(show.clone());
                    }),
                    threers::ui::view::button(t("common.close"), move |s: &mut crate::shell::Shell| {
                        s.perform(ok.clone());
                    })
                    .button_style(threers::ui::components::ButtonKind::Plain),
                ],
            )
            .vertical_alignment(threers::ui::view::VerticalAlignment::Center)
            .fill_width()
        }
        Some(Err(e)) => widgets::error_el(e.as_str()),
    })
}

/// The day as one bar from midnight to midnight: each recording where it
/// was, as long as it was (a wristband's apart from a headset's), its
/// labels as ticks over it; pressed, a recording opens below.
fn timeline(m: &Model, sessions: &[Value]) -> El {
    use threers::ui::view::El as V;
    let midnight = m
        .day
        .as_deref()
        .and_then(|k| chrono::NaiveDate::parse_from_str(k, "%Y-%m-%d").ok())
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .and_then(|t| t.and_local_timezone(chrono::Local).earliest())
        .map_or(0, |t| t.timestamp());
    let at = |unix: i64| ((unix - midnight) as f64 / 864.0).clamp(0.0, 100.0);
    let mut lanes: Vec<El> = vec![];
    for s in sessions {
        let start = s["session_start_utc"].as_i64().unwrap_or(0);
        let end = s["session_end_utc"].as_i64().unwrap_or(start).max(start + 60);
        let (left, width) = (at(start), (at(end) - at(start)).max(0.6));
        let name = s["device_name"].as_str().unwrap_or("");
        let wristband = name.to_lowercase().starts_with("emotibit");
        let colour = if wristband { color::WARN() } else { color::ACCENT() };
        let path = s["csv_path"].as_str().unwrap_or("").to_string();
        let chosen = m.open.as_deref() == Some(path.as_str());
        let open_it = msg(Msg::Open(path));
        lanes.push(
            V::div(&format!(
                "position: absolute; left: {left:.3}%; width: {width:.3}%; top: 6px; bottom: 6px; border-radius: 4px; cursor: pointer; opacity: {}",
                if chosen { 1.0 } else { 0.75 }
            ))
            .fixed_color("background", &widgets::css_rgba(colour))
            .help(format!("{} – {} · {name}", clock(start), clock(end)))
            // (hidden from assistive technology: the list below is the way to them)
            .semantics(Semantics::new(Role::Generic).hidden())
            .on_click(move |s: &mut crate::shell::Shell, _| s.perform(open_it.clone())),
        );
        for l in s["labels"].as_array().into_iter().flatten() {
            if let Some(t) = l["eeg_start"]
                .as_i64()
                .or_else(|| l["created_at"].as_f64().map(|v| v as i64))
            {
                // A tick through the bar: the label's name and time on hover.
                let said = format!("{} · {}", l["text"].as_str().unwrap_or(""), clock(t));
                lanes.push(
                    V::div(&format!(
                        "position: absolute; left: {:.3}%; margin-left: -1px; top: 0px; bottom: 0px; width: 3px; border-radius: 1px; cursor: default",
                        at(t)
                    ))
                    .fixed_color("background", &widgets::css_rgba(color::FOREGROUND()))
                    .help(said.clone())
                    .semantics(Semantics::new(Role::Image).label(said)),
                );
            }
        }
    }
    let track = V::div("position: relative; height: 34px; border-radius: 6px; align-self: stretch")
        .fixed_color("background", &widgets::css_rgba(color::TRACK()))
        .children(lanes);
    // The hours under it.
    let hours = hstack(0.0, ["0", "6", "12", "18", "24"].map(|h| small_el(format!("{h}:00"))))
        .css("justify-content: space-between")
        .fill_width();
    inset_group(
        t("app.history.day"),
        [vstack(widgets::Space::XS, [track, hours]).fill_width()],
    )
    .semantics(Semantics::new(Role::Region).label(t("app.history.day")))
}

/// An opened session: its averages, then how a few of them moved.
fn detail(d: Option<&Value>, session: &Value) -> Vec<El> {
    let Some(d) = d else {
        return vec![widgets::loading_el()];
    };
    let heading = |s: String| text(s).bold().padding_edges(Edge::Top, widgets::Space::S);
    // Its labels and marks, in time: what happened when.
    let labels: Vec<El> = (session["labels"].as_array().into_iter().flatten())
        .filter_map(|l| {
            let at = l["eeg_start"].as_i64()?;
            let words = l["text"].as_str().unwrap_or("").to_string();
            Some(
                hstack(
                    widgets::Space::M,
                    [
                        text(clock(at))
                            .css("width: 44px; flex-shrink: 0")
                            .foreground(Token::SecondaryText),
                        text(words).wraps().fill_width(),
                    ],
                )
                .fill_width(),
            )
        })
        .collect();
    let labelled = move |mut out: Vec<El>| {
        if !labels.is_empty() {
            out.push(heading(t("app.history.labels")));
            out.extend(labels);
        }
        out
    };
    if d["n_rows"].as_u64().unwrap_or(0) == 0 {
        return labelled(vec![muted_el(t("history.noMetrics"))]);
    }
    // One word and a sentence first (engagement standing for focus), the
    // numbers under it.
    let mut out = vec![];
    let at = |k: &str| d["summary"][k].as_f64();
    if let (Some(focus), Some(calm)) = (at("engagement"), at("relaxation")) {
        let (word, said) = super::dashboard::mind(
            focus,
            calm,
            at("drowsiness").unwrap_or(0.0),
            at("cognitive_load").unwrap_or(0.0),
        );
        out.push(
            vstack(
                widgets::Space::XXS,
                [text(word).css("font-size: 18px; font-weight: 700"), muted_el(said)],
            )
            .alignment(threers::ui::view::HorizontalAlignment::Leading)
            .padding_edges(Edge::Vertical, widgets::Space::XS),
        );
    }
    out.extend([
        row_el(&t("history.samples"), &samples_of(session)),
        heading(t("history.metrics")),
        adaptive_grid(
            140.0,
            widgets::Space::S,
            named(METRICS).into_iter().filter_map(|(key, name)| {
                // No heart rate was measured, not one of 0.
                let v = d["summary"][key].as_f64().filter(|v| key != "hr" || *v > 0.0)?;
                Some(threers::ui::view::stat_tile(crate::format::decimal(v, 2), name))
            }),
        ),
    ]);
    let series = d["timeseries"].as_array().map_or(&[][..], |a| a.as_slice());
    if series.len() > 1 {
        out.push(heading(t("history.charts")));
        for (key, name) in named(TRENDS) {
            let values: Vec<f32> = series
                .iter()
                .filter_map(|r| r[key].as_f64())
                .map(|v| v as f32)
                .collect();
            if values.len() < 2 {
                continue;
            }
            out.push(
                hstack(
                    widgets::Space::M,
                    [
                        text(name.clone())
                            .css("width: 110px; flex-shrink: 0; font-size: 12px")
                            .foreground(Token::SecondaryText),
                        widgets::trend_el(name, values.clone(), 32.0, key).fill_width(),
                        widgets::range_el(widgets::extent(&values).unwrap_or_default()),
                    ],
                )
                .fill_width(),
            );
        }
    }
    labelled(out)
}

impl PageMsg for Msg {
    fn apply(self, s: &mut Shell) {
        for r in state_mut(s).update(self) {
            s.send(r);
        }
    }
}

/// The recording at `path`, begun at `start` (unix seconds), open in
/// History: its day chosen, it opened. From a window of its own, asked of
/// the main window.
pub fn show(s: &mut Shell, path: String, start: f64) {
    if s.compact {
        s.ask_app(crate::shell::AppRequest::ShowInHistory(path, start));
        return;
    }
    let day = chrono::DateTime::from_timestamp(start as i64, 0)
        .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string())
        .unwrap_or_default();
    s.msg(Msg::Day(day));
    s.msg(Msg::Open(path));
    s.reveal_in_history();
    s.navigate(Route::History);
}

/// The recording `csv`, of `at` (unix seconds), opened in History.
pub fn open_recording(s: &mut Shell, csv: String, at: i64) {
    let day = chrono::DateTime::from_timestamp(at, 0)
        .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string())
        .unwrap_or_default();
    for r in state_mut(s).update(Msg::Day(day)) {
        s.send(r);
    }
    for r in state_mut(s).update(Msg::Open(csv)) {
        s.send(r);
    }
    s.navigate(Route::History);
}

page_state!();

#[cfg(test)]
mod tests {
    /// A streak counts back from today, or from yesterday while today has
    /// none yet; a gap ends it. Months step across the year.
    #[test]
    fn a_streak_counts_the_days_in_a_row() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 11, 22).unwrap();
        let keys = |ks: &[&str]| ks.iter().map(|k| k.to_string()).collect::<Vec<_>>();
        assert_eq!(streak(&keys(&["2026-11-22", "2026-11-21", "2026-11-19"]), today), 2);
        assert_eq!(
            streak(&keys(&["2026-11-21", "2026-11-20"]), today),
            2,
            "today still to come"
        );
        assert_eq!(streak(&keys(&["2026-11-19"]), today), 0);
        assert_eq!(step_month((2026, 12), 1), (2027, 1));
        assert_eq!(step_month((2026, 1), -1), (2025, 12));
    }

    use super::*;

    #[test]
    fn the_newest_day_opens_and_its_sessions_are_read() {
        let mut s = State::default();
        let next = s.receive(&[Fetched::Json {
            tag: T_DAYS,
            value: json!([
                { "key": "2026-11-20", "start_utc": 100 },
                { "key": "2026-11-21", "start_utc": 200 },
            ]),
        }]);
        assert_eq!(s.day.as_deref(), Some("2026-11-21"));
        let [Request::Fetch(Fetch::PostJson { body, .. })] = &next[..] else {
            panic!("{next:?}")
        };
        assert_eq!(body["localKey"], "2026-11-21");
        assert!(body["tzOffsetSecs"].is_i64());
    }

    #[test]
    fn deleting_asks_first_then_reads_everything_again() {
        let mut s = State {
            day: Some("2026-11-21".into()),
            open: Some("/a.parquet".into()),
            ..State::default()
        };
        assert!(s.update(Msg::AskDelete("/a.parquet".into())).is_empty());
        assert_eq!(s.confirm_delete.as_deref(), Some("/a.parquet"));
        let sent = s.update(Msg::Delete("/a.parquet".into(), vec!["/a.parquet".into()]));
        let [Request::Call { path, body, then, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(path, "/v1/history/sessions/delete");
        assert_eq!(body["csvPath"], "/a.parquet");
        assert_eq!(then.len(), 3, "stats, days and the day");
        assert!(s.open.is_none() && s.confirm_delete.is_none());
        // A recording rolled over into two files: both go, the lists read after the last.
        let sent = s.update(Msg::Delete("/b.csv".into(), vec!["/a1.csv".into(), "/b.csv".into()]));
        let deleted: Vec<(&str, usize)> = sent
            .iter()
            .filter_map(|r| match r {
                Request::Call { body, then, .. } => Some((body["csvPath"].as_str()?, then.len())),
                _ => None,
            })
            .collect();
        assert_eq!(deleted, [("/a1.csv", 0), ("/b.csv", 3)]);
        assert_eq!(
            chunks_of(&json!({ "csv_path": "/x.csv", "chunks": ["/w.csv", "/x.csv"] })),
            ["/w.csv", "/x.csv"]
        );
        assert_eq!(chunks_of(&json!({ "csv_path": "/x.csv" })), ["/x.csv"]);
    }

    #[test]
    fn opening_twice_closes() {
        let mut s = State::default();
        assert_eq!(s.update(Msg::Open("/a".into())).len(), 1);
        assert!(s.update(Msg::Open("/a".into())).is_empty());
        assert!(s.open.is_none());
    }
}
