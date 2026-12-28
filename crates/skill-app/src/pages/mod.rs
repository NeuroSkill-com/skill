// SPDX-License-Identifier: GPL-3.0-only
//! The screens, put together: every page's state, a screen's model (what it
//! shows, compared to skip redraws) and its render. The pages are in
//! `skill-app-pages` and `skill-app-settings`; what they share in
//! `skill-app-core`.

pub use skill_app_pages::pages::*;

use threers::ui::input::Input;
use threers::ui::{NodeId, Ui};

use crate::daemon::Request;
use crate::i18n::t;
use crate::shell::Shell;
use crate::widgets::{self};

/// Every page's state, new.
pub fn states() -> crate::shell::PageStates {
    crate::shell::PageStates::default()
        .with(labels::State::default())
        .with(dashboard::State::default())
        .with(help::State::default())
        .with(whats_new::State::new())
        .with(settings::State::default())
        .with(onboarding::State::default())
        .with(chat::State::default())
        .with(history::State::default())
        .with(search::State::default())
        .with(compare::State::default())
        .with(calibration_run::State::default())
        .with(virtual_devices::State::default())
        .with(focus_timer::State::default())
        .with(ssvep::State::default())
        .with(label_entry::State::default())
        .with(montage::State::default())
}

/// What to read once when the screen opens.
pub fn on_enter(route: Route) -> Vec<Request> {
    match route {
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
        Route::Labels => Model::Labels(Box::new(labels::model(
            crate::pages::labels::state(shell),
            snap.action_error.as_deref(),
        ))),
        Route::WhatsNew => Model::WhatsNew(whats_new::model(crate::pages::whats_new::state(shell))),
        Route::Help => Model::Help(help::model(crate::pages::help::state(shell), snap.status.as_ref())),
        Route::Settings => Model::Settings(Box::new(settings::model(
            crate::pages::settings::state(shell),
            snap,
            &shell.app_info,
        ))),
        Route::Dashboard => Model::Dashboard(Box::new(dashboard::Model {
            crashed: shell.app_info.crashed.clone(),
            foreign_engine: shell
                .app_info
                .foreign_engine
                .clone()
                .map(|v| (v, shell.app_info.taking_over)),
            ..dashboard::model(
                crate::pages::dashboard::state(shell),
                snap,
                &crate::pages::settings::state(shell).devices.auto_off,
            )
        })),
        Route::Label => Model::LabelEntry(Box::new(label_entry::model(
            crate::pages::label_entry::state(shell),
            chrono::Utc::now().timestamp(),
        ))),
        Route::Ssvep => Model::Ssvep(Box::new(ssvep::model(
            crate::pages::ssvep::state(shell),
            snap.status.as_ref().is_some_and(|s| s.state == "connected"),
        ))),
        Route::Montage => Model::Montage(Box::new(montage::model(crate::pages::montage::state(shell)))),
        Route::Signal => Model::Signal(Box::new(settings::signal::Model {
            own_window: true,
            ..settings::signal::model(snap.status.as_ref())
        })),
        Route::FocusTimer => Model::FocusTimer(Box::new(focus_timer::Model {
            own_window: shell.compact,
            ..focus_timer::model(crate::pages::focus_timer::state(shell), std::time::Instant::now())
        })),
        Route::VirtualDevices => Model::VirtualDevices(Box::new(virtual_devices::model(
            crate::pages::virtual_devices::state(shell),
            snap.status.as_ref(),
        ))),
        Route::Calibration => Model::CalibrationRun(Box::new(calibration_run::model(
            crate::pages::calibration_run::state(shell),
            snap.status.as_ref().is_some_and(|s| s.state == "connected"),
        ))),
        Route::Compare => Model::Compare(Box::new(compare::model(crate::pages::compare::state(shell)))),
        Route::Search => Model::Search(Box::new(search::model(crate::pages::search::state(shell)))),
        Route::History => Model::History(Box::new(history::model(crate::pages::history::state(shell)))),
        Route::Chat => Model::Chat(Box::new(chat::model(
            crate::pages::chat::state(shell),
            snap.read(crate::daemon::polled::LLM_STATUS),
        ))),
        Route::Onboarding => Model::Onboarding(Box::new(onboarding::model(
            crate::pages::onboarding::state(shell),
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
