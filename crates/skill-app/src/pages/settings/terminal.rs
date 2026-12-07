// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Terminal: the shell hooks that report each terminal command
//! (install, repair, remove, per shell) and the last hour's commands. The
//! daemon edits the rc files; this only asks. A port of TerminalTab.svelte
//! (its wording is English there too).

use std::collections::HashMap;

use serde_json::{Value, json};
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{Edge, HorizontalAlignment, VerticalAlignment, button, hstack, inset_group, text, vstack};
use threers::ui::{Role, Semantics};

use super::Msg as SettingsMsg;
use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::{t, tf};
use crate::pages::Action;
use crate::widgets::{self, El, Tone, act, dot_el, muted_el};

/// `(shell, label, rc file)`, as the web tab's SHELLS.
pub const SHELLS: [(&str, &str, &str); 4] = [
    ("zsh", "Zsh", ".zshrc"),
    ("bash", "Bash", ".bashrc"),
    ("fish", "Fish", "config.fish"),
    ("powershell", "PowerShell", "$PROFILE"),
];
const STATUS_TAGS: [&str; 4] = [
    "settings.terminal.zsh",
    "settings.terminal.bash",
    "settings.terminal.fish",
    "settings.terminal.powershell",
];
const RECENT: &str = "settings.terminal.recent";
const INSTALLED: &str = "settings.terminal.installed";
const REMOVED: &str = "settings.terminal.removed";

#[derive(Debug, Default)]
pub struct State {
    /// Each shell's hook status as the daemon reported it.
    pub status: HashMap<&'static str, Value>,
    pub recent: Option<Vec<Value>>,
    /// The shell an install or removal is under way for.
    pub busy: Option<&'static str>,
    /// What the last one did: whether it worked, and what to say.
    pub message: Option<(bool, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Install(usize),
    Remove(usize),
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Every shell's status, and the last hour's commands.
fn reads() -> Vec<Fetch> {
    let mut out: Vec<Fetch> = SHELLS
        .iter()
        .zip(STATUS_TAGS)
        .map(|((shell, ..), tag)| Fetch::post("/v1/activity/shell-hook-status", json!({ "shell": shell }), tag))
        .collect();
    out.push(Fetch::post(
        "/v1/brain/terminal-commands",
        json!({ "since": now().saturating_sub(3600), "limit": 15 }),
        RECENT,
    ));
    out
}

pub fn on_enter() -> Vec<Request> {
    reads().into_iter().map(Request::Fetch).collect()
}

impl State {
    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        let (i, path, tag) = match msg {
            Msg::Install(i) => (i, "/v1/activity/install-shell-hook", INSTALLED),
            Msg::Remove(i) => (i, "/v1/activity/uninstall-shell-hook", REMOVED),
        };
        let Some((shell, ..)) = SHELLS.get(i) else {
            return vec![];
        };
        if self.busy.is_some() {
            return vec![];
        }
        self.busy = Some(shell);
        self.message = None;
        vec![Request::post(path, json!({ "shell": shell })).tagged(tag).then(reads())]
    }

    pub fn receive(&mut self, fetched: &[Fetched], error: Option<&str>) {
        for f in fetched {
            match f {
                Fetched::Json { tag: RECENT, value } => self.recent = value.as_array().cloned(),
                Fetched::Json { tag, value } => {
                    if let Some(i) = STATUS_TAGS.iter().position(|t| t == tag) {
                        self.status.insert(SHELLS[i].0, value.clone());
                    }
                }
                Fetched::Called { tag, response } if *tag == INSTALLED || *tag == REMOVED => {
                    let shell = self.busy.take().unwrap_or("shell");
                    self.message = Some(outcome(shell, *tag == INSTALLED, response));
                }
                _ => {}
            }
        }
        if let (Some(e), Some(shell)) = (error, self.busy.take()) {
            self.message = Some((false, format!("{shell}: {e}")));
        }
    }
}

/// What an install or removal did, in the web tab's words.
pub fn outcome(shell: &str, install: bool, r: &Value) -> (bool, String) {
    let s = |k: &str| r.get(k).and_then(Value::as_str).map(str::to_string);
    let b = |k: &str| r.get(k).and_then(Value::as_bool).unwrap_or(false);
    if !b("ok") {
        let fallback = if install {
            "app.terminal.installFailed"
        } else {
            "app.terminal.uninstallFailed"
        };
        return (false, s("error").unwrap_or_else(|| t(fallback)));
    }
    if !install {
        return (true, tf("app.terminal.hookRemoved", &[("shell", shell)]));
    }
    let rc = s("rc_file").or_else(|| s("hook_path")).unwrap_or_default();
    // PowerShell answers with steps to follow rather than touching $PROFILE.
    let text = if let Some(steps) = s("instructions") {
        steps
    } else if b("already_installed") && b("hook_refreshed") {
        tf("app.terminal.hookRefreshed", &[("shell", shell), ("rc", &rc)])
    } else if b("already_installed") {
        tf("app.terminal.hookAlready", &[("shell", shell), ("rc", &rc)])
    } else {
        tf("app.terminal.hookInstalled", &[("shell", shell), ("rc", &rc)])
    };
    (true, text)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub status: Vec<Option<Value>>,
    pub recent: Option<Vec<Value>>,
    pub busy: Option<&'static str>,
    pub message: Option<(bool, String)>,
}

pub fn model(s: &State) -> Model {
    Model {
        status: SHELLS.iter().map(|(sh, ..)| s.status.get(sh).cloned()).collect(),
        recent: s.recent.clone(),
        busy: s.busy,
        message: s.message.clone(),
    }
}

/// `key`'s word, or `…` while an install or removal runs.
fn busy_or(busy: bool, key: &str) -> String {
    if busy { "…".into() } else { t(key) }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Terminal(m))
}

