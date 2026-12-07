// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Shortcuts: the global keyboard shortcuts — each one's keys,
//! Change (the next key chord pressed becomes it, Esc cancels, Backspace
//! clears it), Clear. Kept in the daemon (`/v1/settings/shortcuts`); the app
//! registers them again once one changes. A port of ShortcutsTab.svelte; the
//! web app's in-window shortcuts (command palette, overlay) have no
//! counterpart here.

use serde_json::{Value, json};
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{button, hstack, inset_group, text};

use super::Msg as SettingsMsg;
use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::t;
use crate::pages::Action;
use crate::shell::AppRequest;
use crate::widgets::{self, El, act};

pub const PATH: &str = "/v1/settings/shortcuts";
const TAG: &str = "shortcuts";

/// Each shortcut: its name in the daemon, and its label's key.
pub const SHORTCUTS: [(&str, &str); 11] = [
    ("label", "settings.shortcutAddLabel"),
    ("search", "settings.shortcutSearch"),
    ("settings", "settings.shortcutSettings"),
    ("calibration", "settings.shortcutCalibration"),
    ("help", "settings.shortcutHelp"),
    ("history", "settings.shortcutHistory"),
    ("api", "settings.shortcutApi"),
    ("theme", "settings.shortcutTheme"),
    ("focus_timer", "settings.shortcutFocusTimer"),
    ("chat", "settings.shortcutChat"),
    ("compare", "settings.shortcutCompare"),
];

#[derive(Debug, Default)]
pub struct State {
    pub shortcuts: Option<Value>,
    /// The shortcut whose keys are being recorded.
    pub recording: Option<&'static str>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Record(&'static str),
    /// The chord pressed while recording (`""`: clear it).
    Pressed(String),
    Cancel,
    Clear(&'static str),
}

pub fn on_enter() -> Vec<Request> {
    vec![Request::get(PATH, TAG)]
}

/// A key chord as an accelerator (`CmdOrCtrl+Shift+L`), from the key's
/// DOM-style name and the modifiers held; `None` without a modifier or for
/// a key a shortcut cannot use.
pub fn accelerator(key: &str, shift: bool, control: bool, alt: bool, meta: bool) -> Option<String> {
    let key = match key {
        " " => "Space".to_string(),
        k if k.chars().count() == 1 => k.to_uppercase(),
        k if k.starts_with('F') && k[1..].parse::<u8>().is_ok() => k.to_string(),
        "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight" | "Home" | "End" | "PageUp" | "PageDown" => {
            key.to_string()
        }
        _ => return None,
    };
    // ⌘ on a Mac, Ctrl elsewhere, is the app's command key.
    let (command, ctrl) = if cfg!(target_os = "macos") {
        (meta, control)
    } else {
        (control, false)
    };
    if !(command || ctrl || alt) {
        return None;
    }
    let mut parts = vec![];
    if command {
        parts.push("CmdOrCtrl");
    }
    if ctrl {
        parts.push("Ctrl");
    }
    if alt {
        parts.push("Alt");
    }
    if shift {
        parts.push("Shift");
    }
    let chord = format!("{}+{key}", parts.join("+"));
    // Only what the shortcut registry takes.
    chord.parse::<global_hotkey::hotkey::HotKey>().ok().map(|_| chord)
}

fn save(name: &str, keys: &str) -> Request {
    Request::post(PATH, json!({ name: keys })).then([Fetch::get(PATH, TAG)])
}

