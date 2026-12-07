// SPDX-License-Identifier: GPL-3.0-only
//! `/labels`: every label, searched by substring or by meaning (the
//! embedding index), edited in place, deleted after a confirmation, and
//! re-embedded when the embedding model changed. A port of src/routes/labels.

use std::time::{Duration, Instant};

use serde_json::json;
use skill_daemon_common::{LabelEmbeddingStatus, LabelEntry, LabelSearchResponse, ReembedResponse};
use threers::ui::binding::Binding;
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::input::Input;
use threers::ui::view::{
    Edge, HorizontalAlignment, VerticalAlignment, button, divider, hstack, inset_group, search_field, text,
    text_editor, text_field, title_bar, vstack,
};
use threers::ui::{NodeId, Role, Semantics, Ui};

use crate::daemon::{Fetch, Fetched, Method, Request};
use crate::i18n::{t, tf};
use crate::pages::Action;
use crate::shell::Shell;
use crate::widgets::{self, El, act, choices_el, confirm_el, end_row_el, flow_el, muted_el, note_el, small_el};

pub const PAGE_SIZE: usize = 50;
/// How long typing must pause before a semantic search goes out.
pub const SEARCH_DEBOUNCE: Duration = Duration::from_millis(420);
const REEMBED: &str = "labels.reembed";

/// What the page holds between frames. The text of the search box and the
/// edit fields lives here too, bound to the controls.
#[derive(Debug, Default)]
pub struct State {
    pub query: String,
    pub semantic: bool,
    pub page: usize,
    pub editing: Option<i64>,
    pub edit_text: String,
    pub edit_context: String,
    pub confirm_delete: Option<i64>,
    /// `None` until the first answer.
    pub labels: Option<Vec<LabelEntry>>,
    /// The last semantic search answered.
    pub search: Option<(String, LabelSearchResponse)>,
    /// A semantic search asked for and not answered yet.
    pub searching: Option<String>,
    /// When the query last changed, while a semantic search for it is due.
    pub search_due: Option<Instant>,
    pub status: Option<LabelEmbeddingStatus>,
    pub reembed_dismissed: bool,
    pub reembedding: bool,
    /// The outcome of a re-embed: whether it worked, and what to say.
    pub notice: Option<(bool, String)>,
}

/// What the page's buttons and keys ask for.
#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Semantic(bool),
    Page(usize),
    Edit(i64),
    CancelEdit,
    Save(i64),
    AskDelete(i64),
    CancelDelete,
    Delete(i64),
    Reembed,
    DismissReembed,
    /// Enter in the search box: search now, without waiting.
    SearchNow,
}

/// What the page reads when it opens.
pub fn on_enter() -> Vec<Request> {
    vec![
        Request::Fetch(Fetch::Labels),
        Request::Fetch(Fetch::LabelEmbeddingStatus),
    ]
}

