// SPDX-License-Identifier: GPL-3.0-only
//! What's new: the changelog, a version at a time, newest released first.
//! "Got it" records the version as seen (the same setting the Tauri shell
//! keeps), so it opens by itself only once per version. A port of
//! src/routes/whats-new.

use serde_json::json;
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{button, hstack, inset_group, text, title_bar};

use crate::daemon::Request;
use crate::i18n::{t, tf};
use crate::pages::Action;
use crate::widgets::{self, El, act, markdown_el};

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

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub index: usize,
    pub count: usize,
}

/// Moves `index` for `msg`; returns what to ask the daemon.
pub fn update(index: &mut usize, msg: &Msg) -> Vec<Request> {
    match msg {
        Msg::Newer => *index = index.saturating_sub(1),
        Msg::Older => *index = (*index + 1).min(all().len().saturating_sub(1)),
        Msg::GotIt => return vec![Request::post(SEEN_PATH, json!({ "value": APP_VERSION }))],
    }
    vec![]
}

pub fn view(m: &Model) -> Vec<El> {
    let Some(v) = all().get(m.index) else {
        return vec![title_bar(t("whatsNew.title"), "", [])];
    };
    let label = if v.version.eq_ignore_ascii_case("unreleased") {
        t("whatsNew.unreleased")
    } else {
        tf("whatsNew.version", &[("version", &v.version)])
    };
    let sub = if v.date.is_empty() {
        label
    } else {
        format!("{label} · {}", v.date)
    };
    let go = |key: &str, m: Msg| button(t(key), act(Action::WhatsNew(m)));
    let mut nav = vec![];
    if m.index > 0 {
        nav.push(go("whatsNew.newer", Msg::Newer));
    }
    nav.push(text(format!("{} / {}", m.index + 1, m.count)).foreground(Token::SecondaryText));
    if m.index + 1 < m.count {
        nav.push(go("whatsNew.older", Msg::Older));
    }
    vec![
        title_bar(
            t("whatsNew.title"),
            sub,
            [button(t("whatsNew.gotIt"), act(Action::WhatsNew(Msg::GotIt))).button_style(ButtonKind::Primary)],
        ),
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
    fn newer_older_stay_in_range_and_got_it_records_this_version() {
        let mut i = 0;
        update(&mut i, &Msg::Newer);
        assert_eq!(i, 0);
        for _ in 0..all().len() + 3 {
            update(&mut i, &Msg::Older);
        }
        assert_eq!(i, all().len() - 1);
        assert_eq!(
            update(&mut i, &Msg::GotIt),
            [Request::post(SEEN_PATH, json!({ "value": APP_VERSION }))]
        );
    }
}
