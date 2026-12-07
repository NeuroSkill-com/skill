// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Clients: remote access over the iroh tunnel — whether it is
//! online, pairing a phone (a QR code of the invite, or a link to copy),
//! the devices paired with what each may do (read only, custom command
//! groups, full access), revoking one, and those revoked. A port of
//! ClientsTab.svelte. The tunnel's state and the clients are polled while
//! the tab shows, so a phone that pairs appears at once.

use std::collections::BTreeSet;

use serde_json::{Value, json};
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{Edge, HorizontalAlignment, button, hstack, image, inset_group, text, vstack};

use super::Msg as SettingsMsg;
use crate::daemon::{Fetched, Request};
use crate::i18n::{t, tf, tp};
use crate::pages::Action;
use crate::widgets::{self, El, Tone, act, choices_el, dot_el, end_row_el, muted_el, note_el, small_el, toggle_el};

const GROUPS_TAG: &str = "clients.groups";
const TOKEN_TAG: &str = "clients.token";
const INVITE_TAG: &str = "clients.invite";
const CLIENTS: &str = "/v1/iroh/clients";

/// The scopes, as the daemon names them, and as the tab does.
/// Each scope and its name's i18n key.
const SCOPES: [(&str, &str); 3] = [
    ("read", "tokens.aclReadOnly"),
    ("custom", "app.clients.custom"),
    ("full", "app.clients.full"),
];