impl State {
    /// Applies `msg`; returns what to ask the daemon.
    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        match msg {
            Msg::Semantic(on) => {
                self.semantic = on;
                self.page = 0;
                self.search_due = (on && !self.query.trim().is_empty()).then(Instant::now);
            }
            Msg::Page(p) => self.page = p,
            Msg::Edit(id) => {
                if let Some(l) = self.label(id) {
                    (self.edit_text, self.edit_context) = (l.text.clone(), l.context.clone().unwrap_or_default());
                    self.editing = Some(id);
                    self.confirm_delete = None;
                }
            }
            Msg::CancelEdit => self.editing = None,
            Msg::Save(id) => {
                let (text, context) = (self.edit_text.trim().to_string(), self.edit_context.trim().to_string());
                if text.is_empty() {
                    return vec![];
                }
                // As the web page does: shown changed at once, then read back.
                if let Some(l) = self.labels.iter_mut().flatten().find(|l| l.id == id) {
                    (l.text, l.context) = (text.clone(), Some(context.clone()));
                }
                self.editing = None;
                return vec![Request::Call {
                    method: Method::Put,
                    path: format!("/v1/labels/{id}"),
                    body: json!({ "text": text, "context": context }),
                    tag: None,
                    then: vec![Fetch::Labels],
                }];
            }
            Msg::AskDelete(id) => {
                self.confirm_delete = Some(id);
                self.editing = None;
            }
            Msg::CancelDelete => self.confirm_delete = None,
            Msg::Delete(id) => {
                if let Some(ls) = &mut self.labels {
                    ls.retain(|l| l.id != id);
                }
                self.confirm_delete = None;
                return vec![Request::Call {
                    method: Method::Delete,
                    path: format!("/v1/labels/{id}"),
                    body: serde_json::Value::Null,
                    tag: None,
                    then: vec![Fetch::Labels, Fetch::LabelEmbeddingStatus],
                }];
            }
            Msg::Reembed => {
                self.reembedding = true;
                self.notice = None;
                return vec![
                    Request::post("/v1/labels/reembed", json!({}))
                        .tagged(REEMBED)
                        .then(vec![Fetch::LabelEmbeddingStatus, Fetch::Labels]),
                ];
            }
            Msg::DismissReembed => self.reembed_dismissed = true,
            Msg::SearchNow => {
                self.search_due = None;
                return self.search_request();
            }
        }
        vec![]
    }

    /// The query was typed into.
    pub fn query_changed(&mut self) {
        self.page = 0;
        self.search_due = (self.semantic && !self.query.trim().is_empty()).then(Instant::now);
    }

    /// When a debounced search falls due.
    pub fn deadline(&self) -> Option<Instant> {
        self.search_due.map(|t| t + SEARCH_DEBOUNCE)
    }

    /// The search, once its debounce is over.
    pub fn tick(&mut self, now: Instant) -> Vec<Request> {
        match self.deadline() {
            Some(due) if now >= due => {
                self.search_due = None;
                self.search_request()
            }
            _ => vec![],
        }
    }

    fn search_request(&mut self) -> Vec<Request> {
        let q = self.query.trim().to_string();
        if !self.semantic || q.is_empty() {
            return vec![];
        }
        self.searching = Some(q.clone());
        vec![Request::Fetch(Fetch::LabelSearch { query: q })]
    }

    /// Takes what the daemon sent that is the page's.
    pub fn receive(&mut self, fetched: &[Fetched], error: Option<&str>) {
        for f in fetched {
            match f {
                Fetched::Labels(ls) => self.labels = Some(ls.clone()),
                Fetched::LabelEmbeddingStatus(s) => self.status = Some(s.clone()),
                Fetched::LabelSearch { query, response } => {
                    if self.searching.as_deref() == Some(query.as_str()) {
                        self.searching = None;
                    }
                    self.search = Some((query.clone(), response.clone()));
                }
                Fetched::Called { tag: REEMBED, response } => {
                    self.reembedding = false;
                    let r: ReembedResponse = serde_json::from_value(response.clone()).unwrap_or_default();
                    self.notice = Some(if r.ok {
                        (
                            true,
                            tf(
                                "labels.reindex.done",
                                &[("updated", &r.updated.unwrap_or(0).to_string())],
                            ),
                        )
                    } else {
                        let e = r.error.unwrap_or_else(|| "unknown".into());
                        (false, tf("labels.reindex.error", &[("error", &e)]))
                    });
                }
                Fetched::Called { .. } | Fetched::WhatsNewSeen(_) | Fetched::Json { .. } => {}
            }
        }
        if let Some(e) = error {
            // Whatever was in flight is not coming.
            self.searching = None;
            if self.reembedding {
                self.reembedding = false;
                self.notice = Some((false, tf("labels.reindex.error", &[("error", e)])));
            }
        }
    }

    fn label(&self, id: i64) -> Option<&LabelEntry> {
        self.labels.iter().flatten().find(|l| l.id == id)
    }
}

/// A label as a row shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: i64,
    pub text: String,
    pub context: String,
    pub when: String,
    pub duration: String,
    /// Semantic similarity in percent, in semantic mode.
    pub similarity: Option<u8>,
}

/// The re-embed banner: how many labels are stale, and the labels per model
/// (`true` for the current one).
#[derive(Debug, Clone, PartialEq)]
pub struct Reembed {
    pub stale: i64,
    pub total: i64,
    pub models: Vec<(String, i64, bool)>,
}

