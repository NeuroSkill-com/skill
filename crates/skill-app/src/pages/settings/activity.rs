// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Activity: what the daemon has learned from activity tracking
//! and the EEG — today's work and its score, the week's files, projects,
//! languages, focus sessions and meetings, how code relates to focus, the
//! terminal and AI assistants, and the browser. A port of ActivityTab.svelte
//! as one table of reports drawn alike: a report's numbers as rows, its
//! lists as lines. Reports with nothing in them yet are named once at the
//! end rather than drawn empty. Hourly activity is drawn as a bar a hour; the
//! browser's distraction, procrastination and research-stuck reads can be
//! marked accurate or not (`/v1/brain/feedback`); the weekly report exports
//! as CSV into Downloads.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{Edge, button, hstack, inset_group, text};

use super::Msg as SettingsMsg;
use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::{t, tf, tp};
use crate::pages::Action;
use crate::shell::AppRequest;
use crate::widgets::{self, El, act, color, note_el, small_el};

const HOURLY: &str = "/v1/activity/hourly-heatmap";
const WEEKLY: &str = "/v1/activity/weekly-digest";
/// The reports whose read can be marked right or wrong: (route, the insight's
/// name for the daemon, the field holding its score).
const FEEDBACK: [(&str, &str, Option<&str>); 3] = [
    ("/v1/brain/browser-distraction", "distraction", Some("score")),
    ("/v1/brain/browser-procrastination", "procrastination", Some("score")),
    ("/v1/brain/browser-research", "research_stuck", None),
];

/// What a report is asked for, from today's start and a week before it.
type Body = fn(i64, i64) -> Value;

/// Each report: its title's i18n key, its route, its body.
const REPORTS: [(&str, &str, Body); 37] = [
    (
        "activity.todaySummary",
        "/v1/activity/daily-summary",
        |d, _| json!({ "dayStart": d }),
    ),
    (
        "activity.productivityScore",
        "/v1/activity/productivity-score",
        |d, _| json!({ "dayStart": d }),
    ),
    ("app.activity.flow", "/v1/brain/flow-state", |_, _| json!({})),
    (
        "app.activity.taskType",
        "/v1/brain/task-type",
        |_, _| json!({ "windowSecs": 300 }),
    ),
    (
        "activity.timeline",
        "/v1/activity/timeline",
        |_, w| json!({ "since": w, "limit": 30 }),
    ),
    (
        "activity.hourlyHeatmap",
        "/v1/activity/hourly-heatmap",
        |_, w| json!({ "since": w }),
    ),
    (
        "activity.topFiles",
        "/v1/activity/top-files",
        |_, w| json!({ "limit": 10, "since": w }),
    ),
    (
        "activity.topProjects",
        "/v1/activity/top-projects",
        |_, w| json!({ "limit": 10, "since": w }),
    ),
    (
        "activity.languages",
        "/v1/activity/language-breakdown",
        |_, w| json!({ "since": w }),
    ),
    (
        "activity.focusSessions",
        "/v1/activity/focus-sessions",
        |_, w| json!({ "limit": 20, "since": w }),
    ),
    (
        "activity.meetings",
        "/v1/activity/meetings-in-range",
        |d, w| json!({ "from_ts": w, "to_ts": d + 86_400 }),
    ),
    ("activity.codeBrain", "/v1/brain/code-eeg", |_, w| json!({ "since": w })),
    (
        "activity.staleFiles",
        "/v1/activity/stale-files",
        |_, w| json!({ "since": w }),
    ),
    (
        "activity.weeklyReport",
        "/v1/activity/weekly-digest",
        |_, w| json!({ "dayStart": w }),
    ),
    (
        "app.activity.devInsights",
        "/v1/brain/developer-insights",
        |d, _| json!({ "since": d - 7 * 86_400 }),
    ),
    (
        "app.activity.terminalCommands",
        "/v1/brain/terminal-commands",
        |d, _| json!({ "since": d, "limit": 50 }),
    ),
    (
        "app.activity.terminalFocus",
        "/v1/brain/terminal-impact",
        |d, _| json!({ "since": d }),
    ),
    (
        "cmdK.contextCost",
        "/v1/brain/context-cost",
        |d, _| json!({ "since": d }),
    ),
    (
        "app.activity.devLoops",
        "/v1/brain/dev-loops",
        |_, _| json!({ "windowSecs": 3600 }),
    ),
    (
        "app.activity.aiAssistants",
        "/v1/brain/ai-usage",
        |d, _| json!({ "since": d }),
    ),
    (
        "app.activity.aiConversations",
        "/v1/brain/search-conversations",
        |d, _| json!({ "mode": "structured", "since": d, "limit": 50 }),
    ),
    (
        "activity.browserDistraction",
        "/v1/brain/browser-distraction",
        |_, _| json!({ "windowSecs": 300 }),
    ),
    (
        "activity.browserContent",
        "/v1/brain/browser-content",
        |d, _| json!({ "since": d }),
    ),
    (
        "activity.browserDomains",
        "/v1/brain/browser-domains",
        |d, _| json!({ "since": d }),
    ),
    (
        "activity.browserResearch",
        "/v1/brain/browser-research",
        |d, _| json!({ "since": d }),
    ),
    (
        "activity.browserFocus",
        "/v1/brain/browser-focus",
        |_, w| json!({ "since": w, "limit": 20 }),
    ),
    (
        "app.activity.learning",
        "/v1/brain/browser-learning",
        |_, w| json!({ "since": w }),
    ),
    (
        "app.activity.bestHours",
        "/v1/brain/browser-optimal-hours",
        |_, w| json!({ "since": w }),
    ),
    (
        "app.activity.aiChat",
        "/v1/brain/browser-ai-effectiveness",
        |_, w| json!({ "since": w }),
    ),
    (
        "app.activity.procrastination",
        "/v1/brain/browser-procrastination",
        |_, _| json!({ "windowSecs": 600 }),
    ),
    (
        "app.activity.deepReading",
        "/v1/brain/browser-deep-reading",
        |d, _| json!({ "since": d }),
    ),
    (
        "app.activity.video",
        "/v1/brain/browser-video-roi",
        |d, _| json!({ "since": d }),
    ),
    (
        "app.activity.email",
        "/v1/brain/browser-email-impact",
        |d, _| json!({ "since": d }),
    ),
    (
        "app.activity.tabLoad",
        "/v1/brain/browser-tab-load",
        |_, w| json!({ "since": w }),
    ),
    (
        "app.activity.weekdays",
        "/v1/brain/browser-weekday",
        |_, w| json!({ "since": w }),
    ),
    (
        "app.activity.lateNights",
        "/v1/brain/browser-night-owl",
        |_, w| json!({ "since": w }),
    ),
    (
        "app.activity.switchTax",
        "/v1/brain/browser-switch-tax",
        |d, _| json!({ "since": d }),
    ),
];