/// The API token a paired phone gets: what its scope allows.
fn acl(scope: &str) -> &'static str {
    match scope {
        "full" => "admin",
        "read" => "read_only",
        _ => "data",
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Editing {
    pub id: String,
    pub scope: String,
    pub groups: BTreeSet<String>,
    pub allow: Vec<Value>,
    pub deny: Vec<Value>,
}

#[derive(Debug, Default)]
pub struct State {
    pub groups: Vec<Value>,
    pub invite_scope: usize,
    pub creating: bool,
    /// The invite on show: its payload (the QR code says it).
    pub invite: Option<Value>,
    /// How many devices were paired when the invite was made: one more and
    /// the phone has paired.
    pub paired_before: Option<usize>,
    pub paired: bool,
    pub copied: bool,
    pub editing: Option<Editing>,
    pub error: Option<String>,
    /// Devices paired, as last polled.
    pub active: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    InviteScope(usize),
    Invite,
    CopyLink,
    Edit(Value),
    EditScope(&'static str),
    ToggleGroup(String),
    Save,
    Close,
    Revoke(String),
}

pub fn on_enter() -> Vec<Request> {
    vec![Request::get("/v1/iroh/scope-groups", GROUPS_TAG)]
}

/// `skillclient://invite?payload=…`: the invite for a phone without a camera.
pub fn invite_link(payload: &Value) -> String {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload.to_string());
    format!("skillclient://invite?payload={b64}")
}

fn active(clients: Option<&Value>) -> Vec<&Value> {
    clients
        .and_then(|c| c["clients"].as_array())
        .map(|c| c.iter().filter(|c| c["revoked_at"].is_null()).collect())
        .unwrap_or_default()
}

impl State {
    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        self.error = None;
        match msg {
            Msg::InviteScope(i) => self.invite_scope = i.min(SCOPES.len() - 1),
            Msg::Invite => {
                self.creating = true;
                self.paired = false;
                self.copied = false;
                self.paired_before = Some(self.active);
                // A token of its own for the phone, then the invite carrying it.
                let date = chrono::Local::now().format("%Y-%m-%d").to_string();
                let name = tf("app.clients.phone", &[("date", &date)]);
                let body = json!({ "name": name, "acl": acl(SCOPES[self.invite_scope].0), "expiry": "quarter" });
                return vec![Request::post("/v1/auth/tokens", body).tagged(TOKEN_TAG)];
            }
            Msg::CopyLink => {
                self.copied = self
                    .invite
                    .as_ref()
                    .is_some_and(|p| crate::desktop::copy(&invite_link(p)));
            }
            Msg::Edit(c) => {
                let p = &c["permissions"];
                let list = |k: &str| p[k].as_array().cloned().unwrap_or_default();
                self.editing = Some(Editing {
                    id: c["id"].as_str().unwrap_or("").to_string(),
                    scope: p["scope"]
                        .as_str()
                        .or(c["scope"].as_str())
                        .unwrap_or("read")
                        .to_string(),
                    groups: list("groups")
                        .iter()
                        .filter_map(|g| g.as_str().map(str::to_string))
                        .collect(),
                    allow: list("allow"),
                    deny: list("deny"),
                });
            }
            Msg::EditScope(scope) => {
                if let Some(e) = &mut self.editing {
                    e.scope = scope.to_string();
                    if scope != "custom" {
                        e.groups.clear();
                        e.allow.clear();
                        e.deny.clear();
                    }
                }
            }
            Msg::ToggleGroup(g) => {
                if let Some(e) = &mut self.editing
                    && !e.groups.remove(&g)
                {
                    e.groups.insert(g);
                }
            }
            Msg::Save => {
                let Some(e) = self.editing.take() else {
                    return vec![];
                };
                let mut body = json!({ "scope": e.scope });
                if e.scope == "custom" {
                    body["groups"] = json!(e.groups);
                    if !e.allow.is_empty() {
                        body["allow"] = json!(e.allow);
                    }
                    if !e.deny.is_empty() {
                        body["deny"] = json!(e.deny);
                    }
                }
                return vec![Request::post(format!("{CLIENTS}/{}/scope", e.id), body)];
            }
            Msg::Close => self.editing = None,
            Msg::Revoke(id) => {
                self.editing = None;
                return vec![Request::post(format!("{CLIENTS}/{id}/revoke"), json!({}))];
            }
        }
        vec![]
    }

    /// Takes what the daemon sent; returns the invite to ask for once the
    /// phone's token is made.
    /// The clients as polled: one more paired than when the invite was
    /// made, and the phone has paired.
    pub fn observe(&mut self, clients: Option<&Value>) {
        if clients.is_none() {
            return;
        }
        self.active = active(clients).len();
        if self.invite.is_some() && self.paired_before.is_some_and(|n| self.active > n) {
            self.invite = None;
            self.paired_before = None;
            self.paired = true;
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched]) -> Vec<Request> {
        let mut next = vec![];
        for f in fetched {
            match f {
                Fetched::Json { tag: GROUPS_TAG, value } => {
                    self.groups = value["groups"].as_array().cloned().unwrap_or_default();
                }
                Fetched::Called {
                    tag: TOKEN_TAG,
                    response,
                } => match response["token"].as_str() {
                    Some(token) => {
                        let body =
                            json!({ "name": "Invite", "scope": SCOPES[self.invite_scope].0, "api_token": token });
                        next.push(Request::post("/v1/iroh/phone-invite", body).tagged(INVITE_TAG));
                    }
                    None => {
                        self.creating = false;
                        self.error = Some(
                            response["error"]
                                .as_str()
                                .unwrap_or("could not make a token")
                                .to_string(),
                        );
                    }
                },
                Fetched::Called {
                    tag: INVITE_TAG,
                    response,
                } => {
                    self.creating = false;
                    match response.get("payload").filter(|p| p.is_object()) {
                        Some(p) => self.invite = Some(p.clone()),
                        None => {
                            self.error = Some(response["error"].as_str().unwrap_or("no invite").to_string());
                        }
                    }
                }
                _ => {}
            }
        }
        next
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub info: Option<Value>,
    pub clients: Option<Value>,
    pub groups: Vec<Value>,
    pub invite_scope: usize,
    pub creating: bool,
    pub invite: Option<Value>,
    pub paired: bool,
    pub copied: bool,
    pub editing: Option<Editing>,
    pub error: Option<String>,
}

pub fn model(s: &State, snap: &crate::daemon::Snapshot) -> Model {
    Model {
        info: snap.read(crate::daemon::polled::IROH_INFO).cloned(),
        clients: snap.read(crate::daemon::polled::IROH_CLIENTS).cloned(),
        groups: s.groups.clone(),
        invite_scope: s.invite_scope,
        creating: s.creating,
        invite: s.invite.clone(),
        paired: s.paired,
        copied: s.copied,
        editing: s.editing.clone(),
        error: s.error.clone(),
    }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Clients(m))
}

fn scope_name(scope: &str) -> String {
    t(SCOPES
        .iter()
        .find(|(s, _)| *s == scope)
        .map_or("app.clients.custom", |(_, n)| n))
}

/// The QR code of `text`, drawn from its modules (8 px each, a quiet zone).
fn qr(text: &str) -> Option<El> {
    use qrcodegen::{QrCode, QrCodeEcc};
    let code = QrCode::encode_text(text, QrCodeEcc::Medium).ok()?;
    let (n, scale, border) = (code.size(), 8, 2);
    let side = ((n + 2 * border) * scale) as u32;
    let mut rgba = vec![255u8; (side * side * 4) as usize];
    for y in 0..n {
        for x in 0..n {
            if !code.get_module(x, y) {
                continue;
            }
            for dy in 0..scale {
                for dx in 0..scale {
                    let (px, py) = ((x + border) * scale + dx, (y + border) * scale + dy);
                    let i = ((py as u32 * side + px as u32) * 4) as usize;
                    rgba[i..i + 3].fill(0);
                }
            }
        }
    }
    let picture = threers::ui::image::Image::new(side, side, rgba).ok()?;
    Some(image(text, picture, "width: 192px; height: 192px; border-radius: 8px"))
}

