// SPDX-License-Identifier: GPL-3.0-only
//! `/downloads`: model files downloading, paused, failed or on disk, with
//! pause / resume / cancel / delete. A port of src/routes/downloads.

use serde_json::json;
use skill_daemon_common::{LlmDownloadItem, LlmDownloadState};
use threers::ui::components::ButtonKind;
use threers::ui::view::{
    HorizontalAlignment, VerticalAlignment, button, hstack, inset_group, spacer, text, title_bar, vstack,
};
use threers::ui::{Role, Semantics};

use crate::daemon::{Request, Snapshot};
use crate::i18n::{t, tp};
use crate::pages::Action;
use crate::widgets::{self, El, act, muted_el, progress_el};

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    /// `None` until the first answer.
    pub items: Option<Vec<LlmDownloadItem>>,
    pub error: Option<String>,
}

pub fn model(snap: &Snapshot) -> Model {
    Model {
        items: snap.downloads.clone(),
        error: snap.action_error.as_deref().map(crate::daemon::said),
    }
}

pub fn status_label(s: LlmDownloadState) -> String {
    t(match s {
        LlmDownloadState::Downloading => "downloads.status.downloading",
        LlmDownloadState::Paused => "downloads.status.paused",
        LlmDownloadState::Downloaded => "downloads.status.downloaded",
        LlmDownloadState::Failed => "downloads.status.failed",
        LlmDownloadState::Cancelled => "downloads.status.cancelled",
        LlmDownloadState::NotDownloaded => "downloads.status.notDownloaded",
    })
}

/// The line under the description: quant, size, parts, state.
pub fn meta_line(item: &LlmDownloadItem) -> String {
    let mut s = format!("{} · {}", item.quant, crate::format::gb(item.size_gb));
    if item.shard_count > 1 {
        s += &format!(" ({} parts)", item.shard_count);
    }
    s += &format!(" · {}", status_label(item.state));
    if item.shard_count > 1 && item.current_shard > 0 {
        s += &format!(" — part {}/{}", item.current_shard, item.shard_count);
    }
    s
}

fn post(path: &str, filename: &str) -> Action {
    Action::Daemon(Request::post(path, json!({ "filename": filename })))
}