/// What the body shows; equal models draw the same.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    /// `None` while loading.
    pub rows: Option<Vec<Row>>,
    /// All labels, before any search.
    pub total: usize,
    /// Labels the search matches.
    pub matching: usize,
    pub page: usize,
    pub pages: usize,
    pub semantic: bool,
    pub query: String,
    pub searching: bool,
    pub search_error: Option<String>,
    pub editing: Option<i64>,
    pub confirm_delete: Option<i64>,
    /// While some labels need re-embedding.
    pub reembed: Option<Reembed>,
    pub reembedding: bool,
    pub notice: Option<(bool, String)>,
    pub error: Option<String>,
}

/// Similarity from cosine distance (0 = identical, 2 = opposite), as the web page shows it.
pub fn similarity(distance: f32) -> u8 {
    ((1.0 - distance / 2.0) * 100.0).clamp(0.0, 100.0).round() as u8
}

pub fn model(s: &State, error: Option<&str>) -> Model {
    let q = s.query.trim().to_string();
    let rows = s.labels.as_ref().map(|labels| -> Vec<(LabelEntry, Option<u8>)> {
        if !s.semantic {
            let lq = q.to_lowercase();
            return labels
                .iter()
                .filter(|l| {
                    lq.is_empty()
                        || l.text.to_lowercase().contains(&lq)
                        || l.context.as_deref().unwrap_or("").to_lowercase().contains(&lq)
                })
                .map(|l| (l.clone(), None))
                .collect();
        }
        if q.is_empty() {
            return labels.iter().map(|l| (l.clone(), None)).collect();
        }
        // Ranked as the index ranks them; labels it never embedded are left out.
        match &s.search {
            Some((sq, r)) if *sq == q => r
                .results
                .iter()
                .filter_map(|h| {
                    labels
                        .iter()
                        .find(|l| l.id == h.label_id)
                        .map(|l| (l.clone(), Some(similarity(h.distance))))
                })
                .collect(),
            _ => vec![],
        }
    });
    let matching = rows.as_ref().map_or(0, Vec::len);
    let pages = matching.div_ceil(PAGE_SIZE).max(1);
    let page = s.page.min(pages - 1);
    let rows = rows.map(|rs| {
        rs.into_iter()
            .skip(page * PAGE_SIZE)
            .take(PAGE_SIZE)
            .map(|(l, similarity)| Row {
                id: l.id,
                when: crate::format::when(l.created_at),
                duration: crate::format::elapsed(l.eeg_end.saturating_sub(l.eeg_start)),
                text: l.text,
                context: l.context.unwrap_or_default(),
                similarity,
            })
            .collect()
    });
    let reembed = s
        .status
        .as_ref()
        .filter(|st| st.stale > 0 && !s.reembed_dismissed)
        .map(|st| {
            let models = st
                .models
                .iter()
                .flatten()
                .map(|(m, n)| (m.clone(), *n, *m == st.current_model))
                .collect();
            Reembed {
                stale: st.stale,
                total: st.total,
                models,
            }
        });
    let search_error = match &s.search {
        Some((sq, r)) if s.semantic && *sq == q => r.error.clone(),
        _ => None,
    };
    Model {
        rows,
        total: s.labels.as_ref().map_or(0, Vec::len),
        matching,
        page,
        pages,
        semantic: s.semantic,
        searching: s.semantic && (s.searching.is_some() || s.search_due.is_some()),
        query: q,
        search_error,
        editing: s.editing,
        confirm_delete: s.confirm_delete,
        reembed,
        reembedding: s.reembedding,
        notice: s.notice.clone(),
        error: error.map(str::to_string),
    }
}

fn msg(m: Msg) -> Action {
    Action::Labels(m)
}

/// The parts built once when the page opens: the title and the search box
/// (it keeps its caret and focus while the list below changes). Returns the
/// box the body is drawn into.
pub fn frame(ui: &mut Ui, input: &mut Input<Shell>, shell: &Shell, parent: NodeId) -> NodeId {
    let query = Binding::new(
        |s: &Shell| s.labels.query.clone(),
        |s: &mut Shell, q| s.labels.query = q,
    )
    .on_set(|s, _| s.labels.query_changed());
    // Built once: the box keeps its text and caret as the list redraws.
    widgets::mount(
        ui,
        input,
        shell,
        parent,
        vec![
            title_bar(t("labels.title"), "", []),
            // Enter searches at once, in semantic mode.
            search_field(t("labels.searchPlaceholder"), query).on_submit(|s: &mut Shell| {
                if s.labels.semantic {
                    s.labels_msg(Msg::SearchNow);
                }
            }),
        ],
    );
    widgets::vstack(ui, parent, widgets::Space::M)
}

