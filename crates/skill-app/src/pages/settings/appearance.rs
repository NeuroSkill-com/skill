// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Appearance: the language and the text size, both kept in the
//! daemon (`/v1/ui/language`, `/v1/ui/scale`) and taken at once — the
//! language redraws the window in it, the size zooms it. A port of part of
//! AppearanceTab.svelte, with the colour theme (system, light, dark:
//! `/v1/ui/theme`); the accent colour, high contrast and chart colours are
//! not in the native app yet.

use serde_json::json;
use threers::ui::environment::Token;
use threers::ui::view::{hstack, inset_group, picker, segmented};
use threers::ui::{Role, Semantics};

use super::Msg as SettingsMsg;
use crate::daemon::Request;
use crate::i18n::t;
use crate::pages::Action;
use crate::shell::{AppRequest, Prefs, Shell};
use crate::widgets::{self, El, toggle_el};

/// The text sizes offered, as the web app's presets (percent).
pub const SIZES: [(&str, u64); 6] = [("XS", 75), ("S", 87), ("M", 100), ("L", 112), ("XL", 125), ("XXL", 150)];

/// The name a language is offered under: its own (`日本語`) where the
/// interface's fonts draw it, else its name in the current language
/// (`Японська`), as a script's font is only loaded once it is chosen.
fn offered_name(code: &str, font: &threers::CaptionFont) -> String {
    let own = native_name(code);
    if own.chars().all(|c| font.can_draw(c)) {
        own.to_string()
    } else {
        t(&format!("app.lang.{code}"))
    }
}