/// Where the browser's reports begin (they get a heading of their own).
const BROWSER_FROM: usize = 21;

/// Today's start, local time, as a unix time.
fn today_start() -> i64 {
    let now = chrono::Local::now();
    now.date_naive()
        .and_hms_opt(0, 0, 0)
        .and_then(|d| d.and_local_timezone(chrono::Local).earliest())
        .map_or(now.timestamp(), |d| d.timestamp())
}

pub fn on_enter() -> Vec<Request> {
    let d = today_start();
    REPORTS
        .iter()
        .map(|(_, path, body)| Request::Fetch(Fetch::post(*path, body(d, d - 7 * 86_400), path)))
        .collect()
}

#[derive(Debug, Default)]
pub struct State {
    /// Each report's answer, by route.
    pub reports: BTreeMap<&'static str, Value>,
    /// Insights marked: name → accurate.
    pub feedback: BTreeMap<&'static str, bool>,
    /// Where the weekly CSV went, or why it did not.
    pub exported: Option<(String, bool)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    /// An insight's read was right (or not).
    Feedback(&'static str, bool),
    ExportWeekly,
}

/// The weekly report as CSV: a row a day, then the totals.
pub fn weekly_csv(d: &Value) -> String {
    let mut rows = vec!["Day,Files,Edits,Lines Added,Lines Removed,Projects,Avg Focus".to_string()];
    for day in d["days"].as_array().into_iter().flatten() {
        let date = day["day_start"]
            .as_i64()
            .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
            .map(|t| t.format("%Y-%m-%d").to_string())
            .unwrap_or_default();
        let n = |k: &str| day[k].as_i64().unwrap_or(0).to_string();
        let focus = day["avg_eeg_focus"]
            .as_f64()
            .map_or(String::new(), |f| format!("{f:.1}"));
        rows.push(format!(
            "{date},{},{},{},{},{},{focus}",
            n("distinct_files"),
            n("edits"),
            n("lines_added"),
            n("lines_removed"),
            n("distinct_projects")
        ));
    }
    let n = |k: &str| d[k].as_i64().unwrap_or(0);
    rows.push(String::new());
    rows.push(format!(
        "Total,{} edits,{} added,{} removed,{} sessions,{} meetings",
        n("total_edits"),
        n("total_lines_added"),
        n("total_lines_removed"),
        n("focus_session_count"),
        n("meeting_count")
    ));
    rows.join("\n") + "\n"
}

impl State {
    pub fn update(&mut self, msg: Msg, app: &mut Vec<AppRequest>) -> Vec<Request> {
        match msg {
            Msg::Feedback(insight, correct) => {
                self.feedback.insert(insight, correct);
                let (path, _, field) = FEEDBACK
                    .iter()
                    .find(|(_, n, _)| *n == insight)
                    .copied()
                    .unwrap_or_default();
                let score = field.and_then(|f| self.reports.get(path).and_then(|r| r[f].as_f64()));
                vec![Request::post(
                    "/v1/brain/feedback",
                    json!({ "insight": insight, "correct": correct, "score": score }),
                )]
            }
            Msg::ExportWeekly => {
                let Some(d) = self.reports.get(WEEKLY) else {
                    return vec![];
                };
                let dir = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default();
                let file = dir.join(format!(
                    "activity-report-{}.csv",
                    chrono::Local::now().format("%Y-%m-%d")
                ));
                self.exported = Some(match std::fs::write(&file, weekly_csv(d)) {
                    Ok(()) => {
                        app.push(AppRequest::Open(dir.display().to_string()));
                        (file.display().to_string(), true)
                    }
                    Err(e) => (format!("{}: {e}", file.display()), false),
                });
                vec![]
            }
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched]) {
        for f in fetched {
            if let Fetched::Json { tag, value } = f
                && REPORTS.iter().any(|(_, p, _)| p == tag)
            {
                self.reports.insert(tag, value.clone());
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub reports: BTreeMap<&'static str, Value>,
    pub feedback: BTreeMap<&'static str, bool>,
    pub exported: Option<(String, bool)>,
}

pub fn model(s: &State) -> Model {
    Model {
        reports: s.reports.clone(),
        feedback: s.feedback.clone(),
        exported: s.exported.clone(),
    }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Activity(m))
}

/// Hourly activity: a bar an hour, as tall (and as strong) as that hour's
/// churn against the busiest.
fn hourly(rows: &Value) -> Vec<El> {
    let churn = |h: u64| {
        rows.as_array()
            .into_iter()
            .flatten()
            .find(|r| r["hour"].as_u64() == Some(h))
            .and_then(|r| r["total_churn"].as_f64())
            .unwrap_or(0.0)
    };
    let max = (0..24).map(churn).fold(1.0, f64::max);
    let bars = (0..24).map(|h| {
        let v = churn(h) / max;
        let mut c = color::ACCENT();
        c[3] = (0.15 + 0.85 * v) as f32;
        El::div(&format!(
            "flex-grow: 1; border-radius: 2px; height: {}%",
            v.max(0.03) * 100.0
        ))
        .fixed_color("background", &widgets::css_rgba(c))
    });
    vec![
        hstack(2.0, bars)
            .css("align-items: flex-end; height: 80px")
            .fill_width(),
        hstack(
            0.0,
            ["0", "6", "12", "18", "23"].map(|l| note_el(l, Token::SecondaryText)),
        )
        .css("justify-content: space-between")
        .fill_width(),
    ]
}

/// "Accurate?" with its two answers, or what was said.
fn feedback_row(insight: &'static str, said: Option<bool>) -> El {
    match said {
        Some(ok) => small_el(t(if ok {
            "app.activity.markedAccurate"
        } else {
            "app.activity.markedInaccurate"
        })),
        None => hstack(
            widgets::Space::S,
            [
                small_el(t("app.activity.accurate")),
                button(t("app.yes"), act(msg(Msg::Feedback(insight, true)))).button_style(ButtonKind::Plain),
                button(t("app.no"), act(msg(Msg::Feedback(insight, false)))).button_style(ButtonKind::Plain),
            ],
        ),
    }
}

/// Something in it: a number not zero, or a list not empty — not counting
/// when it covers (`day_start`) or which one is the peak (`peak_day_idx`).
fn has_data(v: &Value) -> bool {
    let about = |k: &str| {
        ["start", "end", "_at", "_ts", "idx", "peak"]
            .iter()
            .any(|w| k.contains(w))
    };
    match v {
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
        Value::Array(a) => a.iter().any(|x| x.is_string() || has_data(x)),
        Value::Object(o) => o.iter().any(|(k, x)| !about(k) && has_data(x)),
        _ => false,
    }
}

/// `deep_work_minutes` → `Deep work minutes`.
fn label(key: &str) -> String {
    // The main figures in the user's language; the rest by their names.
    let known = |key: &str| skill_i18n::lookup(&crate::i18n::language(), &format!("app.activity.fig.{key}"));
    if let Some(l) = known(key).or_else(|| known(key.trim_end_matches("_secs"))) {
        return l.to_string();
    }
    let words = key
        .trim_end_matches("_secs")
        .replace('_', " ")
        .replace("eeg", "EEG")
        .replace("ai impact", "AI impact");
    let mut c = words.chars();
    c.next()
        .map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

/// A value as the dashboard shows it, by what its name says it is.
fn shown(key: &str, v: &Value) -> String {
    match v {
        Value::Null => "—".into(),
        Value::Bool(b) => t(if *b {
            "app.activity.fig.yes"
        } else {
            "app.activity.fig.no"
        }),
        Value::String(s) if key == "task_type" => {
            let known = format!("app.activity.task.{s}");
            skill_i18n::lookup(&crate::i18n::language(), &known).map_or_else(|| s.clone(), str::to_string)
        }
        Value::String(s) => s.clone(),
        Value::Number(n) => {
            let x = n.as_f64().unwrap_or(0.0);
            let k = key.to_lowercase();
            if (k.ends_with("_at") || k.ends_with("_ts") || k == "ts" || k.contains("start") || k.contains("end"))
                && x > 1e9
                && x < 1e10
            {
                crate::format::when(x)
            } else if k.ends_with("_secs") || k == "duration" {
                let s = x as u64;
                if s >= 3600 {
                    crate::format::span(s / 60)
                } else {
                    crate::format::elapsed(s)
                }
            } else if k.ends_with("_pct") || k.ends_with("_rate") && x <= 1.0 {
                format!("{:.0}%", if k.ends_with("_pct") { x } else { x * 100.0 })
            } else if k == "confidence" && (0.0..=1.0).contains(&x) {
                format!("{:.0}%", x * 100.0)
            } else {
                // (a single's dust is no fraction)
                if (x - x.round()).abs() < 0.005 {
                    format!("{x:.0}")
                } else {
                    crate::format::decimal(x, 2)
                }
            }
        }
        Value::Array(a) => tp("app.items", a.len() as u64, &[]),
        Value::Object(_) => "…".into(),
    }
}

/// A list: each item one line, its plain fields joined (the first few
/// items, and how many more).
fn lines(items: &[Value]) -> Vec<El> {
    const SHOWN: usize = 8;
    let mut out: Vec<El> = items
        .iter()
        .take(SHOWN)
        .map(|item| {
            let line = match item {
                Value::Object(o) => o
                    .iter()
                    .filter(|(_, v)| !v.is_object() && !v.is_array() && !v.is_null())
                    .take(5)
                    .map(|(k, v)| match v {
                        Value::String(s) => s.clone(),
                        _ => format!("{} {}", label(k).to_lowercase(), shown(k, v)),
                    })
                    .collect::<Vec<_>>()
                    .join(" · "),
                other => shown("", other),
            };
            note_el(line, Token::Text)
        })
        .collect();
    if items.len() > SHOWN {
        out.push(note_el(
            tf("app.activity.fig.more", &[("n", &(items.len() - SHOWN).to_string())]),
            Token::SecondaryText,
        ));
    }
    out
}

/// A report: its plain fields as rows; its lists (and nested reports, one
/// level down) under their names.
fn report(v: &Value, depth: usize) -> Vec<El> {
    match v {
        Value::Array(items) => lines(items),
        Value::Object(o) => {
            // Figures on tiles; nothing for what was not measured.
            let tiles: Vec<El> = o
                .iter()
                // (when the day or the week began is no figure)
                .filter(|(k, x)| !x.is_array() && !x.is_object() && !x.is_null() && !k.ends_with("_start"))
                .map(|(k, x)| threers::ui::view::stat_tile(shown(k, x), label(k)))
                .collect();
            let mut out = vec![];
            if !tiles.is_empty() {
                out.push(threers::ui::view::adaptive_grid(130.0, widgets::Space::S, tiles));
            }
            for (k, x) in o.iter().filter(|(_, x)| (x.is_array() || x.is_object()) && has_data(x)) {
                out.push(
                    text(label(k))
                        .css("font-size: 12px")
                        .bold()
                        .padding_edges(Edge::Top, widgets::Space::XS),
                );
                if depth == 0 || x.is_array() {
                    out.extend(report(x, depth + 1));
                }
            }
            out
        }
        other => vec![note_el(shown("", other), Token::Text)],
    }
}

pub fn view(m: &Model) -> Vec<El> {
    if m.reports.is_empty() {
        return vec![widgets::loading_el()];
    }
    let mut els = vec![];
    let mut empty = vec![];
    for (i, (key, path, _)) in REPORTS.iter().enumerate() {
        if i == BROWSER_FROM {
            els.push(
                text(t("activity.browserTitle"))
                    .css("font-size: 16px")
                    .bold()
                    .padding_edges(Edge::Top, widgets::Space::S),
            );
        }
        match m.reports.get(path).filter(|v| has_data(v)) {
            Some(v) => {
                let mut c = if *path == HOURLY { hourly(v) } else { report(v, 0) };
                if let Some((_, insight, _)) = FEEDBACK.iter().find(|(p, _, _)| p == path) {
                    c.push(feedback_row(insight, m.feedback.get(insight).copied()));
                }
                if *path == WEEKLY {
                    let mut row = vec![button(t("activity.exportCsv"), act(msg(Msg::ExportWeekly)))];
                    if let Some((said, ok)) = &m.exported {
                        row.push(note_el(
                            said.as_str(),
                            if *ok { Token::SecondaryText } else { Token::Destructive },
                        ));
                    }
                    c.push(hstack(widgets::Space::S, row));
                }
                els.push(inset_group(t(key), c));
            }
            None => empty.push(t(key)),
        }
    }
    if !empty.is_empty() {
        els.push(inset_group(
            "",
            [note_el(
                tf("app.activity.noDataYet", &[("list", &empty.join(", "))]),
                Token::SecondaryText,
            )],
        ));
    }
    els
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_report_is_asked_for_and_kept_by_its_route() {
        let sent = on_enter();
        assert_eq!(sent.len(), REPORTS.len());
        assert!(matches!(&sent[13], Request::Fetch(Fetch::PostJson { path, body, .. })
            if path == "/v1/activity/weekly-digest" && body["dayStart"].is_i64()));
        let mut s = State::default();
        s.receive(&[Fetched::Json {
            tag: "/v1/brain/ai-usage",
            value: json!({ "accepted": 3 }),
        }]);
        assert_eq!(s.reports["/v1/brain/ai-usage"]["accepted"], 3);
    }

    #[test]
    fn values_read_as_their_names_say() {
        assert_eq!(label("deep_work_minutes"), "Deep work minutes");
        crate::i18n::set_language("en");
        assert_eq!(shown("total_secs", &json!(5400)), "1 h 30 min");
        assert_eq!(shown("social_pct", &json!(12.4)), "12%");
        assert_eq!(shown("acceptance_rate", &json!(0.25)), "25%");
        assert_eq!(shown("score", &json!(30.000001907)), "30");
        assert_eq!(shown("confidence", &json!(0.5)), "50%");
        assert_eq!(shown("ratio", &json!(0.25)), "0.25");
        assert!(shown("started_at", &json!(1_795_248_000)).contains("2026"));
        assert!(!has_data(&json!({ "edits": 0, "best_hours": [], "avg": null })));
        assert!(has_data(&json!({ "edits": 0, "x": { "y": [1] } })));
        assert!(has_data(&json!({ "signals": ["default: editing code"] })));
        assert!(!has_data(
            &json!({ "week_start": 1_795_248_000, "peak_day_idx": 6, "days": [{ "day_start": 1, "edits": 0 }] })
        ));
    }

    #[test]
    fn feedback_sends_the_score_and_the_week_exports_as_csv() {
        let mut s = State::default();
        let mut app = vec![];
        s.receive(&[Fetched::Json {
            tag: "/v1/brain/browser-distraction",
            value: json!({ "score": 42.0 }),
        }]);
        let sent = s.update(Msg::Feedback("distraction", false), &mut app);
        assert!(matches!(&sent[..], [Request::Call { path, body, .. }]
            if path == "/v1/brain/feedback" && body["insight"] == "distraction" && body["correct"] == false && body["score"] == 42.0));
        let csv = weekly_csv(&json!({
            "days": [{ "day_start": 1_795_219_200, "distinct_files": 3, "edits": 10, "lines_added": 5,
                       "lines_removed": 1, "distinct_projects": 2, "avg_eeg_focus": 61.25 }],
            "total_edits": 10, "total_lines_added": 5, "total_lines_removed": 1,
            "focus_session_count": 1, "meeting_count": 0,
        }));
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines[0], "Day,Files,Edits,Lines Added,Lines Removed,Projects,Avg Focus");
        assert_eq!(lines[1], "2026-11-21,3,10,5,1,2,61.2");
        assert_eq!(lines[3], "Total,10 edits,5 added,1 removed,1 sessions,0 meetings");
    }
}
