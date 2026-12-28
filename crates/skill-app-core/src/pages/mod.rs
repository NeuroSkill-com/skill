// SPDX-License-Identifier: GPL-3.0-only
//! What every page is written against: the [`Action`]s its buttons take,
//! [`PageMsg`] for its own messages, and the [`Route`]s of the app's
//! screens. The pages themselves are crates of their own
//! (`skill-app-settings`, `skill-app-pages`); the app puts them together.

pub mod body;

use crate::daemon::{Needs, Request};
use crate::i18n::t;
use crate::shell::Shell;

/// What a button on a page does.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Ask the daemon.
    Daemon(Request),
    /// Something on a page: its message, which the page applies (see
    /// [`PageMsg`]). Made with [`Action::page`].
    Page(PageAction),
    /// Open another screen.
    Navigate(Route),
    /// Light to dark or back (the title bar's moon).
    ToggleTheme,
}

impl Action {
    /// A page's message as an action.
    pub fn page<M: PageMsg>(msg: M) -> Self {
        Action::Page(PageAction::new(msg))
    }

    /// The page message it carries, if it is an `M`.
    pub fn msg<M: PageMsg>(&self) -> Option<&M> {
        match self {
            Action::Page(p) => p.get(),
            _ => None,
        }
    }
}

/// A page's message: what it does to the shell is the page's own, so the
/// shell (and the widgets that carry actions) need not know every page.
pub trait PageMsg: std::any::Any + std::fmt::Debug + Clone + PartialEq {
    fn apply(self, s: &mut Shell);
}

/// A [`PageMsg`] of any page, with what it does.
#[derive(Clone)]
pub struct PageAction {
    msg: std::rc::Rc<dyn std::any::Any>,
    apply: fn(&dyn std::any::Any, &mut Shell),
    debug: fn(&dyn std::any::Any, &mut std::fmt::Formatter<'_>) -> std::fmt::Result,
    eq: fn(&dyn std::any::Any, &dyn std::any::Any) -> bool,
}

impl PageAction {
    pub fn new<M: PageMsg>(msg: M) -> Self {
        fn apply<M: PageMsg>(m: &dyn std::any::Any, s: &mut Shell) {
            if let Some(m) = m.downcast_ref::<M>() {
                m.clone().apply(s);
            }
        }
        fn debug<M: PageMsg>(m: &dyn std::any::Any, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match m.downcast_ref::<M>() {
                Some(m) => m.fmt(f),
                None => f.write_str("?"),
            }
        }
        fn eq<M: PageMsg>(a: &dyn std::any::Any, b: &dyn std::any::Any) -> bool {
            matches!((a.downcast_ref::<M>(), b.downcast_ref::<M>()), (Some(a), Some(b)) if a == b)
        }
        Self {
            msg: std::rc::Rc::new(msg),
            apply: apply::<M>,
            debug: debug::<M>,
            eq: eq::<M>,
        }
    }

    pub fn get<M: PageMsg>(&self) -> Option<&M> {
        self.msg.downcast_ref()
    }

    pub fn apply(&self, s: &mut Shell) {
        (self.apply)(&*self.msg, s);
    }
}

impl std::fmt::Debug for PageAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        (self.debug)(&*self.msg, f)
    }
}

impl PartialEq for PageAction {
    fn eq(&self, other: &Self) -> bool {
        (self.eq)(&*self.msg, &*other.msg)
    }
}

/// Every screen of the Tauri app (src/routes), in sidebar order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Dashboard,
    Chat,
    History,
    Search,
    Labels,
    Compare,
    Calibration,
    Ssvep,
    FocusTimer,
    VirtualDevices,
    Downloads,
    Settings,
    Help,
    WhatsNew,
    About,
    /// First-run setup: not in the sidebar, opened at start when needed.
    Onboarding,
    /// Adding a label (the Tauri app's label window): not in the sidebar;
    /// the label shortcut and Labels' New label open it.
    Label,
    /// Montages: not in the sidebar; Settings and a recording in History open it.
    Montage,
    /// Settings → Raw signal in a window of its own (its Pop out).
    Signal,
}

impl Route {
    /// The screens ⌘1…⌘9 open, in order: the title bar's four as it shows
    /// them (Live, Find, Ask, History), then the rest of [`Route::ALL`].
    pub fn numbered() -> Vec<Route> {
        let main = crate::shell::MAIN;
        main.into_iter()
            .chain(Route::ALL.into_iter().filter(|r| !main.contains(r)))
            .collect()
    }

