// SPDX-License-Identifier: GPL-3.0-only
//! The questions dropdown under an Ask box (the Live view's, the chat's):
//! the engine's `/v1/llm/suggest-related/stream`, read here, and its rows.
//!
//! The stream sends the questions with the words typed at once, then those
//! nearest by meaning merged with them (or `warming` while the small model
//! loads); every event names the draft it is for. A row says where the
//! question came from, how many times it was asked, and how likely it is the
//! one meant.

use serde_json::Value;
use threers::ui::environment::Token;
use threers::ui::view::{VerticalAlignment, hstack, text, vstack};
use threers::ui::{Role, Semantics};

use crate::daemon::Request;
use crate::i18n::{t, tf, tp};
use crate::shell::Shell;
use crate::widgets::{self, El};

/// One question in the dropdown.
#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    pub text: String,
    /// `history` (asked before), `bank`, `idea` or `generated`.
    pub source: String,
    /// Times asked before.
    pub times: u32,
    /// How likely it is the one meant (0 to 1, the list's adding to 1).
    pub likely: f32,
}

/// Asks for the dropdown of `draft`, its events tagged `tag`.
pub fn stream(draft: &str, tag: &'static str) -> Request {
    Request::Stream {
        path: "/v1/llm/suggest-related/stream".into(),
        body: serde_json::json!({ "draft": draft, "k": 6 }),
        tag,
    }
}

/// The dropdown as it stands, and which list it is (`quick`, `meaning`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Dropdown {
    pub list: Vec<Suggestion>,
    pub kind: String,
}

impl Dropdown {
    /// One event of the stream, for `draft` (what is in the box now): taken
    /// if it is for it. While the model loads, and where it found nothing,
    /// the words' list stays. Whether the list changed.
    pub fn take(&mut self, v: &Value, draft: &str) -> bool {
        let kind = v["kind"].as_str().unwrap_or("");
        if v["draft"].as_str() != Some(draft) || kind == "warming" {
            return false;
        }
        let list: Vec<Suggestion> = v["suggestions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|q| {
                Some(Suggestion {
                    text: q["text"].as_str()?.to_string(),
                    source: q["source"].as_str().unwrap_or("").to_string(),
                    times: q["times"].as_u64().unwrap_or(0) as u32,
                    likely: q["likely"].as_f64().unwrap_or(0.0) as f32,
                })
            })
            .collect();
        if kind == "meaning" && list.is_empty() && !self.list.is_empty() {
            return false;
        }
        self.list = list;
        self.kind = kind.to_string();
        true
    }
}

const CLOCK: &str = r#"<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>"#;
const BULB: &str =
    r#"<path d="M9 18h6M10 21h4M12 3a6 6 0 0 0-4 10.5c.7.7 1 1.5 1 2.5h6c0-1 .3-1.8 1-2.5A6 6 0 0 0 12 3z"/>"#;
const SPARK: &str = r#"<path d="M12 3l1.8 4.7L18.5 9.5l-4.7 1.8L12 16l-1.8-4.7L5.5 9.5l4.7-1.8z"/>"#;

/// How a row looks besides its question.
pub struct RowLooks {
    /// It says it takes Tab.
    pub tab: bool,
    /// It is picked (lit).
    pub picked: bool,
    /// Its likelihood is shown (something is typed).
    pub likely: bool,
}

/// One row: where it came from, the question, times asked, how likely; a
/// click runs `on_click` with its question.
pub fn row(q: &Suggestion, looks: RowLooks, on_click: impl Fn(&mut Shell, String) + 'static) -> El {
    let (icon, help) = match q.source.as_str() {
        "history" => (CLOCK, t("app.chat.suggestHistory")),
        "idea" => (BULB, t("app.live.relatedIdea")),
        _ => (SPARK, t("app.live.relatedIdea")),
    };
    let pct = (q.likely * 100.0).round() as u32;
    let likely = tf("app.live.likely", &[("pct", &pct.to_string())]);
    let mut cells = vec![
        threers::ui::view::icon(icon, 13.0, 2.0)
            .foreground(Token::SecondaryText)
            .css("flex-shrink: 0"),
        text(q.text.clone()).css("overflow: hidden; min-width: 0; flex: 1"),
    ];
    if q.times > 1 {
        cells.push(
            widgets::small_el(format!("×{}", q.times))
                .help(tp("app.live.asked", u64::from(q.times), &[]))
                .css("flex-shrink: 0"),
        );
    }
    if looks.tab {
        cells.push(widgets::small_el(t("app.chat.suggestTab")).css("flex-shrink: 0"));
    }
    if looks.likely {
        // How likely: a short bar and its percentage, at the end of the row.
        let bar = hstack(
            0.0,
            [text(String::new()).css(&format!(
                "width: {}px; height: 4px; border-radius: 2px; background: {}",
                (pct.min(100) as f32 * 0.36).max(2.0),
                widgets::css_rgba(widgets::color::ACCENT())
            ))],
        )
        .css("width: 36px; height: 4px; border-radius: 2px; background: rgba(127,127,127,0.18); flex-shrink: 0");
        cells.push(bar.help(likely.clone()));
        cells.push(
            widgets::small_el(format!("{pct}%"))
                .help(likely.clone())
                .css("width: 34px; text-align: right; flex-shrink: 0"),
        );
    }
    let label = if looks.likely {
        format!("{help}: {} ({likely})", q.text)
    } else {
        format!("{help}: {}", q.text)
    };
    let question = q.text.clone();
    let line = hstack(widgets::Space::XS, cells)
        .vertical_alignment(VerticalAlignment::Center)
        .fill_width()
        .css("padding: 6px 10px; border-radius: 8px; cursor: pointer; font-size: 13px")
        .hover("background: rgba(127,127,127,0.14)")
        .help(help)
        .semantics(Semantics::new(Role::Button).label(label))
        .on_click(move |s: &mut Shell, _| on_click(s, question.clone()));
    if looks.picked {
        line.css("background: rgba(127,127,127,0.20)")
    } else {
        line
    }
}

/// The rows, in the dropdown's frame.
pub fn list(rows: Vec<El>) -> El {
    vstack(0.0, rows)
        .alignment(threers::ui::view::HorizontalAlignment::Leading)
        .fill_width()
        .css("padding: 4px; border-radius: 10px; border: 1px solid; box-sizing: border-box")
        .fixed_color("border-color", &widgets::css_rgba(widgets::color::BORDER()))
        .semantics(Semantics::new(Role::List).label(t("app.live.related")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(kind: &str, draft: &str, list: &[(&str, f64)]) -> Value {
        serde_json::json!({
            "kind": kind, "draft": draft,
            "suggestions": list.iter().map(|(t, l)| serde_json::json!({ "text": t, "source": "idea", "likely": l })).collect::<Vec<_>>(),
        })
    }

    #[test]
    fn events_for_the_draft_are_taken_the_rest_kept() {
        let mut d = Dropdown::default();
        assert!(!d.take(&ev("quick", "old", &[("x", 1.0)]), "new"), "another draft's");
        assert!(d.take(&ev("quick", "new", &[("a", 1.0)]), "new"));
        assert!(!d.take(&ev("warming", "new", &[]), "new"));
        assert!(
            !d.take(&ev("meaning", "new", &[]), "new"),
            "nothing by meaning keeps the words'"
        );
        assert!(d.take(&ev("meaning", "new", &[("b", 0.6), ("a", 0.4)]), "new"));
        assert_eq!((d.list.len(), d.kind.as_str()), (2, "meaning"));
    }
}
