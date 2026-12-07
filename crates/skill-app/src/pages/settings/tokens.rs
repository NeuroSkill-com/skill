// SPDX-License-Identifier: GPL-3.0-only
//! Settings → API Tokens: the daemon's access tokens — create one with an
//! access level and an expiry (its secret shown once, to copy), revoke,
//! delete, and refresh the default token. A port of TokensTab.svelte.

use serde_json::{Value, json};
use threers::ui::binding::Binding;
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{Edge, HorizontalAlignment, button, hstack, inset_group, text, text_field, vstack};
use threers::ui::{Role, Semantics};

use super::Msg as SettingsMsg;
use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::{t, tf};
use crate::pages::Action;
use crate::shell::Shell;
use crate::widgets::{self, El, Tone, act, choices_el, dot_el, end_row_el, muted_el, setting_el};

pub const LIST: &str = "/v1/auth/tokens";
pub const TAG: &str = "settings.tokens";
const CREATED: &str = "settings.tokens.created";
const DEFAULT_REFRESHED: &str = "settings.tokens.default";

/// `(wire name, label key, description key)`, as the web tab's ACL_OPTIONS.
pub const ACLS: [(&str, &str, &str); 4] = [
    ("admin", "tokens.aclAdmin", "tokens.aclAdminDesc"),
    ("read_only", "tokens.aclReadOnly", "tokens.aclReadOnlyDesc"),
    ("data", "tokens.aclData", "tokens.aclDataDesc"),
    ("stream", "tokens.aclStream", "tokens.aclStreamDesc"),
];
pub const EXPIRIES: [(&str, &str); 4] = [
    ("week", "tokens.expiryWeek"),
    ("month", "tokens.expiryMonth"),
    ("quarter", "tokens.expiryQuarter"),
    ("never", "tokens.expiryNever"),
];

#[derive(Debug)]
pub struct State {
    pub list: Option<Vec<Value>>,
    /// The name typed for a new token (bound to its field).
    pub name: String,
    pub acl: usize,
    pub expiry: usize,
    /// A token just made: its secret, shown this once.
    pub created: Option<Value>,
    /// The default token, after a refresh showed it.
    pub default_secret: Option<String>,
    /// Which secret was last copied, for "Copied!".
    pub copied: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        // The web tab's defaults: admin, 30 days.
        State {
            list: None,
            name: String::new(),
            acl: 0,
            expiry: 1,
            created: None,
            default_secret: None,
            copied: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Acl(usize),
    Expiry(usize),
    Create,
    Revoke(String),
    Delete(String),
    RefreshDefault,
    Copy(String),
}

pub fn on_enter() -> Vec<Request> {
    vec![list()]
}

fn list() -> Request {
    Request::get(LIST, TAG)
}

fn post(path: &str, body: Value, tag: Option<&'static str>) -> Request {
    Request::post(path, body).tagged(tag).then(vec![Fetch::get(LIST, TAG)])
}

impl State {
    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        match msg {
            Msg::Acl(i) => self.acl = i.min(ACLS.len() - 1),
            Msg::Expiry(i) => self.expiry = i.min(EXPIRIES.len() - 1),
            Msg::Create => {
                let name = self.name.trim().to_string();
                if name.is_empty() {
                    return vec![];
                }
                self.name.clear();
                let body = json!({ "name": name, "acl": ACLS[self.acl].0, "expiry": EXPIRIES[self.expiry].0 });
                return vec![post(LIST, body, Some(CREATED))];
            }
            Msg::Revoke(id) => return vec![post("/v1/auth/tokens/revoke", json!({ "id": id }), None)],
            // The default token is refreshed, never deleted (the daemon refuses too).
            Msg::Delete(id) if id != "default" => {
                self.created = None;
                return vec![post("/v1/auth/tokens/delete", json!({ "id": id }), None)];
            }
            Msg::Delete(_) => {}
            Msg::RefreshDefault => {
                return vec![post(
                    "/v1/auth/default-token/refresh",
                    json!({}),
                    Some(DEFAULT_REFRESHED),
                )];
            }
            Msg::Copy(secret) => {
                if crate::desktop::copy(&secret) {
                    self.copied = Some(secret);
                }
            }
        }
        vec![]
    }