/// Each language in its own name.
fn native_name(code: &str) -> &str {
    match code {
        "de" => "Deutsch",
        "en" => "English",
        "es" => "Español",
        "fr" => "Français",
        "he" => "עברית",
        "ja" => "日本語",
        "ko" => "한국어",
        "uk" => "Українська",
        "zh" => "中文",
        other => other,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Language(String),
    Size(u64),
    /// `system`, `light` or `dark`.
    Theme(&'static str),
    /// An accent colour, by id.
    Accent(&'static str),
    HighContrast(bool),
    Glass(bool),
}

/// The themes offered: the daemon's value and its name's i18n key.
pub const THEMES: [(&str, &str); 3] = [
    ("system", "appearance.themeSystem"),
    ("light", "appearance.themeLight"),
    ("dark", "appearance.themeDark"),
];

/// Which of [`THEMES`] `theme` is (the system's until another is chosen).
pub fn mode(theme: &str) -> usize {
    THEMES.iter().position(|(v, _)| *v == theme).unwrap_or(0)
}

/// Saved in the daemon, and taken by the app at once.
pub fn update(msg: Msg, app: &mut Vec<AppRequest>) -> Vec<Request> {
    let (path, value, prefs) = match msg {
        Msg::Language(code) => (
            "/v1/ui/language",
            json!(code),
            Prefs {
                language: Some(code),
                ..Default::default()
            },
        ),
        Msg::Size(pct) => (
            "/v1/ui/scale",
            json!(pct),
            Prefs {
                scale: Some(pct),
                ..Default::default()
            },
        ),
        Msg::Theme(mode) => (
            "/v1/ui/theme",
            json!(mode),
            Prefs {
                theme: Some(mode.into()),
                ..Default::default()
            },
        ),
        Msg::Accent(id) => (
            "/v1/ui/accent-color",
            json!(id),
            Prefs {
                accent: Some(id.into()),
                ..Default::default()
            },
        ),
        Msg::HighContrast(on) => (
            "/v1/ui/high-contrast",
            json!(on),
            Prefs {
                high_contrast: Some(on),
                ..Default::default()
            },
        ),
        Msg::Glass(on) => (
            "/v1/ui/glass",
            json!(on),
            Prefs {
                glass: Some(on),
                ..Default::default()
            },
        ),
    };
    app.push(AppRequest::Prefs(prefs));
    vec![Request::post(path, json!({ "value": value }))]
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub language: String,
    pub scale: u64,
    pub theme: String,
    pub accent: String,
    pub high_contrast: bool,
    /// Glass chosen, and whether it can be here.
    pub glass: (bool, bool),
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Appearance(m))
}

pub fn view(m: &Model) -> Vec<El> {
    let langs = crate::i18n::languages();
    let font = threers::CaptionFont::ui();
    let names: Vec<String> = langs.iter().map(|l| offered_name(l, &font)).collect();
    let now = langs.iter().position(|l| *l == m.language);
    let language = picker(names, now, move |s: &mut Shell, i| {
        s.perform(msg(Msg::Language(langs[i].clone())));
    });

    let now = if m.theme.is_empty() { "system" } else { m.theme.as_str() };
    let theme = segmented(
        THEMES.iter().map(|(_, k)| t(k)),
        THEMES.iter().position(|(v, _)| *v == now),
        |s: &mut Shell, i| s.perform(msg(Msg::Theme(THEMES[i].0))),
    );

    // The accent: a swatch each, the one in use ringed; a radio group (one
    // stop for Tab, the arrows move the choice).
    let chosen = (widgets::color::ACCENTS.iter())
        .position(|&(id, _, _)| m.accent == id)
        .unwrap_or(0);
    let swatches = widgets::color::ACCENTS.iter().enumerate().map(|(i, &(id, colour, _))| {
        let on = i == chosen;
        let name = t(&format!("app.accent.{id}"));
        let sem = Semantics::new(Role::Radio)
            .label(name)
            .checked(on)
            .tab_index(if on { 0 } else { -1 });
        let swatch = El::div(&format!(
            "width: 26px; height: 26px; border-radius: 13px; cursor: pointer; border: 2px solid; \
             border-color: transparent; background: {}",
            widgets::css_rgba(colour)
        ))
        .semantics(sem)
        .on_click(move |s: &mut Shell, _| s.perform(msg(Msg::Accent(id))));
        // The one in use ringed in the text colour.
        if on {
            swatch.token("border-color", Token::Text)
        } else {
            swatch
        }
    });

    let now = if m.scale == 0 { 100 } else { m.scale };
    let size = picker(
        SIZES.iter().map(|(l, pct)| format!("{l} · {pct}%")),
        SIZES.iter().position(|(_, pct)| *pct == now),
        |s: &mut Shell, i| s.perform(msg(Msg::Size(SIZES[i].1))),
    );

    vec![
        inset_group(
            t("settings.language"),
            [widgets::setting_el(&t("settings.language"), None, "", language)],
        ),
        inset_group(
            t("appearance.theme"),
            [
                widgets::setting_el(&t("appearance.theme"), None, "", theme),
                widgets::setting_el(
                    &t("appearance.accentColor"),
                    None,
                    &t("appearance.accentColorDesc"),
                    hstack(widgets::Space::M, swatches)
                        .css("flex-wrap: wrap")
                        .semantics(Semantics::new(Role::RadioGroup).label(t("appearance.accentColor")))
                        // The arrows move the focus; Space or Enter chooses (a
                        // new accent redraws everything: not at every step).
                        .on_key(move |_: &mut Shell, ui, key, group, cx| {
                            let swatches = ui.children(group).to_vec();
                            let n = swatches.len();
                            let at = swatches.iter().position(|&c| c == cx.target).unwrap_or(chosen);
                            let to = match ui.reading_key(group, key) {
                                "ArrowDown" | "ArrowRight" if n > 0 => (at + 1) % n,
                                "ArrowUp" | "ArrowLeft" if n > 0 => (at + n - 1) % n,
                                _ => return false,
                            };
                            cx.focus(swatches[to]);
                            true
                        }),
                ),
                toggle_el(
                    &t("appearance.highContrast"),
                    &t("appearance.highContrastDesc"),
                    m.high_contrast,
                    msg(Msg::HighContrast(!m.high_contrast)),
                ),
                toggle_el(
                    &t("app.appearance.glass"),
                    &t(if m.glass.1 {
                        "app.appearance.glassDesc"
                    } else {
                        "app.appearance.glassNot"
                    }),
                    m.glass.0,
                    msg(Msg::Glass(!m.glass.0)),
                )
                .disabled(!m.glass.1),
                widgets::setting_el(&t("settings.fontSize"), None, &t("settings.fontSizeDesc"), size),
                // (a window of its own left somewhere hard to reach: back)
                widgets::setting_el(
                    &t("app.appearance.windows"),
                    None,
                    &t("app.appearance.windowsDesc"),
                    threers::ui::view::button(t("app.appearance.resetWindows"), |s: &mut Shell| {
                        s.ask_app(crate::shell::AppRequest::ResetWindows);
                    }),
                ),
            ],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_is_saved_and_taken_at_once() {
        let mut app = vec![];
        let sent = update(Msg::Size(125), &mut app);
        assert!(
            matches!(&sent[..], [Request::Call { path, body, .. }] if path == "/v1/ui/scale" && body["value"] == 125)
        );
        assert_eq!(
            app,
            [AppRequest::Prefs(Prefs {
                scale: Some(125),
                ..Default::default()
            })]
        );
        let sent = update(Msg::Theme("light"), &mut app);
        assert!(
            matches!(&sent[..], [Request::Call { path, body, .. }] if path == "/v1/ui/theme" && body["value"] == "light")
        );
        assert!(matches!(app.last(), Some(AppRequest::Prefs(Prefs { theme: Some(t), .. })) if t == "light"));
        let sent = update(Msg::Accent("teal"), &mut app);
        assert!(
            matches!(&sent[..], [Request::Call { path, body, .. }] if path == "/v1/ui/accent-color" && body["value"] == "teal")
        );
        assert!(matches!(app.last(), Some(AppRequest::Prefs(Prefs { accent: Some(a), .. })) if a == "teal"));
        let sent = update(Msg::HighContrast(true), &mut app);
        assert!(
            matches!(&sent[..], [Request::Call { path, body, .. }] if path == "/v1/ui/high-contrast" && body["value"] == true)
        );
        assert!(matches!(
            app.last(),
            Some(AppRequest::Prefs(Prefs {
                high_contrast: Some(true),
                ..
            }))
        ));
        let sent = update(Msg::Language("de".into()), &mut app);
        assert!(matches!(&sent[..], [Request::Call { body, .. }] if body["value"] == "de"));
        for l in crate::i18n::languages() {
            assert_ne!(native_name(&l), "", "{l}");
        }
    }
}