impl State {
    pub fn update(&mut self, msg: Msg, app: &mut Vec<AppRequest>) -> Vec<Request> {
        match msg {
            Msg::Record(name) => {
                self.recording = Some(name);
                self.error = None;
                vec![]
            }
            Msg::Cancel => {
                self.recording = None;
                vec![]
            }
            Msg::Pressed(keys) => {
                let Some(name) = self.recording.take() else {
                    return vec![];
                };
                // The same keys on another shortcut would fight over them.
                let taken = SHORTCUTS.iter().find(|(other, _)| {
                    *other != name
                        && !keys.is_empty()
                        && self.shortcuts.as_ref().is_some_and(|s| s[*other] == keys.as_str())
                });
                if let Some((_, label)) = taken {
                    self.error = Some(format!("{keys}: {}", t(label)));
                    return vec![];
                }
                app.push(AppRequest::RefreshShortcuts);
                vec![save(name, &keys)]
            }
            Msg::Clear(name) => {
                app.push(AppRequest::RefreshShortcuts);
                vec![save(name, "")]
            }
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched]) {
        for f in fetched {
            if let Fetched::Json { tag: TAG, value } = f {
                self.shortcuts = Some(value.clone());
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub shortcuts: Option<Value>,
    pub recording: Option<&'static str>,
    pub error: Option<String>,
}

pub fn model(s: &State) -> Model {
    Model {
        shortcuts: s.shortcuts.clone(),
        recording: s.recording,
        error: s.error.clone(),
    }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Shortcuts(m))
}

/// `CmdOrCtrl+Shift+L` as it reads on this keyboard (`⌘⇧L` on a Mac).
pub fn shown(keys: &str) -> String {
    if !cfg!(target_os = "macos") {
        return keys.replace("CmdOrCtrl", "Ctrl");
    }
    keys.split('+')
        .map(|p| match p {
            "CmdOrCtrl" | "Cmd" | "Command" => "⌘".to_string(),
            "Ctrl" | "Control" => "⌃".to_string(),
            "Alt" | "Option" => "⌥".to_string(),
            "Shift" => "⇧".to_string(),
            k => k.to_string(),
        })
        .collect()
}

pub fn view(m: &Model) -> Vec<El> {
    let mut rows = vec![];
    match &m.shortcuts {
        None => rows.push(widgets::loading_el()),
        Some(s) => {
            if let Some(e) = &m.error {
                rows.push(widgets::error_el(e.as_str()));
            }
            for (name, label) in SHORTCUTS {
                let keys = s[name].as_str().unwrap_or("");
                let name_el = text(t(label)).css("flex: 1 1 130px; min-width: 0").wraps();
                let mut row = vec![];
                if m.recording == Some(name) {
                    row.push(
                        text(t("settings.pressKeysEsc"))
                            .css("font-size: 12px")
                            .modify(widgets::accent_text),
                    );
                    row.push(button(t("common.cancel"), act(msg(Msg::Cancel))).button_style(ButtonKind::Plain));
                } else {
                    row.push(if keys.is_empty() {
                        text(t("settings.notSet")).foreground(Token::SecondaryText)
                    } else {
                        threers::ui::view::key_caps(keys.split('+').map(shown))
                    });
                    row.push(button(t("common.change"), act(msg(Msg::Record(name)))));
                    if !keys.is_empty() {
                        row.push(button(t("common.clear"), act(msg(Msg::Clear(name)))).button_style(ButtonKind::Plain));
                    }
                }
                rows.push(
                    hstack(widgets::Space::S, [name_el, hstack(widgets::Space::S, row)])
                        .css("flex-wrap: wrap; justify-content: flex-end")
                        .fill_width(),
                );
            }
        }
    }
    vec![inset_group(t("settings.globalShortcuts"), rows)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_become_accelerators_the_registry_takes() {
        let cmd = |key: &str, shift: bool| {
            if cfg!(target_os = "macos") {
                accelerator(key, shift, false, false, true)
            } else {
                accelerator(key, shift, true, false, false)
            }
        };
        assert_eq!(cmd("l", true).as_deref(), Some("CmdOrCtrl+Shift+L"));
        assert_eq!(cmd(",", false).as_deref(), Some("CmdOrCtrl+,"));
        assert_eq!(
            accelerator("l", true, false, false, false),
            None,
            "a modifier is needed"
        );
        assert_eq!(cmd("Tab", false), None, "not a shortcut key");
    }

    #[test]
    fn recording_saves_the_chord_unless_another_has_it() {
        let mut s = State::default();
        s.receive(&[Fetched::Json {
            tag: TAG,
            value: json!({ "chat": "CmdOrCtrl+Shift+I", "help": "CmdOrCtrl+Shift+H" }),
        }]);
        let mut app = vec![];
        s.update(Msg::Record("help"), &mut app);
        assert!(
            s.update(Msg::Pressed("CmdOrCtrl+Shift+I".into()), &mut app).is_empty(),
            "chat has it"
        );
        assert!(s.error.is_some() && app.is_empty());
        s.update(Msg::Record("help"), &mut app);
        let sent = s.update(Msg::Pressed("CmdOrCtrl+Shift+K".into()), &mut app);
        assert!(matches!(&sent[..], [Request::Call { body, .. }] if *body == json!({ "help": "CmdOrCtrl+Shift+K" })));
        assert_eq!(app, [AppRequest::RefreshShortcuts]);
        assert!(s.recording.is_none());
    }
}