/// The body: mode, banners, the list and its pages. Returns a node to focus
/// (the edit field, when editing starts).
pub fn render(ui: &mut Ui, input: &mut Input<Shell>, shell: &Shell, parent: NodeId, m: &Model) -> Option<NodeId> {
    let root = widgets::mount(ui, input, shell, parent, view(m));
    m.editing?;
    // The edit field, found as assistive technology finds it.
    let name = t("labels.editLabel");
    fn find(ui: &Ui, id: NodeId, name: &str) -> Option<NodeId> {
        if ui
            .semantics(id)
            .is_some_and(|s| matches!(s.role, Role::TextBox | Role::TextArea) && s.label.as_deref() == Some(name))
        {
            return Some(id);
        }
        ui.children(id).iter().find_map(|&c| find(ui, c, name))
    }
    find(ui, root, &name)
}

/// A field of the label being edited: Esc cancels, ⌘/Ctrl+Enter saves, as
/// on the web page.
fn edit_keys(field: El, id: i64) -> El {
    field.after_build(move |ui, input, _, node| {
        let f = ui.children(node).first().copied().unwrap_or(node);
        input.on_key(f, move |s: &mut Shell, _, key, m, _| match key {
            "Escape" => {
                s.labels_msg(Msg::CancelEdit);
                true
            }
            "Enter" if m.meta || m.control => {
                s.labels_msg(Msg::Save(id));
                true
            }
            _ => false,
        });
    })
}

pub fn view(m: &Model) -> Vec<El> {
    let mut els = vec![search_bar(m)];
    els.extend(semantic_hint(m));
    els.extend(m.reembed.as_ref().map(|r| stale_notice(m, r)));
    if let Some((ok, said)) = &m.notice {
        els.push(widgets::said_el(*ok, said));
    }
    if let Some(e) = &m.error {
        els.push(widgets::error_el(e.as_str()));
    }
    let Some(rows) = &m.rows else {
        els.push(widgets::loading_el());
        return els;
    };
    if rows.is_empty() {
        els.push(nothing(m));
        return els;
    }
    // Rows with a line between, as a list.
    let mut list = vec![];
    for (i, r) in rows.iter().enumerate() {
        if i > 0 {
            list.push(divider());
        }
        list.push(row(m, r));
    }
    els.push(
        inset_group("", list)
            .css("gap: 0")
            .semantics(Semantics::new(Role::List).label(t("labels.title"))),
    );
    if m.pages > 1 {
        els.push(pager(m));
    }
    els
}

/// `Page 1 of 3`.
fn page_of(m: &Model) -> String {
    tf(
        "labels.page",
        &[("page", &(m.page + 1).to_string()), ("total", &m.pages.to_string())],
    )
}

/// How to search and what it found, then the page's action at the end.
fn search_bar(m: &Model) -> El {
    // Exact / semantic (a choice, not an action), and what the search found.
    let modes = choices_el(
        vec![
            (t("labels.search.exact"), msg(Msg::Semantic(false))),
            (t("labels.search.semantic"), msg(Msg::Semantic(true))),
        ],
        Some(usize::from(m.semantic)),
    )
    .help(if m.semantic {
        t("labels.search.semanticTitle")
    } else {
        t("labels.search.exactTitle")
    })
    .css("align-self: auto; min-width: auto; flex-shrink: 0");
    let count = if m.pages > 1 {
        format!(
            "{} · {}",
            tf("labels.totalLabels", &[("n", &m.matching.to_string())]),
            page_of(m)
        )
    } else {
        tf("labels.totalLabels", &[("n", &m.matching.to_string())])
    };
    hstack(
        widgets::Space::S,
        [
            modes,
            // Nothing counted until the labels are in.
            text(count)
                .when(m.rows.is_none(), El::hidden)
                .foreground(Token::SecondaryText)
                .padding_edges(Edge::Horizontal, widgets::Space::S)
                .fill_width()
                .css("flex-basis: 70px; white-space: nowrap"),
            button(
                crate::pages::Route::Label.title(),
                act(Action::Navigate(crate::pages::Route::Label)),
            )
            .button_style(ButtonKind::Primary),
        ],
    )
    .fill_width()
    .css("font-size: 13px; flex-wrap: wrap")
}