pub fn view(m: &Model) -> Vec<El> {
    let total: f32 = m
        .items
        .iter()
        .flatten()
        .map(|i| i.size_gb)
        .filter(|g| g.is_finite())
        .sum();
    let n = m.items.as_ref().map_or(0, Vec::len);
    let mut els = vec![
        title_bar(t("downloads.windowTitle"), t("downloads.subtitle"), []),
        inset_group(
            "",
            [hstack(
                widgets::Space::S,
                [
                    text(tp("app.downloads.total", n as u64, &[])).bold(),
                    spacer(),
                    text(if m.items.is_none() {
                        t("downloads.loading")
                    } else {
                        crate::format::gb(total)
                    })
                    .bold(),
                ],
            )
            .fill_width()],
        ),
    ];
    if let Some(e) = &m.error {
        els.push(widgets::error_el(e.as_str()));
    }
    let Some(items) = &m.items else {
        els.push(widgets::loading_el());
        return els;
    };
    if items.is_empty() {
        els.push(widgets::empty_el(
            r#"<path d="M12 3v12M7 10l5 5 5-5M5 21h14"/>"#,
            t("downloads.empty"),
            "",
        ));
        return els;
    }
    let rows = items.iter().map(|item| {
        let f = &item.filename;
        let mut info = vec![
            text(f.as_str()).bold(),
            muted_el(item.description.as_str()),
            muted_el(meta_line(item)),
        ];
        // What it is for: which one is the chat's, and why the others are here.
        let uses: Vec<String> = item
            .used_for
            .iter()
            .filter_map(|u| match u.as_str() {
                "chat" => Some(t("downloads.usedFor.chat")),
                "suggest" => Some(t("downloads.usedFor.suggest")),
                "code" => Some(t("downloads.usedFor.code")),
                _ => None,
            })
            .collect();
        if !uses.is_empty() {
            info.push(
                text(crate::i18n::tf("downloads.usedFor", &[("what", &uses.join(", "))]))
                    .css("font-size: 12px")
                    .foreground(threers::ui::environment::Token::AccentText),
            );
        }
        if let Some(at) = item.initiated_at_unix.and_then(|u| crate::format::datetime(u as f64)) {
            info.push(muted_el(format!("{}: {at}", t("downloads.initiatedAt"))));
        }
        // Not its state again: the line above says it.
        let state = status_label(item.state);
        if let Some(said) = item.status_msg.as_ref().filter(|s| {
            // (nor its state in the engine's own words)
            !s.is_empty() && **s != state && !format!("{:?}", item.state).eq_ignore_ascii_case(s)
        }) {
            info.push(muted_el(said.as_str()));
        }
        let cancel = || {
            button(t("downloads.cancel"), act(post("/v1/llm/download/cancel", f))).button_style(ButtonKind::Destructive)
        };
        let buttons = match item.state {
            LlmDownloadState::Downloading => vec![
                button(t("downloads.pause"), act(post("/v1/llm/download/pause", f))),
                cancel(),
            ],
            LlmDownloadState::Paused => vec![
                button(t("downloads.resume"), act(post("/v1/llm/download/resume", f)))
                    .button_style(ButtonKind::Primary),
                cancel(),
            ],
            _ => vec![
                button(t("downloads.delete"), act(post("/v1/llm/download/delete", f)))
                    .button_style(ButtonKind::DestructivePlain),
            ],
        };
        let mut card = vec![
            hstack(
                widgets::Space::S,
                [
                    vstack(widgets::Space::XXS, info)
                        .alignment(HorizontalAlignment::Leading)
                        .fill_width(),
                    hstack(widgets::Space::XS, buttons),
                ],
            )
            .vertical_alignment(VerticalAlignment::Top)
            .fill_width(),
        ];
        if matches!(item.state, LlmDownloadState::Downloading | LlmDownloadState::Paused) {
            card.push(progress_el(item.progress));
        }
        inset_group("", card).semantics(Semantics::new(Role::ListItem).label(f.as_str()))
    });
    els.push(
        vstack(widgets::Space::S, rows)
            .fill_width()
            .semantics(Semantics::new(Role::List)),
    );
    els
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view_of(m: &Model) -> Vec<El> {
        view(m)
    }

    pub fn item(filename: &str, state: LlmDownloadState) -> LlmDownloadItem {
        LlmDownloadItem {
            repo: "Qwen/Qwen3.5-0.8B-GGUF".into(),
            filename: filename.into(),
            quant: "Q4_K_M".into(),
            size_gb: 0.53,
            description: "Small and fast".into(),
            state,
            progress: 0.4,
            shard_count: 1,
            ..LlmDownloadItem::default()
        }
    }

    #[test]
    fn sizes_and_meta_match_the_web_page() {
        crate::i18n::set_language("en");
        assert_eq!(crate::format::gb(0.53), "543 MB");
        assert_eq!(crate::format::gb(4.37), "4.4 GB");
        let mut i = item("a.gguf", LlmDownloadState::Downloading);
        assert_eq!(meta_line(&i), "Q4_K_M · 543 MB · Downloading…");
        i.shard_count = 3;
        i.current_shard = 2;
        assert_eq!(meta_line(&i), "Q4_K_M · 543 MB (3 parts) · Downloading… — part 2/3");
    }

    #[test]
    fn buttons_follow_the_state() {
        crate::i18n::set_language("en");
        let m = Model {
            items: Some(vec![
                item("a.gguf", LlmDownloadState::Downloading),
                item("b.gguf", LlmDownloadState::Paused),
                item("c.gguf", LlmDownloadState::Downloaded),
            ]),
            error: None,
        };
        let (mut ui, mut input) = (threers::ui::Ui::new(), threers::ui::input::Input::new());
        let shell = crate::shell::Shell::build(&mut ui, &mut input, crate::pages::Route::Downloads, None);
        let root = ui.root();
        let mut view = threers::ui::view::View::new(&mut ui, root, "");
        view.update_with(&mut ui, &mut input, &shell, view_of(&m));
        let buttons: Vec<String> = ui
            .accessibility_tree()
            .into_iter()
            .filter(|a| a.role == threers::ui::Role::Button && ui.ancestors(a.id).any(|n| n == view.root()))
            .map(|a| a.name)
            .collect();
        let (pause, resume, cancel, delete) = (
            t("downloads.pause"),
            t("downloads.resume"),
            t("downloads.cancel"),
            t("downloads.delete"),
        );
        assert_eq!(buttons, [pause, cancel.clone(), resume, cancel, delete]);
    }
}
