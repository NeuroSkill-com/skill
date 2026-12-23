// SPDX-License-Identifier: GPL-3.0-only
//! What's new: the changelog, a version at a time, newest released first,
//! or searched across every version. "Got it" records the version as seen
//! (the same setting the Tauri shell keeps), so it opens by itself only once
//! per version. A port of src/routes/whats-new.

use serde_json::json;
use threers::ui::binding::Binding;
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::input::Input;
use threers::ui::view::{button, hstack, inset_group, search_field, text, title_bar};
use threers::ui::{NodeId, Ui};

use crate::daemon::Request;
use crate::i18n::{t, tf};
use crate::pages::Action;
use crate::shell::Shell;
use crate::widgets::{self, El, act, markdown_el, muted_el};

const CHANGELOG: &str = include_str!("../../../../CHANGELOG.md");
pub const SEEN_PATH: &str = "/v1/ui/whats-new-seen";

/// One `## [version] — date` section.
#[derive(Debug, Clone, PartialEq)]
pub struct Version {
    pub version: String,
    pub date: String,
    pub body: String,
}

/// The changelog's sections that have a body, newest first, as the web
/// page splits them.
pub fn versions(raw: &str) -> Vec<Version> {
    let mut out: Vec<Version> = vec![];
    for line in raw.split_inclusive('\n') {
        let header = line
            .strip_prefix("## [")
            .and_then(|rest| rest.split_once(']'))
            .map(|(version, after)| {
                let date = after
                    .trim()
                    .trim_start_matches(['—', '–', '-'])
                    .split_whitespace()
                    .next()
                    .unwrap_or("");
                (version.trim().to_string(), date.to_string())
            });
        match (header, out.last_mut()) {
            (Some((version, date)), _) => out.push(Version {
                version,
                date,
                body: String::new(),
            }),
            (None, Some(v)) => v.body.push_str(line),
            (None, None) => {}
        }
    }
    for v in &mut out {
        v.body = v.body.trim().to_string();
    }
    out.retain(|v| !v.body.is_empty());
    out
}

pub fn all() -> &'static [Version] {
    static V: std::sync::OnceLock<Vec<Version>> = std::sync::OnceLock::new();
    V.get_or_init(|| versions(CHANGELOG))
}

/// Where the page opens: the newest released version (not Unreleased).
pub fn first_released() -> usize {
    all()
        .iter()
        .position(|v| !v.version.eq_ignore_ascii_case("unreleased"))
        .unwrap_or(0)
}

/// The version "Got it" records: this build's.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Newer,
    Older,
    GotIt,
}

/// What the page keeps while the app runs: the version on show and the search.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct State {
    pub index: usize,
    pub query: String,
}