/// What marked a label that no one wrote (a paradigm, a device), as the
/// daemon says it in the label's context.
pub fn marker_source(context: &str) -> Option<&str> {
    context.strip_prefix("marker from ")
}

/// What a search by meaning is doing, or why it finds nothing.
fn semantic_hint(m: &Model) -> Option<El> {
    let key = if !m.semantic {
        return None;
    } else if m.searching {
        "labels.search.searching"
    } else if m.search_error.is_some() {
        "labels.search.noIndex"
    } else if m.query.is_empty() {
        "labels.search.semanticHint"
    } else {
        return None;
    };
    Some(muted_el(t(key)))
}

/// Labels embedded by another model: offers to re-embed them.
fn stale_notice(m: &Model, r: &Reembed) -> El {
    let Reembed { stale, total, models } = r;
    let mut c = vec![
        text(t("labels.reindex.title")).bold().modify(widgets::warn_tone),
        muted_el(tf(
            "labels.reindex.desc",
            &[("stale", &stale.to_string()), ("total", &total.to_string())],
        )),
    ];
    if models.len() > 1 {
        let mut row = vec![small_el(t("labels.reindex.models"))];
        row.extend(models.iter().map(|(model, n, current)| {
            note_el(
                format!("{model} ({n})"),
                if *current { Token::Success } else { Token::SecondaryText },
            )
            .css("padding: 2px 8px; border-radius: 9px")
            .border(Token::Border, 1.0)
        }));
        c.push(flow_el(row));
    }
    let label = t(if m.reembedding {
        "labels.reindex.running"
    } else {
        "labels.reindex.btn"
    });
    c.push(hstack(
        widgets::Space::S,
        [
            button(label, act(msg(Msg::Reembed)))
                .button_style(ButtonKind::Primary)
                .disabled(m.reembedding),
            button(t("common.dismiss"), act(msg(Msg::DismissReembed))).button_style(ButtonKind::Plain),
        ],
    ));
    inset_group("", c).fixed_color("border-color", &widgets::css_rgba(widgets::color::WARN()))
}

/// No labels, or none found.
fn nothing(m: &Model) -> El {
    let c = if m.total == 0 {
        vec![widgets::empty_el(
            r#"<path d="M20.6 13.4 13.4 20.6a2 2 0 0 1-2.8 0L2 12V2h10l8.6 8.6a2 2 0 0 1 0 2.8z"/><circle cx="7" cy="7" r="1"/>"#,
            t("labels.noLabels"),
            t("labels.noLabelsHint"),
        )]
    } else if !m.searching {
        vec![text(tf("labels.search.noResults", &[("q", &m.query)])).bold().wraps()]
    } else {
        vec![]
    };
    inset_group("", c).alignment(HorizontalAlignment::Center)
}

/// A label: shown, being edited, or asked about before it is deleted.
fn row(m: &Model, r: &Row) -> El {
    let body = if m.editing == Some(r.id) {
        editor(r)
    } else if m.confirm_delete == Some(r.id) {
        vec![confirm_el(
            &t("labels.confirmDelete"),
            &t("labels.yesDelete"),
            msg(Msg::Delete(r.id)),
            msg(Msg::CancelDelete),
        )]
    } else {
        shown(r)
    };
    vstack(widgets::Space::S, body)
        .alignment(HorizontalAlignment::Leading)
        .fill_width()
        .padding_edges(Edge::Vertical, widgets::Space::M)
        .semantics(Semantics::new(Role::ListItem).label(r.text.as_str()))
        .key(r.id.to_string())
}

fn editor(r: &Row) -> Vec<El> {
    let text_b = Binding::new(
        |s: &Shell| s.labels.edit_text.clone(),
        |s: &mut Shell, v| s.labels.edit_text = v,
    );
    let context = Binding::new(
        |s: &Shell| s.labels.edit_context.clone(),
        |s: &mut Shell, v| s.labels.edit_context = v,
    );
    vec![
        edit_keys(text_field(t("labels.editLabel"), text_b), r.id),
        edit_keys(text_editor(t("label.contextPlaceholder"), context, 3), r.id),
        end_row_el([
            button(t("common.cancel"), act(msg(Msg::CancelEdit))).button_style(ButtonKind::Plain),
            button(t("labels.saveEdit"), act(msg(Msg::Save(r.id)))).button_style(ButtonKind::Primary),
        ]),
    ]
}

