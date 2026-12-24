// SPDX-License-Identifier: GPL-3.0-only
//! Compare: two recordings side by side — their averages with the change
//! from A to B, and how a few of them moved through each (threers
//! sparklines). A port of the core of src/routes/compare; its free time
//! ranges, spectra, sleep staging and the UMAP projection are still the
//! Tauri app's.

use std::sync::Arc;

use serde_json::{Value, json};
use threers::ui::environment::Token;
use threers::ui::view::{Edge, HorizontalAlignment, hstack, inset_group, text, title_bar, vstack};
use threers::ui::{Role, Semantics};

use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::t;
use crate::pages::Action;
use crate::pages::history::{METRICS, TRENDS, named};
use crate::widgets::{self, El, muted_el, note_el};

const T_SESSIONS: &str = "compare.sessions";
const T_UMAP: &str = "compare.umap";
const TAGS: [(&str, &str, &str); 2] = [
    ("compare.metrics.a", "compare.ts.a", "compare.body.a"),
    ("compare.metrics.b", "compare.ts.b", "compare.body.b"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    A,
    B,
}

impl Side {
    fn index(self) -> usize {
        match self {
            Side::A => 0,
            Side::B => 1,
        }
    }
}

#[derive(Debug, Default)]
pub struct State {
    pub sessions: Option<Arc<Vec<Value>>>,
    /// The two chosen: their (start, end) in unix seconds.
    pub chosen: [Option<(i64, i64)>; 2],
    pub metrics: [Option<Arc<Value>>; 2],
    pub series: [Option<Arc<Vec<Value>>>; 2],
    /// The body's signals over each.
    pub body: [Option<Arc<Value>>; 2],
    /// Both as clouds on the same axes, once both series are in.
    pub clouds: Option<Arc<Clouds>>,
    /// Both recordings' EEG embeddings laid out by UMAP; preferred to the
    /// clouds of their scores wherever there are embeddings.
    pub umap: Option<Arc<super::umap::Layout>>,
    pub umap_pending: bool,
    /// From where they are seen (turned in place: no part of the model).
    pub angle: Angle,
    /// Why what was asked for did not come.
    pub error: Option<String>,
    /// The next recording chosen opens beside the other in Raw Signal
    /// (History's "Raw signal side by side with…"); forgotten on leaving.
    pub side_by_side: bool,
}

/// The two recordings' moments, and how much the axes hold.
pub type Clouds = (Vec<super::scatter3d::Point>, Vec<super::scatter3d::Point>, f64);

/// Where the clouds are seen from.
#[derive(Debug, Clone)]
pub struct Angle(pub std::rc::Rc<std::cell::Cell<(f32, f32)>>);

impl Default for Angle {
    fn default() -> Self {
        Angle(std::rc::Rc::new(std::cell::Cell::new(super::scatter3d::FROM)))
    }
}

impl PartialEq for Angle {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    /// Ask again for what did not come.
    Retry,
    Choose(Side, i64, i64),
    /// A as B, and B as A.
    Swap,
}

pub fn on_enter() -> Vec<Request> {
    vec![Request::get("/v1/history/sessions", T_SESSIONS)]
}

fn reads(side: Side, (start, end): (i64, i64)) -> Vec<Request> {
    let body = json!({ "startUtc": start, "endUtc": end });
    let (m, ts, b) = TAGS[side.index()];
    vec![
        Request::Fetch(Fetch::post("/v1/analysis/metrics", body.clone(), m)),
        Request::Fetch(Fetch::post("/v1/analysis/timeseries", body.clone(), ts)),
        Request::Fetch(Fetch::post("/v1/analysis/body", body, b)),
    ]
}

impl State {
    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        match msg {
            Msg::Retry => {
                self.error = None;
                [Side::A, Side::B]
                    .into_iter()
                    .filter_map(|side| Some(reads(side, self.chosen[side.index()]?)))
                    .flatten()
                    .collect()
            }
            Msg::Swap => {
                self.chosen.swap(0, 1);
                if let Some(l) = self.umap.take() {
                    let mut l = (*l).clone();
                    std::mem::swap(&mut l.a, &mut l.b);
                    self.umap = Some(Arc::new(l));
                }
                self.metrics.swap(0, 1);
                self.series.swap(0, 1);
                self.body.swap(0, 1);
                self.cloud();
                vec![]
            }
            Msg::Choose(side, start, end) => {
                let i = side.index();
                self.chosen[i] = Some((start, end));
                self.metrics[i] = None;
                self.series[i] = None;
                self.body[i] = None;
                self.clouds = None;
                self.umap = None;
                self.error = None;
                let mut out = reads(side, (start, end));
                // Both chosen: their embeddings laid out together.
                if let [Some(a), Some(b)] = self.chosen {
                    self.umap_pending = true;
                    out.push(super::umap::request(a, b, T_UMAP));
                }
                out
            }
        }
    }

    /// The clouds of the two series there are.
    fn cloud(&mut self) {
        self.clouds = match &self.series {
            [Some(a), Some(b)] => super::scatter3d::project(a, b).map(Arc::new),
            _ => None,
        };
    }

    pub fn receive(&mut self, fetched: &[Fetched], error: Option<&str>) -> Vec<Request> {
        // (a layout that fails is a note on it, not the page's error)
        if error.is_some_and(|e| e.contains(super::umap::PATH)) {
            self.umap_pending = false;
            self.umap = Some(Arc::new(super::umap::Layout {
                reason: error.map(crate::daemon::said),
                ..super::umap::empty()
            }));
        } else if let Some(e) = error.filter(|e| e.contains("/v1/analysis/") || e.contains("/v1/history/sessions")) {
            self.error = Some(crate::daemon::said(e));
        }
        let mut out = vec![];
        for f in fetched {
            let Fetched::Json { tag, value } = f else { continue };
            if *tag == T_UMAP {
                self.umap_pending = false;
                self.umap = super::umap::read(value).map(Arc::new);
                continue;
            }
            if *tag == T_SESSIONS {
                let mut list: Vec<Value> = value
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|s| s["session_start_utc"].is_i64() && s["session_end_utc"].is_i64())
                    .cloned()
                    .collect();
                list.sort_by_key(|s| std::cmp::Reverse(s["session_start_utc"].as_i64().unwrap_or(0)));
                // As the web page does: the newest as B, the one before as A.
                if self.chosen == [None, None] && list.len() >= 2 {
                    let range = |s: &Value| {
                        (
                            s["session_start_utc"].as_i64().unwrap_or(0),
                            s["session_end_utc"].as_i64().unwrap_or(0),
                        )
                    };
                    // (with EEG, where two have it: a wristband's own has none)
                    // and long enough to say something, where two are.
                    let brain: Vec<&Value> = list.iter().filter(|s| !is_wristband(s)).collect();
                    let long: Vec<&Value> = brain
                        .iter()
                        .copied()
                        .filter(|s| range(s).1 - range(s).0 >= LEAST_S)
                        .collect();
                    let (b, a) = match if long.len() >= 2 { long } else { brain }[..] {
                        [b, a, ..] => (range(b), range(a)),
                        _ => (range(&list[0]), range(&list[1])),
                    };
                    out.extend(self.update(Msg::Choose(Side::A, a.0, a.1)));
                    out.extend(self.update(Msg::Choose(Side::B, b.0, b.1)));
                }
                self.sessions = Some(Arc::new(list));
                continue;
            }
            for (i, (m, ts, body)) in TAGS.iter().enumerate() {
                if tag == m {
                    self.metrics[i] = Some(Arc::new(value.clone()));
                } else if tag == body {
                    self.body[i] = Some(Arc::new(value.clone()));
                } else if tag == ts {
                    self.series[i] = Some(Arc::new(value.as_array().cloned().unwrap_or_default()));
                    self.cloud();
                }
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub sessions: Option<Arc<Vec<Value>>>,
    pub chosen: [Option<(i64, i64)>; 2],
    pub metrics: [Option<Arc<Value>>; 2],
    pub series: [Option<Arc<Vec<Value>>>; 2],
    /// The body's signals over each.
    pub body: [Option<Arc<Value>>; 2],
    pub clouds: Option<Arc<Clouds>>,
    pub umap: Option<Arc<super::umap::Layout>>,
    pub umap_pending: bool,
    pub angle: Angle,
    pub error: Option<String>,
    pub side_by_side: bool,
}

pub fn model(s: &State) -> Model {
    Model {
        sessions: s.sessions.clone(),
        chosen: s.chosen,
        metrics: s.metrics.clone(),
        series: s.series.clone(),
        body: s.body.clone(),
        clouds: s.clouds.clone(),
        umap: s.umap.clone(),
        umap_pending: s.umap_pending,
        angle: s.angle.clone(),
        error: s.error.clone(),
        side_by_side: s.side_by_side,
    }
}

fn msg(m: Msg) -> Action {
    Action::Compare(m)
}

pub fn view(m: &Model) -> Vec<El> {
    let mut els = vec![title_bar(crate::pages::Route::Compare.title(), "", [])];
    if let Some(e) = &m.error {
        els.push(
            hstack(
                widgets::Space::M,
                [
                    widgets::error_el(e.as_str()).fill_width(),
                    threers::ui::view::button(t("common.retry"), widgets::act(msg(Msg::Retry))),
                ],
            )
            .fill_width(),
        );
    }
    let Some(sessions) = &m.sessions else {
        // (what did not come is not still coming)
        els.extend(m.error.is_none().then(widgets::loading_el));
        return els;
    };
    if sessions.len() < 2 {
        els.push(inset_group(
            "",
            [
                text(t("compare.needTwoSessions")).bold(),
                muted_el(t("compare.needTwoSessionsHint")),
                widgets::next_steps(&[crate::pages::Route::Dashboard]),
            ],
        ));
        return els;
    }
    // ── Which two ────────────────────────────────────────────────────────
    // (asked from History: what the next choice will do)
    if m.side_by_side {
        els.push(muted_el(t("app.compare.chooseBeside")));
    }
    let swap = widgets::icon_button(
        r#"<path d="M7 7h13l-4-4M17 17H4l4 4"/>"#,
        &t("app.compare.swap"),
        msg(Msg::Swap),
    );
    els.push(
        hstack(
            widgets::Space::M,
            [side(m, Side::A, sessions), swap, side(m, Side::B, sessions)],
        )
        .css("flex-wrap: wrap")
        .fill_width(),
    );
    // Both recordings' raw signals at once, A over B.
    if let (Some(a), Some(b)) = (recording(m, Side::A, sessions), recording(m, Side::B, sessions)) {
        els.push(
            // A button that reads as one (as plain text it was taken for a label).
            threers::ui::view::button(t("app.compare.rawSideBySide"), move |s: &mut crate::shell::Shell| {
                crate::pages::settings::signal::open_side_by_side(s, a.clone(), b.clone());
            })
            .button_style(threers::ui::components::ButtonKind::Secondary)
            .css("align-self: flex-start"),
        );
    }
    let (Some(a), Some(b)) = (&m.metrics[0], &m.metrics[1]) else {
        if m.chosen.iter().all(Option::is_some) && m.error.is_none() {
            els.push(widgets::loading_el().semantics(Semantics::new(Role::Status).label(t("compare.comparing"))));
        } else if m.chosen.iter().any(Option::is_none) {
            // (one chosen, from History perhaps: what to do next)
            els.push(muted_el(t("app.compare.chooseOther")));
        }
        return els;
    };
    // The embeddings by UMAP where there are some; else the scores' clouds,
    // saying why.
    let laid_out = m.umap.as_ref().filter(|l| !l.a.is_empty() && !l.b.is_empty());
    if let Some(l) = laid_out {
        let title = t("app.umap.title");
        let names = (t("compare.sessionA"), t("compare.sessionB"));
        els.push(inset_group(
            title.clone(),
            super::umap::view(title, l, names, m.angle.0.clone()),
        ));
    } else {
        let both = m.clouds.as_ref().filter(|c| !c.0.is_empty() && !c.1.is_empty());
        els.extend(both.map(|c| clouds(c, &m.angle)));
        if m.umap_pending {
            els.push(widgets::busy_el(format!(
                "{} · {}",
                t("app.umap.title"),
                t("app.umap.computing")
            )));
        } else {
            let why = m.umap.as_ref().and_then(|l| l.reason.as_deref()).map(super::umap::why);
            els.extend(why.map(|w| muted_el(format!("{} · {w}", t("app.umap.title")))));
        }
    }
    // Without EEG in both there are no scores to compare, not scores of 0.
    let eeg = [a, b].map(|v| v["n_epochs"].as_u64().unwrap_or(0) > 0);
    if eeg == [true, true] {
        els.push(scores(a, b));
    } else {
        let names = [(eeg[0], "compare.sessionA"), (eeg[1], "compare.sessionB")];
        let without: Vec<String> = names.iter().filter(|(has, _)| !has).map(|(_, n)| t(n)).collect();
        els.push(inset_group(
            t("compare.scores"),
            [muted_el(crate::i18n::tf(
                "app.compare.noEeg",
                &[("which", &without.join(", "))],
            ))],
        ));
    }
    if let (Some(ba), Some(bb)) = (&m.body[0], &m.body[1]) {
        els.extend(body(ba, bb));
    }
    if let (Some(sa), Some(sb)) = (&m.series[0], &m.series[1])
        && eeg == [true, true]
    {
        els.push(trends(sa, sb));
    }
    els
}

/// The shortest recording compared unasked, in seconds.
const LEAST_S: i64 = 60;

/// Whether a recording is a wristband's alone (no EEG).
fn is_wristband(s: &Value) -> bool {
    s["device_name"]
        .as_str()
        .is_some_and(|n| n.to_lowercase().starts_with("emotibit"))
}

/// A side's colour, everywhere on the page.
pub(crate) fn colour(side: Side) -> threers::ui::Rgba {
    widgets::color::METRIC(match side {
        Side::A => "focus",
        Side::B => "relaxation",
    })
}

/// Its letter on a disc of its colour.
pub(crate) fn mark(side: Side) -> El {
    text(if side == Side::A { "A" } else { "B" })
        .css(
            "width: 20px; height: 20px; border-radius: 10px; font-size: 11px; font-weight: 600; color: #ffffff; \
             display: flex; align-items: center; justify-content: center; flex-shrink: 0",
        )
        .fixed_color("background", &widgets::css_rgba(widgets::color::fill(colour(side))))
}

/// The recording chosen on `side`, to open in Raw Signal: its path, a name
/// (when, on what), its start and end.
fn recording(m: &Model, side: Side, sessions: &[Value]) -> Option<crate::pages::settings::signal::Recording> {
    let (start, end) = m.chosen[side.index()]?;
    let s = sessions.iter().take(OFFERED).find(|s| {
        (
            s["session_start_utc"].as_i64().unwrap_or(0),
            s["session_end_utc"].as_i64().unwrap_or(0),
        ) == (start, end)
    })?;
    recording_of(s)
}

/// A session's recording, to open in Raw Signal.
fn recording_of(s: &Value) -> Option<crate::pages::settings::signal::Recording> {
    let (start, end) = (
        s["session_start_utc"].as_i64()?,
        s["session_end_utc"].as_i64().unwrap_or(0),
    );
    let path = s["csv_path"].as_str()?.to_string();
    let device = s["device_name"].as_str().unwrap_or("");
    Some((
        path,
        format!("{} · {device}", crate::format::when(start as f64)),
        start as f64,
        end as f64,
    ))
}

impl State {
    /// The next recording chosen here opens beside the one chosen already,
    /// in Raw Signal.
    pub fn side_by_side_next(&mut self) {
        self.side_by_side = true;
    }

    /// Away from Compare: a choice made later is only a comparison.
    pub fn left(&mut self) {
        self.side_by_side = false;
    }
}

/// Sessions offered to choose from, newest first.
const OFFERED: usize = 30;

/// One of the two recordings: when it was, how long, from what — chosen in
/// its menu.
fn side(m: &Model, side: Side, sessions: &[Value]) -> El {
    let range = |s: &Value| {
        (
            s["session_start_utc"].as_i64().unwrap_or(0),
            s["session_end_utc"].as_i64().unwrap_or(0),
        )
    };
    let ranges: Vec<(i64, i64)> = sessions.iter().take(OFFERED).map(range).collect();
    let lasted = |(a, b): (i64, i64)| crate::format::elapsed((b - a).max(0) as u64);
    let names = ranges
        .iter()
        .map(|r| format!("{} · {}", crate::format::when(r.0 as f64), lasted(*r)))
        .collect();
    let chosen = m.chosen[side.index()];
    let at = chosen.and_then(|c| ranges.iter().position(|r| *r == c));
    let label = t(match side {
        Side::A => "compare.sessionA",
        Side::B => "compare.sessionB",
    });
    let device = at.and_then(|i| sessions[i]["device_name"].as_str()).unwrap_or("");
    // (asked from History: chosen, both open side by side, A over B)
    let offered: Vec<_> = sessions.iter().take(OFFERED).map(recording_of).collect();
    let other = recording(m, if side == Side::A { Side::B } else { Side::A }, sessions);
    let menu = threers::ui::view::picker_menu(label.clone(), names, at, move |s: &mut crate::shell::Shell, i| {
        if let Some(r) = ranges.get(i) {
            s.perform(msg(Msg::Choose(side, r.0, r.1)));
        }
        if let (Some(Some(mine)), Some(other)) = (offered.get(i), &other)
            && std::mem::take(&mut s.compare.side_by_side)
        {
            let (a, b) = if side == Side::A {
                (mine.clone(), other.clone())
            } else {
                (other.clone(), mine.clone())
            };
            crate::pages::settings::signal::open_side_by_side(s, a, b);
        }
    });
    vstack(
        widgets::Space::S,
        [
            hstack(
                widgets::Space::S,
                [
                    mark(side),
                    text(label).bold(),
                    note_el(device, Token::SecondaryText).css("min-width: 0"),
                ],
            ),
            // (its raw signal, chosen: opened in Raw Signal)
            hstack(
                widgets::Space::S,
                std::iter::once(menu).chain(recording(m, side, sessions).map(|(path, name, start, end)| {
                    threers::ui::view::button(t("app.history.rawSignal"), move |s: &mut crate::shell::Shell| {
                        crate::pages::settings::signal::open_recording(s, path.clone(), name.clone(), start, end);
                    })
                    .button_style(threers::ui::components::ButtonKind::Plain)
                })),
            )
            .vertical_alignment(threers::ui::view::VerticalAlignment::Center),
        ],
    )
    .alignment(HorizontalAlignment::Leading)
    .padding(14.0)
    .corner_radius(12.0)
    .border(Token::Border, 1.0)
    .background(Token::Surface)
    .css("flex: 1 1 260px; min-width: 0")
}

/// Averages, A over B: each as a bar and a figure, and the change.
fn scores(a: &Value, b: &Value) -> El {
    let mut rows = vec![];
    for (key, name) in named(METRICS) {
        let (Some(va), Some(vb)) = (a[key].as_f64(), b[key].as_f64()) else {
            continue;
        };
        // No heart rate was measured, not one of 0.
        if key == "hr" && va <= 0.0 && vb <= 0.0 {
            continue;
        }
        // Scores are of a hundred, shares of one; the rest of the larger.
        let full = match va.abs().max(vb.abs()) {
            x if x <= 1.0 => 1.0,
            x if x <= 100.0 && key != "apf" => 100.0,
            x => x,
        };
        rows.push(pair(name, va, vb, full, &|v| crate::format::decimal(v, 2)));
    }
    let epochs = |v: &Value| v["n_epochs"].as_u64().unwrap_or(0).to_string();
    rows.push(muted_el(format!(
        "{} · {}",
        crate::i18n::tf("compare.epochsA", &[("n", &epochs(a))]),
        crate::i18n::tf("compare.epochsB", &[("n", &epochs(b))])
    )));
    inset_group(t("compare.scores"), rows)
}

/// The two as clouds, turned by dragging.
fn clouds(c: &Clouds, angle: &Angle) -> El {
    let (a, b, held) = c;
    let named =
        |side: Side, label: &str| hstack(widgets::Space::S, [mark(side), text(t(label)).css("font-size: 12px")]);
    inset_group(
        t("app.compare.space"),
        [
            crate::pages::scatter3d::view(
                t("app.compare.space"),
                vec![(a.clone(), colour(Side::A)), (b.clone(), colour(Side::B))],
                widgets::color::MUTED(),
                angle.0.clone(),
            ),
            hstack(
                widgets::Space::L,
                [named(Side::A, "compare.sessionA"), named(Side::B, "compare.sessionB")],
            )
            .css("flex-wrap: wrap"),
            muted_el(crate::i18n::tf(
                "app.compare.spaceNote",
                &[("pct", &format!("{:.0}", held * 100.0))],
            )),
        ],
    )
}

/// The body's signals measured in both.
fn body(a: &Value, b: &Value) -> Option<El> {
    use crate::pages::body::summaries;
    let rows: Vec<El> = summaries(a)
        .filter_map(|(sig, sa)| {
            let (_, sb) = summaries(b).find(|(other, _)| other.id == sig.id)?;
            let (va, vb) = (sa["mean"].as_f64()?, sb["mean"].as_f64()?);
            let full = va.abs().max(vb.abs()).max(f64::EPSILON);
            Some(pair(sig.name(), va, vb, full, &|v| sig.shown(v)))
        })
        .collect();
    (!rows.is_empty()).then(|| inset_group(t("app.body.title"), rows))
}

/// One measure in both: a bar (of `full`) and a figure each, and the change.
fn pair(name: String, va: f64, vb: f64, full: f64, shown: &dyn Fn(f64) -> String) -> El {
    let line = |side: Side, v: f64| {
        hstack(
            widgets::Space::S,
            [
                widgets::meter_el((v / full) as f32, colour(side)).css("flex: 1; min-width: 40px"),
                text(shown(v)).css("text-align: right; min-width: 64px; flex-shrink: 0; font-size: 12px"),
            ],
        )
        .fill_width()
    };
    // As shown: what rounds to nothing did not change.
    let d = vb - va;
    let same = shown(va) == shown(vb);
    let said = if same {
        "—".to_string()
    } else {
        format!("{} {}", if d > 0.0 { "▲" } else { "▼" }, shown(d.abs()))
    };
    // By its sign, not in a colour: up is not better (drowsiness).
    let diff = text(said)
        .css("width: 92px; text-align: right; flex-shrink: 0; font-size: 12px; font-weight: 500")
        .when(same, |e| e.foreground(Token::SecondaryText));
    hstack(
        widgets::Space::M,
        [
            text(name).css("flex: 0 1 150px; min-width: 90px").wraps(),
            vstack(4.0, [line(Side::A, va), line(Side::B, vb)]).css("flex: 1 1 160px; min-width: 0"),
            diff,
        ],
    )
    .fill_width()
    .padding_edges(Edge::Vertical, 2.0)
    .as_row()
}

/// How they moved: A over B, on one scale.
fn trends(sa: &[Value], sb: &[Value]) -> El {
    let mut rows = vec![];
    for (key, name) in named(TRENDS) {
        let line = |s: &[Value]| -> Vec<f32> { s.iter().filter_map(|r| r[key].as_f64()).map(|v| v as f32).collect() };
        let (la, lb) = (line(sa), line(sb));
        if la.len() < 2 && lb.len() < 2 {
            continue;
        }
        let range = widgets::extent(la.iter().chain(&lb));
        let mut head = vec![text(name.clone()).fill_width()];
        head.extend(range.map(widgets::range_el));
        let chart = |s: Side, values: Vec<f32>| {
            hstack(
                widgets::Space::S,
                [
                    mark(s),
                    threers::ui::view::line_chart_in_color(
                        format!("{name} {}", if s == Side::A { "A" } else { "B" }),
                        values,
                        36.0,
                        &widgets::css_rgba(colour(s)),
                        range,
                    )
                    .fill_width(),
                ],
            )
            .css("flex: 1 1 240px; min-width: 0")
        };
        rows.push(
            vstack(
                6.0,
                [
                    hstack(widgets::Space::S, head).fill_width(),
                    hstack(widgets::Space::M, [chart(Side::A, la), chart(Side::B, lb)])
                        .css("flex-wrap: wrap; row-gap: 6px")
                        .fill_width(),
                ],
            )
            .fill_width()
            .padding_edges(Edge::Vertical, 2.0)
            .as_row(),
        );
    }
    inset_group(t("history.charts"), rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_two_are_compared_and_each_side_reads_its_own() {
        let mut s = State::default();
        let sent = s.receive(
            &[Fetched::Json {
                tag: T_SESSIONS,
                value: json!([
                    { "session_start_utc": 100, "session_end_utc": 160 },
                    { "session_start_utc": 300, "session_end_utc": 345 },
                    { "session_start_utc": 200, "session_end_utc": 250 },
                    { "session_start_utc": null, "session_end_utc": null },
                ]),
            }],
            None,
        );
        assert_eq!(
            s.chosen,
            [Some((200, 250)), Some((300, 345))],
            "the one before as A, the newest as B"
        );
        assert_eq!(s.sessions.as_ref().unwrap().len(), 3, "sessions without times left out");
        assert_eq!(
            sent.len(),
            7,
            "metrics, series and the body for each side, and both laid out"
        );
        let umap = format!("{:?}", sent.last().unwrap());
        assert!(
            umap.contains(super::super::umap::PATH) && umap.contains("aStartUtc"),
            "{umap}"
        );
        assert!(s.umap_pending);
        // The layout, read; a failed one is a note, not the page's error.
        s.receive(
            &[Fetched::Json {
                tag: T_UMAP,
                value: json!({ "points": [
                    { "x": 1.0, "y": 0.0, "z": 0.0, "session": 0 },
                    { "x": -1.0, "y": 0.0, "z": 0.0, "session": 1 },
                ], "dim": 8, "backend": "cpu" }),
            }],
            None,
        );
        assert!(!s.umap_pending);
        assert_eq!(s.umap.as_ref().map(|l| (l.a.len(), l.b.len())), Some((1, 1)));
        s.update(Msg::Swap);
        assert!(s.umap.as_ref().unwrap().a[0][0] < 0.0, "swapped with the recordings");
        s.update(Msg::Swap);
        s.receive(
            &[
                Fetched::Json {
                    tag: "compare.metrics.b",
                    value: json!({ "relaxation": 2.0 }),
                },
                Fetched::Json {
                    tag: "compare.ts.a",
                    value: json!([{ "relaxation": 1.0 }]),
                },
            ],
            None,
        );
        assert!(s.metrics[1].is_some() && s.metrics[0].is_none());
        assert_eq!(s.series[0].as_ref().unwrap().len(), 1);
    }
}
