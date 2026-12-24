// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Extensions: the NeuroSkill extension for each VS Code-family
//! editor found and for each browser — installed or not, Install /
//! Reinstall / Update (an editor's from the latest GitHub release, no
//! store; a browser's built from the source checkout), Safari's "Allow
//! Unsigned" —
//! and pairing a browser extension with the daemon. A port of
//! ExtensionsTab.svelte, over the daemon's `/v1/extensions` routes.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{Edge, HorizontalAlignment, Tint, button, hstack, inset_group, pill, text, vstack};

use super::Msg as SettingsMsg;
use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::{t, tf};
use crate::pages::Action;
use crate::shell::AppRequest;
use crate::widgets::{self, El, act, end_row_el, muted_el, note_el};

const PATH: &str = "/v1/extensions";
const TAG: &str = "extensions";
const INSTALLED_TAG: &str = "extensions.installed";
const SAFARI_TAG: &str = "extensions.safari";
const PAIR_TAG: &str = "extensions.pair";
const PAIR_PAGE_TAG: &str = "extensions.pair-page";
const APPROVE_TAG: &str = "extensions.approve";
const GITHUB_PATH: &str = "/v1/extensions/github";
const GITHUB_TAG: &str = "extensions.github";

/// Each browser: its id, and its name's and description's keys.
const BROWSERS: [(&str, &str, &str); 4] = [
    ("chrome", "extensions.chrome", "extensions.chromeDesc"),
    ("firefox", "extensions.firefox", "extensions.firefoxDesc"),
    ("edge", "extensions.edge", "extensions.edgeDesc"),
    ("safari", "extensions.safari", "extensions.safariDesc"),
];

#[derive(Debug, Default)]
pub struct State {
    pub status: Option<Value>,
    /// The editor extension's latest release on GitHub (`/extensions/github`).
    pub github: Option<Value>,
    /// The extension being installed (one at a time: each is a build).
    pub installing: Option<String>,
    /// What the last install said, by extension: (message, worked).
    pub messages: BTreeMap<String, (String, bool)>,
    /// What pairing or copying said: (message, worked).
    pub note: Option<(String, bool)>,
    /// A browser extension asking to pair (a `neuroskill://pair-browser`
    /// link): its session id and name, until approved or denied.
    pub pair: Option<(String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Install(String),
    AllowUnsigned,
    CopyPairingToken,
    PairInBrowser,
    CopyToken,
    ApprovePair,
    DenyPair,
}

pub fn on_enter() -> Vec<Request> {
    vec![Request::get(PATH, TAG), Request::get(GITHUB_PATH, GITHUB_TAG)]
}

impl State {
    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        self.note = None;
        match msg {
            Msg::Install(id) => {
                if self.installing.is_some() {
                    return vec![];
                }
                self.messages.insert(id.clone(), (t("extensions.installing"), true));
                self.installing = Some(id.clone());
                vec![
                    Request::post("/v1/extensions/install", json!({ "id": id }))
                        .tagged(INSTALLED_TAG)
                        .then([Fetch::get(PATH, TAG)]),
                ]
            }
            Msg::AllowUnsigned => {
                self.messages.insert("safari".into(), ("…".into(), true));
                vec![Request::post("/v1/extensions/safari-unsigned", json!({})).tagged(SAFARI_TAG)]
            }
            Msg::CopyPairingToken => vec![Request::post("/v1/pair/start", json!({})).tagged(PAIR_TAG)],
            Msg::PairInBrowser => vec![Request::post("/v1/pair/generate-code", json!({})).tagged(PAIR_PAGE_TAG)],
            Msg::ApprovePair => {
                let Some((sid, name)) = &self.pair else {
                    return vec![];
                };
                let body = json!({ "session_id": sid, "name": name });
                vec![Request::post("/v1/pair/approve", body).tagged(APPROVE_TAG)]
            }
            Msg::DenyPair => {
                self.pair = None;
                vec![]
            }
            Msg::CopyToken => {
                let copied = crate::daemon::load_token().is_ok_and(|tok| crate::desktop::copy(&tok));
                self.note = Some(if copied {
                    (t("extensions.tokenCopied"), true)
                } else {
                    (t("extensions.tokenFailed"), false)
                });
                vec![]
            }
        }
    }