fn scope_chips(chosen: Option<usize>, make: impl Fn(usize) -> Msg) -> El {
    choices_el(
        SCOPES
            .iter()
            .enumerate()
            .map(|(i, (_, n))| (t(n), msg(make(i))))
            .collect(),
        chosen,
    )
}

fn red(s: String) -> El {
    note_el(s, Token::Destructive)
}

fn editor(m: &Model, e: &Editing) -> El {
    let name = active(m.clients.as_ref())
        .into_iter()
        .find(|c| c["id"] == e.id.as_str())
        .and_then(|c| c["name"].as_str().map(str::to_string))
        .unwrap_or_default();
    let chosen = SCOPES.iter().position(|(s, _)| *s == e.scope);
    let mut c = vec![scope_chips(chosen, |i| Msg::EditScope(SCOPES[i].0))];
    match e.scope.as_str() {
        "full" => c.push(red(t("app.clients.fullDesc"))),
        "read" => c.push(muted_el(t("app.clients.readDesc"))),
        _ => {
            for g in &m.groups {
                let id = g["id"].as_str().unwrap_or("").to_string();
                let mut label = g["label"].as_str().unwrap_or(&id).to_string();
                if g["dangerous"] == true {
                    label.push_str(" · dangerous");
                }
                c.push(toggle_el(
                    &label,
                    g["description"].as_str().unwrap_or(""),
                    e.groups.contains(&id),
                    msg(Msg::ToggleGroup(id)),
                ));
            }
        }
    }
    c.push(end_row_el([
        button(t("tokens.revoke"), act(msg(Msg::Revoke(e.id.clone())))).button_style(ButtonKind::Destructive),
        button(t("common.cancel"), act(msg(Msg::Close))),
        button(t("common.save"), act(msg(Msg::Save))).button_style(ButtonKind::Primary),
    ]));
    inset_group(tf("app.clients.permissionsFor", &[("name", &name)]), c)
}