    pub fn receive(&mut self, fetched: &[Fetched]) {
        for f in fetched {
            match f {
                Fetched::Json { tag: TAG, value } => self.list = value.as_array().cloned(),
                Fetched::Called { tag: CREATED, response } if response.get("token").is_some() => {
                    self.created = Some(response.clone());
                    self.copied = None;
                }
                Fetched::Called {
                    tag: DEFAULT_REFRESHED,
                    response,
                } => {
                    self.default_secret = response.get("token").and_then(Value::as_str).map(str::to_string);
                    self.copied = None;
                }
                _ => {}
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub list: Option<Vec<Value>>,
    pub acl: usize,
    pub expiry: usize,
    pub created: Option<Value>,
    pub default_secret: Option<String>,
    pub copied: Option<String>,
}

pub fn model(s: &State) -> Model {
    Model {
        list: s.list.clone(),
        acl: s.acl,
        expiry: s.expiry,
        created: s.created.clone(),
        default_secret: s.default_secret.clone(),
        copied: s.copied.clone(),
    }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Tokens(m))
}

/// How long ago `ts` was, as the web tab says it.
pub fn relative(ts: Option<u64>, now: u64) -> String {
    let Some(ts) = ts else { return t("tokens.never") };
    let d = now.saturating_sub(ts);
    match d {
        0..60 => t("common.justNow"),
        60..3600 => tf("common.minutesAgo", &[("n", &(d / 60).to_string())]),
        3600..86_400 => tf("common.hoursAgo", &[("n", &(d / 3600).to_string())]),
        _ => tf("common.daysAgo", &[("n", &(d / 86_400).to_string())]),
    }
}

/// A secret, shown in a box with a Copy button.
/// A secret in full, to copy (shown once).
fn secret_box(secret: &str, copied: bool) -> El {
    let label = t(if copied { "tokens.copied" } else { "common.copy" });
    hstack(
        widgets::Space::S,
        [
            text(secret)
                .css("font-family: monospace; font-size: 12px; padding: 8px; border-radius: 6px; word-wrap: break-word")
                .background(Token::Separator)
                .wraps()
                .fill_width(),
            button(label, act(msg(Msg::Copy(secret.to_string())))),
        ],
    )
    .fill_width()
}

pub fn view(m: &Model) -> Vec<El> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut els = vec![];

    // The default token: refreshed (a new secret, the old one stops working), never deleted.
    let mut default = vec![setting_el(
        &t("tokens.defaultToken"),
        None,
        &t("tokens.defaultTokenDesc"),
        button(t("tokens.refresh"), act(msg(Msg::RefreshDefault))),
    )];
    if let Some(secret) = &m.default_secret {
        default.push(secret_box(secret, m.copied.as_deref() == Some(secret.as_str())));
    }
    els.push(inset_group(t("tokens.title"), default));

    // A new token.
    let name = Binding::new(
        |s: &Shell| s.settings.tokens.name.clone(),
        |s: &mut Shell, v| s.settings.tokens.name = v,
    );
    let choices = |opts: Vec<(String, Action)>, at| choices_el(opts, Some(at));
    let mut create = vec![
        text_field(t("tokens.namePlaceholder"), name).on_submit(act(msg(Msg::Create))),
        setting_el(
            &t("tokens.acl"),
            None,
            &t(ACLS[m.acl].2),
            choices(
                ACLS.iter()
                    .enumerate()
                    .map(|(i, (_, l, _))| (t(l), msg(Msg::Acl(i))))
                    .collect(),
                m.acl,
            ),
        ),
        setting_el(
            &t("tokens.expiry"),
            None,
            "",
            choices(
                EXPIRIES
                    .iter()
                    .enumerate()
                    .map(|(i, (_, l))| (t(l), msg(Msg::Expiry(i))))
                    .collect(),
                m.expiry,
            ),
        ),
        end_row_el([button(t("tokens.create"), act(msg(Msg::Create))).button_style(ButtonKind::Primary)]),
    ];
    if let Some(secret) = m.created.as_ref().and_then(|c| c.get("token")).and_then(Value::as_str) {
        create.push(text(t("tokens.copyWarning")).bold().wraps());
        create.push(secret_box(secret, m.copied.as_deref() == Some(secret)));
    }
    els.push(inset_group(t("tokens.create"), create));

    // The tokens there are.
    match &m.list {
        None => els.push(widgets::loading_el()),
        Some(list) if list.is_empty() => els.push(muted_el(t("tokens.empty"))),
        Some(list) => {
            let rows = list.iter().map(|tok| {
                let s = |k: &str| tok.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                let n = |k: &str| tok.get(k).and_then(Value::as_u64);
                let id = s("id");
                let revoked = tok.get("revoked").and_then(Value::as_bool).unwrap_or(false);
                let expired = n("expires_at").is_some_and(|e| e < now);
                let (tone, status) = if revoked {
                    (Tone::Bad, t("tokens.revoked"))
                } else if expired {
                    (Tone::Warn, t("tokens.expired"))
                } else {
                    (Tone::Good, t("tokens.active"))
                };
                let acl = ACLS
                    .iter()
                    .find(|(w, ..)| *w == s("acl"))
                    .map_or(s("acl"), |(_, l, _)| t(l));
                let preview = tok
                    .get("token_preview")
                    .or_else(|| tok.get("preview"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let created = n("created_at")
                    .and_then(|c| crate::format::datetime(c as f64))
                    .unwrap_or_default();
                let mut row = vec![
                    dot_el(tone),
                    vstack(
                        widgets::Space::XXS,
                        [
                            text(format!("{} · {}", s("name"), status)).bold(),
                            muted_el(format!(
                                "{acl} · {preview} · {} {created} · {} {}",
                                t("tokens.created"),
                                t("tokens.lastUsed"),
                                relative(n("last_used_at"), now)
                            )),
                        ],
                    )
                    .alignment(HorizontalAlignment::Leading)
                    .fill_width(),
                ];
                if !revoked && id != "default" {
                    row.push(button(t("tokens.revoke"), act(msg(Msg::Revoke(id.clone())))));
                }
                if id != "default" {
                    row.push(
                        button(t("tokens.delete"), act(msg(Msg::Delete(id))))
                            .button_style(ButtonKind::DestructivePlain),
                    );
                }
                hstack(widgets::Space::M, row)
                    .fill_width()
                    .padding_edges(Edge::Vertical, widgets::Space::S)
                    .semantics(Semantics::new(Role::ListItem).label(s("name")))
            });
            els.push(inset_group("", rows).semantics(Semantics::new(Role::List).label(t("tokens.title"))));
        }
    }
    els
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_sends_the_choices_and_shows_the_secret_once() {
        let mut s = State::default();
        assert!(s.update(Msg::Create).is_empty(), "no name: nothing");
        s.name = "  CI pipeline ".into();
        s.update(Msg::Acl(3));
        s.update(Msg::Expiry(3));
        let sent = s.update(Msg::Create);
        let [Request::Call { path, body, tag, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(path, LIST);
        assert_eq!(
            *body,
            json!({ "name": "CI pipeline", "acl": "stream", "expiry": "never" })
        );
        assert_eq!(*tag, Some(CREATED));
        assert!(s.name.is_empty());

        s.receive(&[Fetched::Called {
            tag: CREATED,
            response: json!({ "id": "x", "token": "sk-secret" }),
        }]);
        assert_eq!(model(&s).created.unwrap()["token"], "sk-secret");
        s.update(Msg::Delete("x".into()));
        assert!(s.created.is_none(), "gone once the token is");
    }

    #[test]
    fn the_default_token_is_never_deleted() {
        let mut s = State::default();
        assert!(s.update(Msg::Delete("default".into())).is_empty());
        assert_eq!(s.update(Msg::RefreshDefault).len(), 1);
    }

    #[test]
    fn last_used_reads_as_the_web_tab_says() {
        crate::i18n::set_language("en");
        assert_eq!(relative(None, 1000), "never");
        assert_eq!(relative(Some(970), 1000), "just now");
        assert_eq!(relative(Some(10_000 - 7200), 10_000), "2h ago");
        assert_eq!(relative(Some(1_000_000 - 3 * 86_400), 1_000_000), "3d ago");
    }
}