fn shown(r: &Row) -> Vec<El> {
    let mut info = vec![text(r.text.as_str()).css("font-size: 15px").wraps()];
    let marker = marker_source(&r.context);
    if !r.context.is_empty() && marker.is_none() {
        let preview: String = r.context.chars().take(200).collect();
        let more = if r.context.chars().count() > 200 { "…" } else { "" };
        info.push(
            text(format!("{preview}{more}"))
                .css("font-size: 13px; font-style: italic")
                .foreground(Token::SecondaryText)
                .wraps(),
        );
    }
    let mut meta = vec![text(r.when.as_str())];
    if let Some(source) = marker {
        meta.push(text(tf("app.labels.marker", &[("source", source)])));
    }
    // A moment marked has no length to tell.
    if r.duration != crate::format::elapsed(0) {
        meta.push(text(format!("{} {}", t("labels.duration"), r.duration)));
    }
    if let Some(pct) = r.similarity {
        let shown = text(format!("{pct}%")).bold();
        meta.push(
            match pct {
                95.. => shown.foreground(Token::Success),
                87..=94 => shown.modify(widgets::accent_text),
                77..=86 => shown.modify(widgets::warn_tone),
                _ => shown.foreground(Token::SecondaryText),
            }
            .css("padding: 2px 8px; border-radius: 9px")
            .semantics(
                Semantics::new(Role::StaticText)
                    .label(t("labels.search.simTitle"))
                    .value(format!("{pct}%")),
            ),
        );
    }
    info.push(
        hstack(widgets::Space::M, meta)
            .css("font-size: 12px")
            .foreground(Token::SecondaryText),
    );
    vec![
        hstack(
            widgets::Space::S,
            [
                vstack(widgets::Space::XXS, info)
                    .alignment(HorizontalAlignment::Leading)
                    .fill_width(),
                threers::ui::view::menu(
                    t("app.chat.more"),
                    Some(widgets::MORE_ICON),
                    vec![t("labels.edit"), t("history.delete")],
                    {
                        let id = r.id;
                        move |s: &mut Shell, i| {
                            s.perform(msg(if i == 0 { Msg::Edit(id) } else { Msg::AskDelete(id) }));
                        }
                    },
                ),
            ],
        )
        .vertical_alignment(VerticalAlignment::Top)
        .fill_width(),
    ]
}

fn pager(m: &Model) -> El {
    let mut pager = vec![];
    if m.page > 0 {
        pager.push(button(t("common.prev"), act(msg(Msg::Page(m.page - 1)))));
    }
    pager.push(text(page_of(m)).foreground(Token::SecondaryText));
    if m.page + 1 < m.pages {
        pager.push(button(t("common.next"), act(msg(Msg::Page(m.page + 1)))));
    }
    hstack(widgets::Space::S, pager)
        .css("justify-content: center; font-size: 13px")
        .fill_width()
}

#[cfg(test)]
mod tests {
    use super::*;
    use skill_daemon_common::LabelSearchHit;

    pub fn label(id: i64, text: &str, context: &str) -> LabelEntry {
        LabelEntry {
            id,
            text: text.into(),
            context: Some(context.into()),
            eeg_start: 1_795_200_000,
            eeg_end: 1_795_200_187,
            created_at: 1_795_200_000.0,
            embedding_model: None,
        }
    }

    fn state() -> State {
        State {
            labels: Some(vec![
                label(1, "eyes closed, relaxed", "baseline before coffee"),
                label(2, "deep focus on code review", ""),
                label(3, "meditation after lunch", "10 minutes"),
            ]),
            ..State::default()
        }
    }

    fn ids(m: &Model) -> Vec<i64> {
        m.rows.iter().flatten().map(|r| r.id).collect()
    }

    #[test]
    fn exact_search_matches_text_and_context_any_case() {
        let mut s = state();
        assert_eq!(ids(&model(&s, None)), [1, 2, 3]);
        s.query = "COFFEE".into();
        assert_eq!(ids(&model(&s, None)), [1]);
        s.query = "focus".into();
        let m = model(&s, None);
        assert_eq!(ids(&m), [2]);
        assert_eq!((m.matching, m.total), (1, 3));
        assert_eq!(m.rows.unwrap()[0].duration, "3m 07s");
    }