impl State {
    pub fn new() -> Self {
        State {
            index: first_released(),
            query: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub index: usize,
    pub count: usize,
    pub query: String,
}

pub fn model(s: &State) -> Model {
    Model {
        index: s.index,
        count: all().len(),
        query: s.query.trim().to_string(),
    }
}

/// Moves `index` for `msg`; returns what to ask the daemon.
pub fn update(s: &mut State, msg: &Msg) -> Vec<Request> {
    match msg {
        Msg::Newer => s.index = s.index.saturating_sub(1),
        Msg::Older => s.index = (s.index + 1).min(all().len().saturating_sub(1)),
        Msg::GotIt => return vec![Request::post(SEEN_PATH, json!({ "value": APP_VERSION }))],
    }
    vec![]
}

/// "Version 0.1.4" (or "Unreleased"), with its date.
fn heading(v: &Version) -> String {
    let label = if v.version.eq_ignore_ascii_case("unreleased") {
        t("whatsNew.unreleased")
    } else {
        tf("whatsNew.version", &[("version", &v.version)])
    };
    if v.date.is_empty() {
        label
    } else {
        format!("{label} · {}", v.date)
    }
}

/// The notes' entries (each `- ` item, with its wrapped lines) that hold every
/// word of `query`, any case: per version, newest first, versions with none left out.
pub fn search(query: &str) -> Vec<(&'static Version, Vec<String>)> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return vec![];
    }
    all()
        .iter()
        .filter_map(|v| {
            let mut entries: Vec<String> = vec![];
            for line in v.body.lines() {
                if line.starts_with("- ") {
                    entries.push(line.to_string());
                } else if line.starts_with("  ")
                    && !line.trim().is_empty()
                    && let Some(last) = entries.last_mut()
                {
                    last.push('\n');
                    last.push_str(line);
                }
            }
            let hits: Vec<String> = entries
                .into_iter()
                .filter(|e| {
                    let e = e.to_lowercase();
                    words.iter().all(|w| e.contains(w.as_str()))
                })
                .collect();
            (!hits.is_empty()).then_some((v, hits))
        })
        .collect()
}

/// The title and the search box, kept while the page is open (the box keeps
/// its text and caret as the results redraw).
pub fn frame(ui: &mut Ui, input: &mut Input<Shell>, shell: &Shell, parent: NodeId) -> NodeId {
    let query = Binding::new(
        |s: &Shell| s.whats_new.query.clone(),
        |s: &mut Shell, q| s.whats_new.query = q,
    );
    widgets::mount(
        ui,
        input,
        shell,
        parent,
        vec![
            title_bar(
                t("whatsNew.title"),
                "",
                [button(t("whatsNew.gotIt"), act(Action::WhatsNew(Msg::GotIt))).button_style(ButtonKind::Primary)],
            ),
            search_field(t("whatsNew.searchPlaceholder"), query),
        ],
    );
    widgets::vstack(ui, parent, widgets::Space::L)
}

pub fn view(m: &Model) -> Vec<El> {
    if !m.query.is_empty() {
        let hits = search(&m.query);
        if hits.is_empty() {
            return vec![muted_el(tf("whatsNew.searchNoResults", &[("query", &m.query)]))];
        }
        return hits
            .into_iter()
            .map(|(v, entries)| inset_group(heading(v), [markdown_el(&entries.join("\n"))]))
            .collect();
    }
    let Some(v) = all().get(m.index) else {
        return vec![];
    };
    let go = |key: &str, m: Msg| button(t(key), act(Action::WhatsNew(m)));
    let mut nav = vec![];
    if m.index > 0 {
        nav.push(go("whatsNew.newer", Msg::Newer));
    }
    nav.push(text(heading(v)).foreground(Token::SecondaryText));
    nav.push(text(format!("{} / {}", m.index + 1, m.count)).foreground(Token::SecondaryText));
    if m.index + 1 < m.count {
        nav.push(go("whatsNew.older", Msg::Older));
    }
    vec![
        hstack(widgets::Space::S, nav).css("font-size: 13px"),
        // The notes' sections come right under the page's title.
        inset_group("", [markdown_el(&format!("\n{}", v.body).replace("\n### ", "\n## "))]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_as_the_web_page_does() {
        let raw = "# Changelog\n\nintro\n\n## [Unreleased]\n\n## [0.1.3] — 2026-11-20\n\n### Features\n\n- a\n\n## [0.1.2] - 2026-11-13\n\n- b\n";
        let v = versions(raw);
        assert_eq!(v.len(), 2, "an empty Unreleased is dropped");
        assert_eq!((v[0].version.as_str(), v[0].date.as_str()), ("0.1.3", "2026-11-20"));
        assert_eq!(v[0].body, "### Features\n\n- a");
        assert_eq!((v[1].version.as_str(), v[1].date.as_str()), ("0.1.2", "2026-11-13"));
    }

    #[test]
    fn the_real_changelog_opens_on_a_release() {
        let v = &all()[first_released()];
        assert!(!v.version.eq_ignore_ascii_case("unreleased"));
        assert!(!v.date.is_empty());
    }

    #[test]
    fn search_finds_entries_with_every_word_in_any_version() {
        // The first entry of the newest release, found by two of its words.
        let (v, first) = all()
            .iter()
            .find_map(|v| v.body.lines().find(|l| l.starts_with("- ")).map(|l| (v, l)))
            .expect("an entry");
        let words: Vec<&str> = first.split_whitespace().filter(|w| w.len() > 4).take(2).collect();
        let hits = search(&words.join(" ").to_uppercase());
        let found = hits.iter().find(|(h, _)| h.version == v.version).expect("its version");
        assert!(found.1.iter().any(|e| e.starts_with(first)));
        assert!(hits.iter().all(|(_, es)| es.iter().all(|e| {
            let e = e.to_lowercase();
            words.iter().all(|w| e.contains(&w.to_lowercase()))
        })));
        assert!(search("zzqx-no-such-word").is_empty());
        assert!(search("   ").is_empty());
    }

    #[test]
    fn newer_older_stay_in_range_and_got_it_records_this_version() {
        let mut i = State::default();
        update(&mut i, &Msg::Newer);
        assert_eq!(i.index, 0);
        for _ in 0..all().len() + 3 {
            update(&mut i, &Msg::Older);
        }
        assert_eq!(i.index, all().len() - 1);
        assert_eq!(
            update(&mut i, &Msg::GotIt),
            [Request::post(SEEN_PATH, json!({ "value": APP_VERSION }))]
        );
    }
}
