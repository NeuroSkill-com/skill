// SPDX-License-Identifier: GPL-3.0-only
//! The screens. Each is a `model` (what it shows, from a [`Snapshot`] alone,
//! compared to skip redraws) and a `render` (the model as UI). A screen not
//! ported yet says so; the Tauri app keeps it until it is.

pub mod ask_dropdown;
pub mod body;
pub mod calibration_run;
pub mod chat;
pub mod chat_settings;
pub mod compare;
pub mod dashboard;
pub mod downloads;
pub mod focus_timer;
pub mod head3d;
pub mod help;
pub mod help_electrodes;
pub mod help_refs;
pub mod history;
pub mod label_entry;
pub mod labels;
pub mod live_devices;
pub mod live_now;
pub mod montage;
pub mod onboarding;
pub mod scatter3d;
pub mod search;
pub mod settings;
pub mod ssvep;
pub mod umap;
pub mod virtual_devices;
pub mod whats_new;

use threers::ui::input::Input;
use threers::ui::{NodeId, Ui};

use crate::daemon::{Needs, Request};
use crate::i18n::t;
use crate::shell::Shell;
use crate::widgets::{self};

/// What a button on a page does.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Ask the daemon.
    Daemon(Request),
    /// Something on the Labels page.
    Labels(labels::Msg),
    WhatsNew(whats_new::Msg),
    Help(help::Msg),
    Settings(settings::Msg),
    Onboarding(onboarding::Msg),
    Chat(chat::Msg),
    History(history::Msg),
    Search(search::Msg),
    Compare(compare::Msg),
    CalibrationRun(calibration_run::Msg),
    VirtualDevices(virtual_devices::Msg),
    FocusTimer(focus_timer::Msg),
    Ssvep(ssvep::Msg),
    LabelEntry(label_entry::Msg),
    Montage(montage::Msg),
    /// Open another screen.
    Navigate(Route),
    /// Light to dark or back (the title bar's moon).
    ToggleTheme,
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

    /// What to read once when the screen opens.
    pub fn on_enter(self) -> Vec<Request> {
        match self {
            Route::Labels => labels::on_enter(),
            Route::Chat => chat::on_enter(),
            Route::History => history::on_enter(),
            Route::Search => search::on_enter(),
            Route::Compare => compare::on_enter(),
            Route::Calibration => calibration_run::on_enter(),
            Route::VirtualDevices => virtual_devices::on_enter(),
            Route::Ssvep => ssvep::on_enter(),
            Route::Dashboard => vec![settings::devices::read_auto()],
            _ => vec![],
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

/// What a screen shows; equal models draw the same.
#[derive(Debug, Clone, PartialEq)]
pub enum Model {
    Dashboard(Box<dashboard::Model>),
    Downloads(downloads::Model),
    Labels(Box<labels::Model>),
    WhatsNew(whats_new::Model),
    Help(help::Model),
    Settings(Box<settings::Model>),
    Onboarding(Box<onboarding::Model>),
    Chat(Box<chat::Model>),
    History(Box<history::Model>),
    Search(Box<search::Model>),
    Compare(Box<compare::Model>),
    CalibrationRun(Box<calibration_run::Model>),
    VirtualDevices(Box<virtual_devices::Model>),
    FocusTimer(Box<focus_timer::Model>),
    Signal(Box<settings::signal::Model>),
    Ssvep(Box<ssvep::Model>),
    LabelEntry(Box<label_entry::Model>),
    Montage(Box<montage::Model>),
    About { daemon: Option<String> },
}

pub fn model(route: Route, shell: &Shell) -> Model {
    let snap = shell.snapshot();
    match route {
        Route::Labels => Model::Labels(Box::new(labels::model(&shell.labels, snap.action_error.as_deref()))),
        Route::WhatsNew => Model::WhatsNew(whats_new::model(&shell.whats_new)),
        Route::Help => Model::Help(help::model(&shell.help, snap.status.as_ref())),
        Route::Settings => Model::Settings(Box::new(settings::model(&shell.settings, snap, &shell.app_info))),
        Route::Dashboard => Model::Dashboard(Box::new(dashboard::Model {
            crashed: shell.app_info.crashed.clone(),
            foreign_engine: shell
                .app_info
                .foreign_engine
                .clone()
                .map(|v| (v, shell.app_info.taking_over)),
            ..dashboard::model(&shell.dashboard, snap, &shell.settings.devices.auto_off)
        })),
        Route::Label => Model::LabelEntry(Box::new(label_entry::model(
            &shell.label_entry,
            chrono::Utc::now().timestamp(),
        ))),
        Route::Ssvep => Model::Ssvep(Box::new(ssvep::model(
            &shell.ssvep,
            snap.status.as_ref().is_some_and(|s| s.state == "connected"),
        ))),
        Route::Montage => Model::Montage(Box::new(montage::model(&shell.montage))),
        Route::Signal => Model::Signal(Box::new(settings::signal::Model {
            own_window: true,
            ..settings::signal::model(snap.status.as_ref())
        })),
        Route::FocusTimer => Model::FocusTimer(Box::new(focus_timer::Model {
            own_window: shell.compact,
            ..focus_timer::model(&shell.focus_timer, std::time::Instant::now())
        })),
        Route::VirtualDevices => Model::VirtualDevices(Box::new(virtual_devices::model(
            &shell.virtual_devices,
            snap.status.as_ref(),
        ))),
        Route::Calibration => Model::CalibrationRun(Box::new(calibration_run::model(
            &shell.calibration_run,
            snap.status.as_ref().is_some_and(|s| s.state == "connected"),
        ))),
        Route::Compare => Model::Compare(Box::new(compare::model(&shell.compare))),
        Route::Search => Model::Search(Box::new(search::model(&shell.search))),
        Route::History => Model::History(Box::new(history::model(&shell.history))),
        Route::Chat => Model::Chat(Box::new(chat::model(
            &shell.chat,
            snap.read(crate::daemon::polled::LLM_STATUS),
        ))),
        Route::Onboarding => Model::Onboarding(Box::new(onboarding::model(
            &shell.onboarding,
            snap.status.as_ref(),
            snap.read(crate::daemon::polled::DEVICES),
        ))),
        Route::Downloads => Model::Downloads(downloads::model(snap)),
        Route::About => Model::About {
            daemon: snap.version.as_ref().map(|v| v.daemon_version.clone()),
        },
    }
}

/// Builds what a screen keeps while it is open (a search box keeps its
/// caret); returns the box its body goes in.
pub fn frame(route: Route, ui: &mut Ui, input: &mut Input<Shell>, shell: &Shell, parent: NodeId) -> NodeId {
    match route {
        Route::Chat => chat::frame(ui, input, shell, parent),
        Route::Search => search::frame(ui, input, shell, parent),
        Route::Label => label_entry::frame(ui, input, shell, parent),
        Route::Montage => montage::frame(ui, input, shell, parent),
        Route::Labels => labels::frame(ui, input, shell, parent),
        Route::Help => help::frame(ui, input, shell, parent),
        Route::WhatsNew => whats_new::frame(ui, input, shell, parent),
        Route::Settings => settings::frame(ui, shell, parent),
        _ => parent,
    }
}

/// Draws the body; returns a node to focus, if any.
pub fn render(ui: &mut Ui, input: &mut Input<Shell>, shell: &Shell, parent: NodeId, m: &Model) -> Option<NodeId> {
    // A page described as kit views: built under the body.
    let mut mount = |els| {
        crate::widgets::mount(ui, input, shell, parent, els);
    };
    match m {
        Model::Dashboard(m) => mount(dashboard::view(m)),
        Model::Downloads(d) => mount(downloads::view(d)),
        Model::Labels(l) => return labels::render(ui, input, shell, parent, l),
        Model::WhatsNew(w) => mount(whats_new::view(w)),
        Model::Help(h) => mount(help::view(h)),
        Model::Settings(m) => settings::render(ui, input, shell, parent, m),
        Model::Onboarding(m) => mount(onboarding::view(m)),
        Model::Chat(m) => chat::render(ui, input, shell, parent, m),
        Model::History(m) => mount(history::view(m)),
        Model::Search(m) => mount(search::view(m)),
        Model::Compare(m) => mount(compare::view(m)),
        Model::CalibrationRun(m) => mount(calibration_run::view(m)),
        Model::VirtualDevices(m) => mount(virtual_devices::view(m)),
        Model::FocusTimer(m) => mount(focus_timer::view(m)),
        Model::Signal(m) => mount(settings::signal::view(m)),
        Model::Ssvep(m) => mount(ssvep::view(m)),
        Model::LabelEntry(m) => mount(label_entry::view(m)),
        Model::Montage(m) => mount(montage::view(m)),
        Model::About { daemon } => mount(about(daemon.as_deref())),
    }
    // (a mark's rename box, just opened: typed in at once)
    settings::signal::take_focus(ui, parent)
}

/// About: the versions, the language, the licence.
fn about(daemon: Option<&str>) -> Vec<widgets::El> {
    vec![
        threers::ui::view::hero(
            r#"<path d="M2 12h3l2-6 3 13 3-16 3 13 2-4h4"/>"#,
            Route::About.title(),
            t("app.about.subtitle"),
            None,
        ),
        threers::ui::view::inset_group(
            "",
            [
                widgets::row_el(&t("app.about.app"), env!("CARGO_PKG_VERSION")),
                widgets::row_el(&t("app.about.daemon"), daemon.unwrap_or("—")),
                widgets::row_el("UI", "threers-ui · wgpu"),
                widgets::row_el(&t("settings.language"), &t("lang.name")),
                widgets::row_el(&t("about.license"), "GPL-3.0-only"),
            ],
        ),
        widgets::flow_el(
            [Route::WhatsNew, Route::Help, Route::Downloads]
                .map(|r| threers::ui::view::button(r.title(), move |s: &mut Shell| s.navigate(r))),
        ),
    ]
}

#[cfg(test)]
pub mod tests {
    use super::*;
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