    #[test]
    fn semantic_search_is_debounced_then_ranked_by_the_index() {
        let mut s = state();
        s.update(Msg::Semantic(true));
        s.query = "concentration".into();
        s.query_changed();
        let start = s.search_due.unwrap();
        assert!(s.tick(start).is_empty(), "not before the debounce");
        assert!(model(&s, None).searching);
        let sent = s.tick(start + SEARCH_DEBOUNCE);
        assert_eq!(
            sent,
            [Request::Fetch(Fetch::LabelSearch {
                query: "concentration".into()
            })]
        );
        s.receive(
            &[Fetched::LabelSearch {
                query: "concentration".into(),
                response: LabelSearchResponse {
                    results: vec![
                        LabelSearchHit {
                            label_id: 2,
                            distance: 0.30,
                        },
                        LabelSearchHit {
                            label_id: 99,
                            distance: 0.35,
                        },
                        LabelSearchHit {
                            label_id: 3,
                            distance: 0.40,
                        },
                    ],
                    error: None,
                },
            }],
            None,
        );
        let m = model(&s, None);
        assert!(!m.searching);
        assert_eq!(ids(&m), [2, 3], "ranked, and a label the list lacks is left out");
        assert_eq!(m.rows.unwrap()[0].similarity, Some(85));
    }

    #[test]
    fn edit_save_and_delete_go_to_the_daemon() {
        let mut s = state();
        s.update(Msg::Edit(3));
        assert_eq!(
            (s.edit_text.as_str(), s.edit_context.as_str()),
            ("meditation after lunch", "10 minutes")
        );
        s.edit_text = "  meditation, 20 min ".into();
        let sent = s.update(Msg::Save(3));
        assert!(
            matches!(&sent[..], [Request::Call { method: Method::Put, path, body, .. }]
            if path == "/v1/labels/3" && body["text"] == "meditation, 20 min")
        );
        assert_eq!(s.editing, None);
        assert_eq!(s.label(3).unwrap().text, "meditation, 20 min");

        s.edit_text = "   ".into();
        s.editing = Some(1);
        assert!(s.update(Msg::Save(1)).is_empty(), "an empty label is not saved");

        s.update(Msg::AskDelete(2));
        assert_eq!(model(&s, None).confirm_delete, Some(2));
        let sent = s.update(Msg::Delete(2));
        assert!(matches!(&sent[..], [Request::Call { method: Method::Delete, path, .. }] if path == "/v1/labels/2"));
        assert_eq!(ids(&model(&s, None)), [1, 3]);
    }

    #[test]
    fn reembed_reports_back() {
        crate::i18n::set_language("en");
        let mut s = state();
        s.status = Some(LabelEmbeddingStatus {
            current_model: "new".into(),
            total: 3,
            stale: 2,
            models: Some([("old".to_string(), 2), ("new".to_string(), 1)].into()),
        });
        assert_eq!(model(&s, None).reembed.unwrap().stale, 2);
        let sent = s.update(Msg::Reembed);
        assert!(matches!(&sent[..], [Request::Call { tag: Some(REEMBED), .. }]));
        assert!(model(&s, None).reembedding);
        s.receive(
            &[Fetched::Called {
                tag: REEMBED,
                response: json!({ "ok": true, "updated": 2 }),
            }],
            None,
        );
        assert_eq!(
            model(&s, None).notice,
            Some((true, "Re-embedding complete — 2 labels updated.".into()))
        );
        s.update(Msg::DismissReembed);
        assert!(model(&s, None).reembed.is_none());
    }

    #[test]
    fn pages_of_fifty() {
        let mut s = State {
            labels: Some((1..=120).map(|i| label(i, &format!("label {i}"), "")).collect()),
            ..State::default()
        };
        let m = model(&s, None);
        assert_eq!((m.pages, m.rows.as_ref().unwrap().len()), (3, 50));
        s.update(Msg::Page(2));
        let m = model(&s, None);
        assert_eq!(m.rows.unwrap().len(), 20);
        s.query = "label 11".into();
        s.query_changed();
        assert_eq!(model(&s, None).page, 0, "a new query starts at the first page");
    }
}