    pub const ALL: [Route; 15] = [
        Route::Dashboard,
        Route::Chat,
        Route::History,
        Route::Search,
        Route::Labels,
        Route::Compare,
        Route::Calibration,
        Route::Ssvep,
        Route::FocusTimer,
        Route::VirtualDevices,
        Route::Downloads,
        Route::Settings,
        Route::Help,
        Route::WhatsNew,
        Route::About,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Route::Dashboard => "Dashboard",
            Route::Chat => "Chat",
            Route::History => "History",
            Route::Search => "Search",
            Route::Labels => "Labels",
            Route::Compare => "Compare",
            Route::Calibration => "Calibration",
            Route::Ssvep => "SSVEP / cVEP",
            Route::FocusTimer => "Focus timer",
            Route::VirtualDevices => "Virtual devices",
            Route::Downloads => "Downloads",
            Route::Settings => "Settings",
            Route::Help => "Help",
            Route::WhatsNew => "What's new",
            Route::About => "About",
            Route::Onboarding => "Setup",
            Route::Label => "Add label",
            Route::Montage => "Montage",
            Route::Signal => "Raw signal",
        }
    }

    /// The name shown for it, in the current language: the Tauri app's own
    /// window titles and shell names, without "{app} – ".
    pub fn title(self) -> String {
        let key = match self {
            Route::Dashboard => "shell.live",
            Route::Chat => "shell.ask",
            Route::History => "shell.history",
            Route::Search => "shell.find",
            Route::Labels => "window.title.labels",
            Route::Compare => "window.title.compare",
            Route::Calibration => "window.title.calibration",
            Route::Ssvep => "window.title.ssvep",
            Route::FocusTimer => "window.title.focusTimer",
            Route::VirtualDevices => "window.title.virtualDevices",
            Route::Downloads => "downloads.windowTitle",
            Route::Settings => "window.title.settings",
            Route::Help => "window.title.help",
            Route::WhatsNew => "whatsNew.title",
            Route::About => "window.title.about",
            Route::Onboarding => "window.title.onboarding",
            Route::Label => "window.title.label",
            Route::Montage => "settings.montage",
            Route::Signal => "settingsTabs.signal",
        };
        let t = t(key);
        if t == key {
            return self.label().to_string();
        }
        strip_app(&t)
    }

    /// The Svelte route it replaces.
    pub fn web_route(self) -> &'static str {
        match self {
            Route::Dashboard => "/",
            Route::Chat => "/chat",
            Route::History => "/history",
            Route::Search => "/search",
            Route::Labels => "/labels",
            Route::Compare => "/compare",
            Route::Calibration => "/calibration",
            Route::Ssvep => "/ssvep",
            Route::FocusTimer => "/focus-timer",
            Route::VirtualDevices => "/virtual-devices",
            Route::Downloads => "/downloads",
            Route::Settings => "/settings",
            Route::Help => "/help",
            Route::WhatsNew => "/whats-new",
            Route::About => "/about",
            Route::Onboarding => "/onboarding",
            Route::Label => "/label",
            Route::Montage => "/montage",
            Route::Signal => "/signal",
        }
    }

    /// What the daemon worker polls while this screen shows.
    pub fn needs(self) -> Needs {
        Needs {
            downloads: self == Route::Downloads,
            reads: match self {
                // Chat shows whether the LLM server is up.
                // Chat: whether the LLM server is up, and the brain state for
                // the EEG block.
                Route::Chat => vec![crate::daemon::polled::LLM_STATUS, crate::daemon::polled::LATEST_BANDS],
                // The dashboard, what the brain is doing.
                Route::Dashboard => vec![crate::daemon::polled::LATEST_BANDS, crate::daemon::polled::DEVICES],
                // Setup: the devices about, to pair.
                Route::Onboarding => vec![crate::daemon::polled::DEVICES],
                _ => vec![],
            },
        }
    }

    /// From a route name on the command line (`dashboard`, `focus-timer`, `/chat`).
    pub fn parse(s: &str) -> Option<Route> {
        let s = s.trim_start_matches('/');
        if s.is_empty() || s.eq_ignore_ascii_case("dashboard") {
            return Some(Route::Dashboard);
        }
        Route::ALL
            .into_iter()
            .chain([Route::Onboarding, Route::Label, Route::Montage, Route::Signal])
            .find(|r| r.web_route().trim_start_matches('/') == s || r.label().eq_ignore_ascii_case(s))
    }
}

/// A window title without the app's name in front: "{app} – Hilfe" → "Hilfe";
/// "About {app}" keeps it, named.
pub fn strip_app(title: &str) -> String {
    let rest = title
        .strip_prefix("{app}")
        .map(|r| r.trim_start_matches([' ', '-', '–', '—', ':']))
        .filter(|r| !r.is_empty())
        .unwrap_or(title);
    rest.replace("{app}", "NeuroSkill")
}

/// A daemon snapshot of a connected Muse, for pages' tests.
#[doc(hidden)]
pub mod test_support {
    use crate::daemon::{Connection, Snapshot};
    use skill_daemon_common::{StatusResponse, VersionResponse};

    pub fn connected() -> Snapshot {
        Snapshot {
            base_url: "http://127.0.0.1:18444".into(),
            connection: Connection::Connected,
            version: Some(VersionResponse {
                daemon: "skill-daemon".into(),
                protocol_version: skill_daemon_common::PROTOCOL_VERSION,
                daemon_version: "0.1.3".into(),
            }),
            status: Some(StatusResponse {
                state: "connected".into(),
                device_name: Some("Muse S".into()),
                device_kind: "muse".into(),
                battery: 81.0,
                eeg_channel_count: 4,
                eeg_sample_rate_hz: 256.0,
                sample_count: 1024,
                channel_names: vec!["TP9".into(), "AF7".into(), "AF8".into(), "TP10".into()],
                channel_quality: vec!["good".into(), "good".into(), "fair".into(), "good".into()],
                ..StatusResponse::default()
            }),
            latency_ms: Some(3),
            ..Snapshot::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_route_parses_from_its_web_path() {
        for r in Route::ALL {
            assert_eq!(Route::parse(r.web_route()), Some(r), "{r:?}");
        }
        assert_eq!(Route::parse("focus-timer"), Some(Route::FocusTimer));
        assert_eq!(Route::parse("nope"), None);
    }

    #[test]
    fn titles_drop_the_app_name_in_every_language() {
        assert_eq!(strip_app("{app} – Help"), "Help");
        assert_eq!(strip_app("{app} - Hilfe"), "Hilfe");
        assert_eq!(strip_app("Über {app}"), "Über NeuroSkill");
        assert_eq!(strip_app("Fokus-Timer"), "Fokus-Timer");
        for r in Route::ALL {
            assert!(!r.title().contains("{app}"), "{r:?}");
        }
    }
}