    /// Takes what the daemon sent; a pairing page to open goes to `app`.
    pub fn receive(&mut self, fetched: &[Fetched], app: &mut Vec<AppRequest>) {
        for f in fetched {
            match f {
                Fetched::Json { tag: TAG, value } => self.status = Some(value.clone()),
                Fetched::Json { tag: GITHUB_TAG, value } => self.github = Some(value.clone()),
                Fetched::Called { tag, response } => {
                    let said = || {
                        (
                            response["message"].as_str().unwrap_or("").to_string(),
                            response["ok"] == true,
                        )
                    };
                    match *tag {
                        INSTALLED_TAG => {
                            if let Some(id) = self.installing.take() {
                                self.messages.insert(id, said());
                            }
                        }
                        SAFARI_TAG => {
                            self.messages.insert("safari".into(), said());
                        }
                        PAIR_TAG => {
                            // The extension's popup knows this prefix and pairs from the clipboard.
                            let copied = response["token"]
                                .as_str()
                                .is_some_and(|tok| crate::desktop::copy(&format!("neuroskill-pair:{tok}")));
                            self.note = Some(if copied {
                                (t("extensions.clipboardPairCopied"), true)
                            } else {
                                (t("extensions.tokenFailed"), false)
                            });
                        }
                        APPROVE_TAG => {
                            let name = self.pair.take().map(|p| p.1).unwrap_or_default();
                            self.note = Some(if response.get("error").is_none() {
                                (tf("app.ext.paired", &[("name", &name)]), true)
                            } else {
                                (
                                    tf(
                                        "app.ext.pairingFailed",
                                        &[("e", response["error"].as_str().unwrap_or(""))],
                                    ),
                                    false,
                                )
                            });
                        }
                        PAIR_PAGE_TAG => {
                            self.note = Some(match response["url"].as_str() {
                                Some(url) => {
                                    app.push(AppRequest::Open(url.to_string()));
                                    (t("extensions.pairingOpened"), true)
                                }
                                None => (t("extensions.pairingFailed"), false),
                            });
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub pair: Option<(String, String)>,
    pub status: Option<Value>,
    pub github: Option<Value>,
    pub installing: Option<String>,
    pub messages: BTreeMap<String, (String, bool)>,
    pub note: Option<(String, bool)>,
}

pub fn model(s: &State) -> Model {
    Model {
        pair: s.pair.clone(),
        status: s.status.clone(),
        github: s.github.clone(),
        installing: s.installing.clone(),
        messages: s.messages.clone(),
        note: s.note.clone(),
    }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Extensions(m))
}

/// What an install or a pairing said: muted when it worked, red when not.
fn said((said, worked): &(String, bool)) -> El {
    note_el(
        said.as_str(),
        if *worked {
            Token::SecondaryText
        } else {
            Token::Destructive
        },
    )
}

/// Which version is installed (`version`), and the newest there is
/// (`latest`), when known.
#[derive(Default)]
struct Versions<'a> {
    version: Option<&'a str>,
    latest: Option<&'a str>,
}

impl Versions<'_> {
    /// A newer one than what is installed.
    fn update(&self) -> Option<&str> {
        let (have, latest) = (self.version?, self.latest?);
        (version_key(latest) > version_key(have)).then_some(latest)
    }
}

/// `1.2.3` as numbers (as the daemon compares them).
fn version_key(v: &str) -> Vec<u64> {
    v.trim_start_matches('v')
        .split('.')
        .map(|p| {
            p.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse()
                .unwrap_or(0)
        })
        .collect()
}

/// One extension's row: its name (and "Installed", with its version), what
/// it does, what the last install said, and Install / Reinstall / Update
/// (and `extra`, after it).
fn extension(m: &Model, id: &str, name: &str, desc: &str, installed: bool, v: Versions, extra: Option<El>) -> El {
    let mut head = vec![text(name).bold()];
    if installed {
        let label = match v.version {
            Some(version) => tf("app.ext.installedVersion", &[("version", version)]),
            None => t("extensions.installed"),
        };
        head.push(pill(label, Tint::Success));
    }
    let mut info = vec![hstack(widgets::Space::S, head)];
    if !desc.is_empty() {
        info.push(muted_el(desc));
    }
    if let Some(m) = m.messages.get(id) {
        info.push(said(m));
    }
    let update = v.update();
    let label = match () {
        _ if m.installing.as_deref() == Some(id) => t("extensions.installing"),
        _ if installed && update.is_some() => tf("app.ext.updateTo", &[("version", update.unwrap_or(""))]),
        _ if installed => t("extensions.reinstall"),
        _ => t("extensions.install"),
    };
    let install = button(label, act(msg(Msg::Install(id.to_string()))))
        .button_style(if installed && update.is_none() {
            ButtonKind::Secondary
        } else {
            ButtonKind::Primary
        })
        .disabled(m.installing.is_some());
    let mut row = vec![
        vstack(widgets::Space::XXS, info)
            .alignment(HorizontalAlignment::Leading)
            .fill_width()
            // In a narrow window the buttons go under it.
            .css("flex-basis: 200px"),
        install,
    ];
    row.extend(extra);
    hstack(widgets::Space::M, row)
        .css("flex-wrap: wrap")
        .fill_width()
        .padding_edges(Edge::Vertical, widgets::Space::XXS)
        .as_row()
}

/// No VS Code-family editor on this computer.
fn forks_empty(status: &Value) -> bool {
    !status["vscode_forks"]
        .as_array()
        .is_some_and(|f| f.iter().any(|f| f["available"] == true))
}

pub fn view(m: &Model) -> Vec<El> {
    let mut els = vec![];
    // A browser extension asking to pair, first.
    if let Some((_, name)) = &m.pair {
        let mut c = vec![text(tf("app.ext.wantsToConnect", &[("name", name)])).wraps()];
        c.extend(["app.ext.tracks", "app.ext.correlates", "app.ext.revocable"].map(|l| muted_el(t(l))));
        c.push(end_row_el([
            button(t("app.ext.deny"), act(msg(Msg::DenyPair))),
            button(t("app.ext.approve"), act(msg(Msg::ApprovePair))).button_style(ButtonKind::Primary),
        ]));
        els.push(inset_group(t("app.ext.connect"), c));
    }
    let Some(status) = &m.status else {
        els.push(widgets::loading_el());
        return els;
    };

    // ── Editors: only the ones on this computer ──
    let forks: Vec<&Value> = status["vscode_forks"]
        .as_array()
        .map(|f| f.iter().filter(|f| f["available"] == true).collect())
        .unwrap_or_default();
    let mut c = vec![];
    if forks.is_empty() {
        c.push(muted_el(t("extensions.noIdeDetected")));
    }
    // Where an install comes from: GitHub's latest release, no store.
    let latest = m
        .github
        .as_ref()
        .filter(|g| g["ok"] == true)
        .and_then(|g| g["version"].as_str());
    let from = match (&m.github, latest) {
        (_, Some(version)) => tf(
            "app.ext.fromGithub",
            &[
                ("version", version),
                ("repo", m.github.as_ref().and_then(|g| g["repo"].as_str()).unwrap_or("")),
            ],
        ),
        (Some(_), None) if status["source_checkout"] == true => t("app.ext.githubNoneSource"),
        (Some(g), None) => tf("app.ext.githubNone", &[("why", g["message"].as_str().unwrap_or(""))]),
        (None, _) => t("app.ext.githubChecking"),
    };
    if !forks_empty(status) {
        c.push(muted_el(from));
    }
    for f in forks {
        let id = f["id"].as_str().unwrap_or("");
        let name = f["name"].as_str().unwrap_or(id);
        c.push(extension(
            m,
            id,
            name,
            &t("extensions.vscodeDesc"),
            f["installed"] == true,
            Versions {
                version: f["version"].as_str(),
                latest,
            },
            None,
        ));
    }
    els.push(inset_group(t("extensions.ideTitle"), c));

    // ── Browsers ──
    let mut c = vec![muted_el(t("extensions.browserDesc"))];
    for (id, name, desc) in BROWSERS {
        let installed = status[id] == true;
        let extra =
            (id == "safari" && installed).then(|| button(t("extensions.allowUnsigned"), act(msg(Msg::AllowUnsigned))));
        c.push(extension(
            m,
            id,
            &t(name),
            &t(desc),
            installed,
            Versions::default(),
            extra,
        ));
    }
    els.push(inset_group(t("extensions.browserTitle"), c));

    // ── Pairing ──
    let mut c = vec![muted_el(t("extensions.pairingDesc"))];
    for (label, hint, m_, kind) in [
        (
            "extensions.copyPairingToken",
            "extensions.copyPairingTokenHint",
            Msg::CopyPairingToken,
            ButtonKind::Primary,
        ),
        (
            "extensions.pairViaBrowser",
            "extensions.pairViaBrowserHint",
            Msg::PairInBrowser,
            ButtonKind::Secondary,
        ),
        (
            "extensions.copyToken",
            "extensions.copyTokenHint",
            Msg::CopyToken,
            ButtonKind::Secondary,
        ),
    ] {
        c.push(
            hstack(
                widgets::Space::M,
                [button(t(label), act(msg(m_))).button_style(kind), muted_el(t(hint))],
            )
            .fill_width(),
        );
    }
    if let Some(n) = &m.note {
        c.push(said(n));
    }
    els.push(inset_group(t("extensions.pairingTitle"), c));
    els
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_install_at_a_time_and_its_answer_lands_on_its_row() {
        let mut s = State::default();
        let mut app = vec![];
        let sent = s.update(Msg::Install("cursor".into()));
        assert!(
            matches!(&sent[..], [Request::Call { path, body, tag: Some(INSTALLED_TAG), .. }] if path == "/v1/extensions/install" && body["id"] == "cursor")
        );
        assert!(s.update(Msg::Install("chrome".into())).is_empty(), "a build is running");
        s.receive(
            &[Fetched::Called {
                tag: INSTALLED_TAG,
                response: json!({ "ok": false, "message": "Cursor CLI not found" }),
            }],
            &mut app,
        );
        assert!(s.installing.is_none());
        assert_eq!(s.messages["cursor"], ("Cursor CLI not found".to_string(), false));
    }

    #[test]
    fn the_pairing_page_is_opened() {
        let mut s = State::default();
        let mut app = vec![];
        s.receive(
            &[Fetched::Called {
                tag: PAIR_PAGE_TAG,
                response: json!({ "code": "x", "url": "http://127.0.0.1:18444/pair?code=x" }),
            }],
            &mut app,
        );
        assert_eq!(app, [AppRequest::Open("http://127.0.0.1:18444/pair?code=x".into())]);
        assert!(s.note.as_ref().is_some_and(|n| n.1));
    }

    #[test]
    fn a_pairing_request_is_approved_through_the_daemon() {
        let mut s = State {
            pair: Some(("0123456789abcdef01".into(), "Chrome".into())),
            ..State::default()
        };
        let mut app = vec![];
        let sent = s.update(Msg::ApprovePair);
        assert!(
            matches!(&sent[..], [Request::Call { path, body, tag: Some(APPROVE_TAG), .. }]
            if path == "/v1/pair/approve" && body["session_id"] == "0123456789abcdef01" && body["name"] == "Chrome")
        );
        s.receive(
            &[Fetched::Called {
                tag: APPROVE_TAG,
                response: json!({ "ok": true }),
            }],
            &mut app,
        );
        assert!(s.pair.is_none() && s.note.as_ref().is_some_and(|n| n.1));
    }
}