pub fn view(m: &Model) -> Vec<El> {
    let mut els = vec![];
    if let Some(e) = &m.error {
        els.push(red(e.clone()));
    }
    if let Some(e) = &m.editing {
        els.push(editor(m, e));
        return els;
    }

    // ── The tunnel ──
    let Some(info) = &m.info else {
        els.push(inset_group(t("app.clients.remoteAccess"), [widgets::loading_el()]));
        return els;
    };
    let devices = active(m.clients.as_ref());
    let online = info["online"] == true;
    let mut c = vec![];
    if online {
        c.push(hstack(
            widgets::Space::S,
            [
                dot_el(Tone::Good),
                text(tp("app.clients.online", devices.len() as u64, &[])),
            ],
        ));
        c.push(small_el(info["endpoint_id"].as_str().unwrap_or("").to_string()));
    } else {
        c.push(hstack(
            widgets::Space::S,
            [dot_el(Tone::Idle), muted_el(t("app.clients.offline"))],
        ));
    }
    els.push(inset_group(t("app.clients.remoteAccess"), c));

    // ── Pairing ──
    if online {
        let mut c = vec![];
        if m.paired {
            c.push(note_el(t("dashboard.setupPaired"), Token::Success));
        }
        if let Some(p) = &m.invite {
            c.extend(qr(&p.to_string()));
            let label = t(if m.copied { "invite.copied" } else { "invite.copyLink" });
            c.push(hstack(
                widgets::Space::S,
                [button(label, act(msg(Msg::CopyLink))), muted_el(t("invite.linkHint"))],
            ));
        }
        c.push(scope_chips(Some(m.invite_scope), Msg::InviteScope));
        c.push(match SCOPES[m.invite_scope].0 {
            "read" => small_el(t("app.clients.readHint")),
            "full" => red(t("app.clients.fullHint")),
            _ => small_el(t("app.clients.customHint")),
        });
        let label = t(if m.creating {
            "app.clients.generating"
        } else {
            "app.clients.generateQr"
        });
        c.push(
            button(label, act(msg(Msg::Invite)))
                .button_style(ButtonKind::Primary)
                .disabled(m.creating),
        );
        els.push(inset_group(t("app.clients.pairDevice"), c));
    }

    // ── Paired ──
    if !devices.is_empty() {
        let rows = devices.iter().map(|d| {
            let scope = d["scope"].as_str().unwrap_or("read");
            let mut head = vec![
                text(d["name"].as_str().unwrap_or("")).bold(),
                note_el(
                    scope_name(scope),
                    if scope == "full" {
                        Token::Destructive
                    } else {
                        Token::Accent
                    },
                ),
            ];
            if let Some(at) = d["last_connected_at"].as_f64() {
                head.push(small_el(crate::format::ago(at)));
            }
            let mut info = vec![hstack(widgets::Space::S, head)];
            if let Some(model) = d["device_model"].as_str() {
                info.push(small_el(model.to_string()));
            }
            info.push(small_el(d["endpoint_id"].as_str().unwrap_or("").to_string()));
            let place: Vec<&str> = ["last_city", "last_country", "last_ip"]
                .iter()
                .filter_map(|k| d[*k].as_str())
                .collect();
            if !place.is_empty() {
                info.push(small_el(place.join(" · ")));
            }
            let id = d["id"].as_str().unwrap_or("").to_string();
            hstack(
                widgets::Space::M,
                [
                    vstack(widgets::Space::XXS, info)
                        .alignment(HorizontalAlignment::Leading)
                        .fill_width(),
                    button(t("settingsTabs.permissions"), act(msg(Msg::Edit((*d).clone())))),
                    button(t("tokens.revoke"), act(msg(Msg::Revoke(id)))).button_style(ButtonKind::Destructive),
                ],
            )
            .fill_width()
            .padding_edges(Edge::Vertical, widgets::Space::S)
        });
        els.push(inset_group(
            format!("{} ({})", t("dashboard.pairedDevices"), devices.len()),
            rows,
        ));
    }

    // ── Revoked ──
    let revoked: Vec<&Value> = m
        .clients
        .as_ref()
        .and_then(|c| c["clients"].as_array())
        .map(|c| c.iter().filter(|c| !c["revoked_at"].is_null()).collect())
        .unwrap_or_default();
    if !revoked.is_empty() {
        let rows = revoked.iter().map(|r| {
            let when = r["revoked_at"]
                .as_f64()
                .and_then(crate::format::datetime)
                .unwrap_or_default();
            small_el(format!("{} · revoked {when}", r["name"].as_str().unwrap_or("")))
        });
        els.push(inset_group(
            tf("app.clients.revokedCount", &[("n", &revoked.len().to_string())]),
            rows,
        ));
    }
    els
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_invite_makes_a_token_then_the_invite_with_it() {
        let mut s = State {
            invite_scope: 2,
            ..State::default()
        };
        let sent = s.update(Msg::Invite);
        assert!(
            matches!(&sent[..], [Request::Call { path, body, tag: Some(TOKEN_TAG), .. }]
            if path == "/v1/auth/tokens" && body["acl"] == "admin")
        );
        let next = s.receive(&[Fetched::Called {
            tag: TOKEN_TAG,
            response: json!({ "token": "sk-1" }),
        }]);
        assert!(matches!(&next[..], [Request::Call { path, body, .. }]
            if path == "/v1/iroh/phone-invite" && body["api_token"] == "sk-1" && body["scope"] == "full"));
        s.receive(&[Fetched::Called {
            tag: INVITE_TAG,
            response: json!({ "payload": { "endpoint_id": "e" } }),
        }]);
        assert!(s.invite.is_some() && !s.creating);
        // The phone pairs: one more active client.
        let clients = json!({ "clients": [{ "id": "c1", "revoked_at": null }] });
        s.observe(Some(&clients));
        assert!(s.paired && s.invite.is_none());
    }

    #[test]
    fn custom_permissions_send_the_groups_others_clear_them() {
        let mut s = State::default();
        s.update(Msg::Edit(
            json!({ "id": "c1", "scope": "custom", "permissions": { "scope": "custom", "groups": ["status"] } }),
        ));
        s.update(Msg::ToggleGroup("hooks".into()));
        let sent = s.update(Msg::Save);
        assert!(matches!(&sent[..], [Request::Call { path, body, .. }]
            if path == "/v1/iroh/clients/c1/scope" && body["groups"] == json!(["hooks", "status"])));
        s.update(Msg::Edit(
            json!({ "id": "c1", "scope": "custom", "permissions": { "groups": ["status"] } }),
        ));
        s.update(Msg::EditScope("read"));
        let sent = s.update(Msg::Save);
        assert!(matches!(&sent[..], [Request::Call { body, .. }] if *body == json!({ "scope": "read" })));
    }

    #[test]
    fn the_qr_code_is_drawn_from_the_payload() {
        let (mut ui, mut input) = (threers::ui::Ui::new(), threers::ui::input::Input::new());
        let shell = crate::shell::Shell::build(&mut ui, &mut input, crate::pages::Route::Settings, None);
        let root = ui.root();
        let payload = json!({ "endpoint_id": "e7d2", "totp_id": "totp_1" }).to_string();
        let mut view = threers::ui::view::View::new(&mut ui, root, "");
        view.update_with(&mut ui, &mut input, &shell, vec![qr(&payload).expect("a code")]);
        let host = ui.children(view.root())[0];
        assert_eq!(ui.children(host).len(), 1, "one image");
    }

    #[test]
    fn the_link_carries_the_payload() {
        let link = invite_link(&json!({ "a": 1 }));
        assert_eq!(link, "skillclient://invite?payload=eyJhIjoxfQ");
    }
}
