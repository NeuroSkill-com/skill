// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Updates: the version running, looking for an update now and
//! installing it, prereleases or not, looking on a schedule and how often,
//! and launching at login. A port of UpdatesTab.svelte for the native app's
//! own updater (`crate::updater`): the channel and "automatically" are kept
//! where the Tauri app keeps them, the interval in the daemon.

use serde_json::json;
use threers::ui::components::ButtonKind;
use threers::ui::view::{button, hstack, inset_group, picker};

use super::Msg as SettingsMsg;
use crate::daemon::{Fetched, Request};
use crate::i18n::{t, tf};
use crate::pages::Action;
use crate::shell::{AppInfo, AppRequest, Shell};
use crate::updater::{self, Channel};
use crate::widgets::{self, El, act, muted_el, setting_el, toggle_el};

const INTERVAL_PATH: &str = "/v1/settings/update-check-interval";
const TAG: &str = "updates.interval";
const INTERVALS: [(u64, &str); 6] = [
    (900, "updates.interval15m"),
    (1800, "updates.interval30m"),
    (3600, "updates.interval1h"),
    (14400, "updates.interval4h"),
    (86400, "updates.interval24h"),
    (0, "updates.intervalOff"),
];

#[derive(Debug, Default)]
pub struct State {
    pub interval: Option<u64>,
    /// Read from the preferences on opening (they are files, not the daemon's).
    pub rc: bool,
    pub automatic: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    CheckNow,
    Install,
    Prereleases(bool),
    Automatic(bool),
    Interval(u64),
    Autostart(bool),
}

pub fn on_enter(s: &mut State) -> Vec<Request> {
    s.rc = updater::channel() == Channel::Rc;
    s.automatic = updater::automatic();
    vec![Request::get(INTERVAL_PATH, TAG)]
}

impl State {
    pub fn update(&mut self, msg: Msg, app: &mut Vec<AppRequest>) -> Vec<Request> {
        let saved = |r: std::io::Result<()>| r.err().map(|e| e.to_string());
        match msg {
            Msg::CheckNow => app.push(AppRequest::CheckUpdate),
            Msg::Install => app.push(AppRequest::InstallUpdate),
            Msg::Autostart(on) => app.push(AppRequest::Autostart(on)),
            Msg::Prereleases(on) => {
                self.error = saved(updater::set_channel(if on { Channel::Rc } else { Channel::Stable }));
                if self.error.is_none() {
                    self.rc = on;
                }
            }
            Msg::Automatic(on) => {
                self.error = saved(updater::set_automatic(on));
                if self.error.is_none() {
                    self.automatic = on;
                }
            }
            Msg::Interval(secs) => {
                self.interval = Some(secs);
                return vec![Request::post(INTERVAL_PATH, json!({ "value": secs }))];
            }
        }
        vec![]
    }

    pub fn receive(&mut self, fetched: &[Fetched]) {
        for f in fetched {
            if let Fetched::Json { tag: TAG, value } = f {
                // `{ value }`, or a bare number.
                self.interval = value["value"].as_u64().or(value.as_u64());
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub interval: Option<u64>,
    pub rc: bool,
    pub automatic: bool,
    pub error: Option<String>,
    pub info: AppInfo,
}

pub fn model(s: &State, info: &AppInfo) -> Model {
    Model {
        interval: s.interval,
        rc: s.rc,
        automatic: s.automatic,
        error: s.error.clone(),
        info: info.clone(),
    }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Updates(m))
}

pub fn view(m: &Model) -> Vec<El> {
    let mut update = vec![muted_el(tf(
        "updates.currentVersion",
        &[("version", env!("CARGO_PKG_VERSION"))],
    ))];
    if !m.info.update.is_empty() {
        update.push(muted_el(m.info.update.as_str()));
    }
    let mut buttons = vec![button(t("updates.checkNow"), act(msg(Msg::CheckNow)))];
    if m.info.update_available.is_some() {
        buttons.push(button(t("updates.installNow"), act(msg(Msg::Install))).button_style(ButtonKind::Primary));
    }
    update.push(hstack(widgets::Space::S, buttons));
    if let Some(e) = &m.error {
        update.push(widgets::error_el(e.as_str()));
    }
    update.push(toggle_el(
        &t("updates.receivePrereleases"),
        &t("updates.receivePrereleasesDesc"),
        m.rc,
        msg(Msg::Prereleases(!m.rc)),
    ));
    update.push(toggle_el(
        &t("updates.autoUpdate"),
        &t("updates.autoUpdateDesc"),
        m.automatic,
        msg(Msg::Automatic(!m.automatic)),
    ));
    if m.automatic {
        let chosen = m
            .interval
            .and_then(|i| INTERVALS.iter().position(|(secs, _)| *secs == i));
        let every = picker(INTERVALS.iter().map(|(_, k)| t(k)), chosen, |s: &mut Shell, i| {
            s.perform(msg(Msg::Interval(INTERVALS[i].0)));
        });
        update.push(setting_el(
            &t("updates.checkInterval"),
            None,
            &t("updates.checkIntervalDesc"),
            every,
        ));
    }
    let autostart = toggle_el(
        &t("updates.autostart"),
        &t("updates.autostartDesc"),
        m.info.autostart,
        msg(Msg::Autostart(!m.info.autostart)),
    );
    vec![
        inset_group(t("updates.title"), update),
        inset_group(t("updates.autostart"), [autostart]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_does_what_the_app_does_and_the_daemon_keeps_the_interval() {
        let mut s = State::default();
        let mut app = vec![];
        assert!(s.update(Msg::CheckNow, &mut app).is_empty());
        s.update(Msg::Autostart(true), &mut app);
        assert_eq!(app, [AppRequest::CheckUpdate, AppRequest::Autostart(true)]);
        let sent = s.update(Msg::Interval(14400), &mut app);
        assert!(
            matches!(&sent[..], [Request::Call { path, body, .. }] if path == INTERVAL_PATH && body["value"] == 14400)
        );
        s.receive(&[Fetched::Json {
            tag: TAG,
            value: json!({ "value": 900 }),
        }]);
        assert_eq!(s.interval, Some(900));
    }
}
