// SPDX-License-Identifier: GPL-3.0-only
//! Markdown as threers-ui boxes: headings, paragraphs, nested lists, block
//! quotes, code blocks, rules, and inline bold / italic / strikethrough /
//! code / links as text runs (each paragraph one text node that wraps as
//! one). What the web app's MarkdownRenderer shows for changelogs, help and
//! chat replies; raw HTML is shown as text, never interpreted.

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use threers::style;
use threers::ui::rich_text::TextRun;
use threers::ui::{FontWeight, NodeId, Role, Semantics, Style, Ui};

use crate::widgets::color;

/// Code on a little of the text's colour, in either theme.
fn code_bg() -> [f32; 4] {
    let [r, g, b, _] = color::FOREGROUND();
    [r, g, b, 0.07]
}

/// One paragraph's text being gathered, with its runs.
#[derive(Default)]
struct Inline {
    text: String,
    runs: Vec<TextRun>,
    bold: u32,
    italic: u32,
    strike: u32,
    link: Option<String>,
}

impl Inline {
    fn push(&mut self, s: &str, code: bool) {
        if s.is_empty() {
            return;
        }
        let mut run = TextRun::new(s.len());
        if self.bold > 0 {
            run = run.weight(FontWeight::Bold);
        }
        if self.italic > 0 {
            run = run.italic(true);
        }
        if self.strike > 0 {
            run = run.line_through(true);
        }
        if code {
            run = run.color(color::ACCENT_TEXT()).background(code_bg());
        }
        if let Some(url) = &self.link {
            run = run.color(color::BLUE()).underline(false).link(url.clone());
        }
        self.text.push_str(s);
        self.runs.push(run);
    }

    /// The gathered text as a box under `parent`, if there is any.
    fn flush(&mut self, ui: &mut Ui, parent: NodeId, style: Style) -> Option<NodeId> {
        let text = std::mem::take(&mut self.text);
        let runs = std::mem::take(&mut self.runs);
        if text.trim().is_empty() {
            return None;
        }
        let b = ui.add_box(parent, style);
        let t = ui.add_text(b, text);
        ui.set_text_runs(t, runs);
        Some(b)
    }
}

fn paragraph() -> Style {
    style! { white-space: normal; line-height: 21px; font-size: 14px; }
}

fn heading(level: HeadingLevel) -> Style {
    let (size, top) = match level {
        HeadingLevel::H1 => (20.0, 10.0),
        HeadingLevel::H2 => (17.0, 10.0),
        HeadingLevel::H3 => (15.0, 6.0),
        _ => (14.0, 4.0),
    };
    let mut s = style! { white-space: normal; font-weight: bold; };
    s.font_size = size;
    s.margin.top = top;
    s
}