pub fn view(m: &Model) -> Vec<El> {
    let mut els = vec![];
    if let Some((ok, said)) = &m.message {
        els.push(
            text(said.as_str())
                .css("font-size: 12px; font-family: monospace; white-space: pre-wrap")
                .foreground(if *ok { Token::Success } else { Token::Destructive }),
        );
    }

    let mut hooks = vec![muted_el(t("app.terminal.shellHooksDesc"))];
    for (i, ((shell, label, rc), status)) in SHELLS.iter().zip(&m.status).enumerate() {
        let b = |k: &str| status.as_ref().and_then(|v| v.get(k)).and_then(Value::as_bool);
        let installed = b("installed").unwrap_or(false);
        // A shell the daemon did not answer for is taken as not there.
        let available = status.is_some() && b("available").unwrap_or(true);
        let rc_file = status
            .as_ref()
            .and_then(|v| v.get("rc_file"))
            .and_then(Value::as_str)
            .unwrap_or(rc);
        let (tone, line) = if installed {
            // Both halves of the hook there, or which one is missing.
            match (b("hook_exists").unwrap_or(false), b("rc_has_line").unwrap_or(false)) {
                (true, true) => (Tone::Good, tf("app.terminal.installed", &[("rc", rc_file)])),
                (false, _) => (Tone::Bad, tf("app.terminal.hookMissing", &[("rc", rc_file)])),
                (true, false) => (Tone::Warn, tf("app.terminal.sourceMissing", &[("rc", rc_file)])),
            }
        } else if !available {
            (Tone::Idle, t("app.terminal.notAvailable"))
        } else {
            (Tone::Warn, t("app.terminal.notInstalled"))
        };
        let busy = m.busy == Some(*shell);
        let any_busy = m.busy.is_some();
        let mut row = vec![
            vstack(
                widgets::Space::XXS,
                [
                    text(*label).bold(),
                    hstack(widgets::Space::S, [dot_el(tone), muted_el(line)]),
                ],
            )
            .alignment(HorizontalAlignment::Leading)
            .fill_width(),
        ];
        if installed {
            row.push(button(busy_or(busy, "app.terminal.repair"), act(msg(Msg::Install(i)))).disabled(any_busy));
            row.push(
                button(busy_or(busy, "app.terminal.remove"), act(msg(Msg::Remove(i))))
                    .button_style(ButtonKind::Destructive)
                    .disabled(any_busy),
            );
        } else if available {
            row.push(
                button(busy_or(busy, "extensions.install"), act(msg(Msg::Install(i))))
                    .button_style(ButtonKind::Primary)
                    .disabled(any_busy),
            );
        }
        hooks.push(
            hstack(widgets::Space::M, row)
                .fill_width()
                .padding_edges(Edge::Vertical, widgets::Space::S)
                .padding_edges(Edge::Horizontal, widgets::Space::M)
                .corner_radius(8.0)
                .border(Token::Border, 1.0)
                .semantics(Semantics::new(Role::Group).label(*label)),
        );
    }
    els.push(inset_group(t("app.terminal.shellHooks"), hooks));

    let recent = match &m.recent {
        None => vec![widgets::loading_el()],
        Some(list) if list.is_empty() => vec![muted_el(t("app.terminal.noCommands"))],
        Some(list) => list
            .iter()
            .map(|cmd| {
                let s = |k: &str| cmd.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                let when = cmd
                    .get("started_at")
                    .and_then(Value::as_f64)
                    .and_then(|t| chrono::DateTime::from_timestamp(t as i64, 0))
                    .map(|d| d.with_timezone(&chrono::Local).format("%H:%M:%S").to_string())
                    .unwrap_or_default();
                let mut row = vec![
                    text(when)
                        .css("font-family: monospace; flex-shrink: 0")
                        .foreground(Token::SecondaryText),
                    text(s("category"))
                        .css("flex-shrink: 0; min-width: 56px")
                        .modify(widgets::accent_text),
                    text(s("command")).css("font-family: monospace").wraps().fill_width(),
                ];
                if let Some(code) = cmd.get("exit_code").and_then(Value::as_i64).filter(|c| *c != 0) {
                    row.push(
                        text(format!("exit {code}"))
                            .css("flex-shrink: 0")
                            .foreground(Token::Destructive),
                    );
                }
                hstack(widgets::Space::M, row)
                    .css("font-size: 12px")
                    .vertical_alignment(VerticalAlignment::Top)
                    .fill_width()
            })
            .collect(),
    };
    els.push(inset_group(t("app.terminal.recent"), recent));
    els
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_reads_everything_again_and_reports_in_the_web_tabs_words() {
        let mut s = State::default();
        let sent = s.update(Msg::Install(0));
        let [Request::Call { path, body, then, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(path, "/v1/activity/install-shell-hook");
        assert_eq!(*body, json!({ "shell": "zsh" }));
        assert_eq!(then.len(), 5, "four statuses and the recent commands");
        assert!(s.update(Msg::Remove(1)).is_empty(), "one at a time");

        s.receive(
            &[Fetched::Called {
                tag: INSTALLED,
                response: json!({ "ok": true, "rc_file": "/home/u/.zshrc" }),
            }],
            None,
        );
        assert_eq!(s.busy, None);
        assert_eq!(
            s.message,
            Some((
                true,
                "zsh hook installed in /home/u/.zshrc. Open a new terminal for it to take effect.".into()
            ))
        );
    }

    #[test]
    fn a_failed_call_frees_the_shell_and_says_why() {
        let mut s = State::default();
        s.update(Msg::Remove(2));
        s.receive(&[], Some("/v1/activity/uninstall-shell-hook: HTTP 500"));
        assert_eq!(s.busy, None);
        assert!(!s.message.unwrap().0);
        assert_eq!(
            outcome("fish", false, &json!({ "ok": false })),
            (false, "Uninstall failed".into())
        );
    }
}