/// Draws `markdown` into `parent` (a flex column); returns the box holding it.
pub fn render(ui: &mut Ui, parent: NodeId, markdown: &str) -> NodeId {
    let root = ui.add_box(
        parent,
        style! { display: flex; flex-direction: column; gap: 8px; min-width: 0; },
    );
    let mut stack = vec![root];
    // Ordered lists' next number; `None` for bullets.
    let mut lists: Vec<Option<u64>> = vec![];
    let mut inline = Inline::default();
    let mut code: Option<String> = None;
    let mut head: Option<HeadingLevel> = None;

    let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext(markdown, options) {
        let top = *stack.last().expect("the root stays");
        match event {
            Event::Start(Tag::Paragraph) => {}
            Event::End(TagEnd::Paragraph) => {
                inline.flush(ui, top, paragraph());
            }
            Event::Start(Tag::Heading { level, .. }) => {
                inline.flush(ui, top, paragraph());
                head = Some(level);
            }
            Event::End(TagEnd::Heading(_)) => {
                let level = head.take().unwrap_or(HeadingLevel::H3);
                if let Some(h) = inline.flush(ui, top, heading(level)) {
                    let n = level as u8;
                    ui.set_semantics(h, Semantics::new(Role::Heading(n)));
                }
            }
            Event::Start(Tag::List(start)) => {
                inline.flush(ui, top, paragraph());
                let list = ui.add_box(top, style! { display: flex; flex-direction: column; gap: 4px; });
                ui.set_semantics(list, Semantics::new(Role::List));
                stack.push(list);
                lists.push(start);
            }
            Event::End(TagEnd::List(_)) => {
                inline.flush(ui, top, paragraph());
                stack.pop();
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                let item = ui.add_box(
                    top,
                    style! { display: flex; flex-direction: row; gap: 8px; align-items: flex-start; },
                );
                ui.set_semantics(item, Semantics::new(Role::ListItem));
                let marker = match lists.last_mut() {
                    Some(Some(n)) => {
                        let m = format!("{n}.");
                        *n += 1;
                        m
                    }
                    _ => "•".to_string(),
                };
                let mk = ui.add_box(item, style! { flex-shrink: 0; line-height: 21px; min-width: 14px; });
                ui.update_style(mk, |s| s.color = color::MUTED());
                ui.add_text(mk, marker);
                let body = ui.add_box(
                    item,
                    style! { display: flex; flex-direction: column; gap: 4px; flex: 1; min-width: 0; },
                );
                stack.push(body);
            }
            Event::End(TagEnd::Item) => {
                // A tight list's text comes without a paragraph around it.
                inline.flush(ui, top, paragraph());
                stack.pop();
            }
            Event::TaskListMarker(done) => inline.push(if done { "☑ " } else { "☐ " }, false),
            Event::Start(Tag::BlockQuote(_)) => {
                inline.flush(ui, top, paragraph());
                let q = ui.add_box(
                    top,
                    style! { display: flex; flex-direction: column; gap: 6px; padding: 2px 0 2px 12px; border: 0 0 0 3px; },
                );
                ui.update_style(q, |s| {
                    s.border_color = color::BORDER();
                    s.color = color::MUTED();
                });
                stack.push(q);
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                inline.flush(ui, top, paragraph());
                stack.pop();
            }
            Event::Start(Tag::CodeBlock(_)) => {
                inline.flush(ui, top, paragraph());
                code = Some(String::new());
            }
            Event::End(TagEnd::CodeBlock) => {
                let text = code.take().unwrap_or_default();
                let b = ui.add_box(
                    top,
                    style! { font-family: monospace; font-size: 12px; line-height: 18px; white-space: pre; padding: 10px 12px; border-radius: 8px; overflow-x: auto; },
                );
                ui.update_style(b, |s| s.background = Some(code_bg()));
                ui.add_text(b, text.trim_end_matches('\n'));
            }
            Event::Start(Tag::Strong) => inline.bold += 1,
            Event::End(TagEnd::Strong) => inline.bold = inline.bold.saturating_sub(1),
            Event::Start(Tag::Emphasis) => inline.italic += 1,
            Event::End(TagEnd::Emphasis) => inline.italic = inline.italic.saturating_sub(1),
            Event::Start(Tag::Strikethrough) => inline.strike += 1,
            Event::End(TagEnd::Strikethrough) => inline.strike = inline.strike.saturating_sub(1),
            Event::Start(Tag::Link { dest_url, .. }) => inline.link = Some(dest_url.to_string()),
            Event::End(TagEnd::Link) => inline.link = None,
            // Tables, plainly: a row per line, cells apart.
            Event::Start(Tag::TableRow | Tag::TableHead) => {
                inline.flush(ui, top, paragraph());
            }
            Event::End(TagEnd::TableRow | TagEnd::TableHead) => {
                inline.flush(ui, top, paragraph());
            }
            Event::End(TagEnd::TableCell) => inline.push("   ", false),
            Event::Text(t) => match &mut code {
                Some(c) => c.push_str(&t),
                None => inline.push(&t, false),
            },
            Event::Code(t) => inline.push(&t, true),
            Event::SoftBreak | Event::HardBreak => inline.push(" ", false),
            Event::Rule => {
                inline.flush(ui, top, paragraph());
                let r = ui.add_box(top, style! { height: 1px; margin: 6px 0; });
                ui.update_style(r, |s| s.background = Some(color::BORDER()));
            }
            // Never interpreted: shown as the text it is.
            Event::Html(t) | Event::InlineHtml(t) => inline.push(&t, false),
            _ => {}
        }
    }
    inline.flush(ui, root, paragraph());
    root
}

#[cfg(test)]
mod tests {
    use super::*;
    use threers::ui::FixedWidthText;

    fn texts(ui: &Ui, id: NodeId, out: &mut Vec<String>) {
        out.extend(ui.text_lines_of(id));
        for &c in ui.children(id) {
            texts(ui, c, out);
        }
    }

    fn draw(md: &str) -> (Ui, NodeId) {
        let mut ui = Ui::new();
        let root = ui.root();
        let b = render(&mut ui, root, md);
        ui.layout(600.0, 800.0, &mut FixedWidthText(7.0));
        (ui, b)
    }

    #[test]
    fn blocks_and_inline_styles() {
        let md = "### Features\n\n- **Bold title**: then `code` and *more*.\n  - nested\n1. one\n2. two\n\n> quoted\n\n```\nlet x = 1;\n```\n";
        let (ui, b) = draw(md);
        let mut all = vec![];
        texts(&ui, b, &mut all);
        for want in [
            "Features",
            "Bold title: then code and more.",
            "nested",
            "1.",
            "2.",
            "quoted",
            "let x = 1;",
        ] {
            assert!(all.iter().any(|t| t == want), "{want:?} in {all:?}");
        }
        // The bold run is bold, the code run coloured.
        let node = find_text(&ui, b, "Bold title: then code and more.").unwrap();
        let runs = ui.text_runs(node).unwrap();
        assert_eq!(runs[0].weight, Some(FontWeight::Bold));
        assert!(runs.iter().any(|r| r.color == Some(color::ACCENT_TEXT())));
    }

    #[test]
    fn html_is_text_not_markup() {
        let (ui, b) = draw("a <script>alert(1)</script> b");
        let mut all = vec![];
        texts(&ui, b, &mut all);
        assert!(all.concat().contains("<script>"), "{all:?}");
    }

    #[test]
    fn the_real_changelog_renders() {
        let md = include_str!("../../../CHANGELOG.md");
        let (ui, b) = draw(md);
        let mut all = vec![];
        texts(&ui, b, &mut all);
        assert!(all.len() > 100);
    }

    fn find_text(ui: &Ui, id: NodeId, want: &str) -> Option<NodeId> {
        if ui.text_lines_of(id).concat() == want {
            return Some(id);
        }
        ui.children(id).iter().find_map(|&c| find_text(ui, c, want))
    }
}
