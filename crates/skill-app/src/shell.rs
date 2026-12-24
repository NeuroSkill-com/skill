// SPDX-License-Identifier: GPL-3.0-only
//! The app's frame: a sidebar of every screen the Tauri app has, the daemon's
//! connection at its foot, and the screen on the right (see [`pages`]).
//!
//! Listeners only change state (a click on the sidebar asks for a screen, a
//! button sends its [`Action`]); [`Shell::update`], called by the host after
//! every event it dispatched and every answer from the daemon, builds and
//! redraws what changed. It has the [`Input`] the pages' text fields need.

use std::sync::mpsc::Sender;
use std::time::Instant;

use threers::style;
use threers::ui::input::Input;
use threers::ui::{NodeId, Role, Semantics, Ui};

use crate::daemon::{Fetch, Fetched, Request, Snapshot};
use crate::i18n::t;
use crate::pages::{
    self, Action, Route, calibration_run, chat, compare, dashboard::connection_summary, focus_timer, help, history,
    label_entry, labels, montage, onboarding, search, settings, ssvep, virtual_devices, whats_new,
};
use crate::widgets::{self, Tone, color};

/// How the window is drawn, as the daemon keeps it (`/v1/ui/*`): each one
/// given is used, the rest left as they are.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Prefs {
    pub language: Option<String>,
    /// The text size, in percent.
    pub scale: Option<u64>,
    /// `system`, `light` or `dark`.
    pub theme: Option<String>,
    /// An accent colour's id (`violet`, `teal`, …).
    pub accent: Option<String>,
    pub high_contrast: Option<bool>,
    /// Frosted glass windows (where the system has them).
    pub glass: Option<bool>,
}

/// What a screen asks of the app itself (not of the daemon): the window's
/// language and text size, its shortcuts, updates, launch at login.
#[derive(Debug, Clone, PartialEq)]
pub enum AppRequest {
    /// Use these (already saved in the daemon by whoever asks).
    Prefs(Prefs),
    /// The shortcuts changed in the daemon: register them again.
    RefreshShortcuts,
    CheckUpdate,
    InstallUpdate,
    Autostart(bool),
    /// Open a folder in the file manager, or a URL in the browser.
    Open(String),
    /// This screen in a window of its own (see [`SATELLITES`]).
    OpenWindow(Route),
    /// That window is done with.
    CloseWindow(Route),
    /// Stop the engine that is not this app's and start this app's own.
    TakeOverEngine,
    /// The windows of one screen open where they first did again.
    ResetWindows,
    /// Quit the app (the ⋯ menu's Quit, which the tray's menu had).
    Quit,
    /// The last crash's report seen: not offered again.
    DismissCrash,
    /// The recording at this path (begun at this unix second) shown in the
    /// main window's History (asked from a window of its own).
    ShowInHistory(String, f64),
}

/// What the app knows that screens show (it sets these).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppInfo {
    /// Where looking for an update stands, in words.
    pub update: String,
    /// An update is ready to install (its version).
    pub update_available: Option<String>,
    pub autostart: bool,
    /// The text size, in percent.
    pub scale: u64,
    /// The colour theme chosen: `system`, `light` or `dark`.
    pub theme: String,
    /// The accent colour chosen, by id.
    pub accent: String,
    pub high_contrast: bool,
    pub glass: bool,
    /// The engine answering is not this app's own (its version): another
    /// NeuroSkill's, an older one most likely, holds the address.
    pub foreign_engine: Option<String>,
    /// Stopping that one and starting this app's is under way.
    pub taking_over: bool,
    /// The app stopped on a mistake last time: its report, not yet seen.
    pub crashed: Option<String>,
}

/// The shell's state: the `S` its [`Input`] listeners act on.
pub struct Shell {
    pub route: Route,
    snapshot: Snapshot,
    /// The Labels page's own state (its query, edits, the labels read).
    pub labels: labels::State,
    pub dashboard: crate::pages::dashboard::State,
    /// The Help page's tab and search.
    pub help: help::State,
    /// The changelog section What's new shows, and its search.
    pub whats_new: whats_new::State,
    /// The Settings page's tab and the configs it read.
    pub settings: settings::State,
    /// First-run setup's step.
    pub onboarding: onboarding::State,
    /// The conversation open in Chat, and the reply streaming in.
    pub chat: chat::State,
    /// History's days, the day shown and the session opened.
    pub history: history::State,
    /// Find: the mode, the query and what it found.
    pub search: search::State,
    /// Compare: the two sessions and what was read of each.
    pub compare: compare::State,
    /// Calibration: the profile chosen and where a run is.
    pub calibration_run: calibration_run::State,
    /// Virtual devices: the preset chosen, and whether the source runs.
    pub virtual_devices: virtual_devices::State,
    /// The focus timer (it runs on whatever screen is open).
    pub focus_timer: focus_timer::State,
    /// SSVEP / cVEP: the layout chosen and the run the daemon reports.
    pub ssvep: ssvep::State,
    /// Adding a label: what is typed, from when.
    pub label_entry: label_entry::State,
    pub montage: montage::State,
    /// The screen before this one (where adding a label goes back to).
    previous: Route,
    /// What screens asked of the app, for it to take.
    app_requests: Vec<AppRequest>,
    /// Scrolled boxes to scroll back to (their place, how far) once the
    /// window built anew is laid out.
    pub pending_scroll: Vec<(Vec<usize>, f32)>,
    /// A recording asked to be shown in History: its row, open, scrolled
    /// to once its day's rows are in.
    history_reveal: bool,
    /// What the app tells screens.
    pub app_info: AppInfo,
    /// The daemon said setup is needed: it goes before What's new.
    onboarding_needed: bool,
    /// The title bar's places for its icons, the main screens' switch and
    /// the actions at its end: drawn again as the screen changes.
    bar: [NodeId; 3],
    content: NodeId,
    /// Where the current page's body is drawn (inside its frame).
    body: NodeId,
    status: NodeId,
    status_dot: NodeId,
    status_text: NodeId,
    /// Above the page: why the engine can't be used, when it can't.
    banner: NodeId,
    /// A screen asked for, built at the next [`update`](Self::update).
    pending: Option<Route>,
    /// The command palette asked for (or away), and its box while it is open.
    palette_asked: bool,
    /// Stream events taken in since the page was last updated for them.
    streamed_since: bool,
    /// Quitting: a card over the window says what the engine is doing.
    pub quitting: bool,
    quit_card: Option<(NodeId, Option<skill_daemon::ShutdownStep>)>,
    /// The 3D pictures drawn for this window, off its thread (see `paint`).
    pub paints: crate::paint::Outbox,
    palette: Option<NodeId>,
    /// The views mounted, by the box they are in (see
    /// [`widgets::mount_in`]).
    pub views: std::cell::RefCell<std::collections::HashMap<NodeId, threers::ui::view::View<Shell>>>,
    /// Add label has a window of its own (the app has windows to open).
    pub own_windows: bool,
    /// This is that window: the page alone.
    pub compact: bool,
    /// The title bar: pressed where nothing is, it moves the window.
    pub title_bar: NodeId,
    /// What the page last drew, so an unchanged poll costs nothing.
    drawn: Option<pages::Model>,
    /// To the daemon worker; `None` when there is none (snapshots, tests).
    daemon: Option<Sender<Request>>,
}

impl Shell {
    /// Builds the frame into `ui`'s root, wires its clicks into `input`, and
    /// opens `route`.
    pub fn build(ui: &mut Ui, input: &mut Input<Shell>, route: Route, daemon: Option<Sender<Request>>) -> Shell {
        Self::build_as(ui, input, route, daemon, false)
    }

    /// A window of one screen (see [`SATELLITES`]): that page alone, under a
    /// bar to move it by.
    pub fn build_satellite(
        ui: &mut Ui,
        input: &mut Input<Shell>,
        route: Route,
        daemon: Option<Sender<Request>>,
    ) -> Shell {
        Self::build_as(ui, input, route, daemon, true)
    }

    fn build_as(
        ui: &mut Ui,
        input: &mut Input<Shell>,
        route: Route,
        daemon: Option<Sender<Request>>,
        compact: bool,
    ) -> Shell {
        // A recording shown in Raw Signal: Space plays it, the arrows step.
        input.on_key_capture(ui.root(), |s: &mut Shell, ui, key, m, cx| {
            if m.meta || m.control || m.alt {
                return false;
            }
            let focused = ui.semantics(cx.target).map(|x| x.role);
            crate::pages::settings::signal::replay_key(s, key, m.shift, focused)
        });
        // What Tab moves to is scrolled into view (its ring seen), as the
        // page scrolls under it on the Mac.
        let mut last_focus = None;
        input.on_after_dispatch(move |input, ui, _| {
            let now = input.focused();
            if now != last_focus {
                last_focus = now;
                if let Some(id) = now.filter(|&id| ui.contains(id))
                    && input.focus_visible()
                {
                    ui.scroll_into_view(id);
                }
            }
            true
        });
        // The web app's dark theme; threers-ui's own controls (text fields)
        // take their colours from the appearance.
        ui.set_system_appearance(if widgets::color::is_light() {
            threers::ui::states::Appearance::Light
        } else {
            threers::ui::states::Appearance::Dark
        });
        // threers' own controls and charts in the app's colours.
        ui.set_tokens(widgets::color::tokens());
        crate::widgets::set_fills(ui);
        // Hebrew reads from the right: rows are laid out from there.
        ui.set_layout_direction(crate::i18n::direction());
        let root = ui.root();
        ui.set_style(
            root,
            style! {
                display: flex;
                flex-direction: column;
                background: {color::BACKGROUND()};
                color: {color::FOREGROUND()};
                font-family: system-ui;
                font-size: 14px;
            },
        );

        // The title bar, as the web app's: its icons at the left, the four
        // main screens in the middle, the engine and the rest at the right.
        let bar = ui.add_box(
            root,
            style! {
                display: flex;
                flex-direction: row;
                align-items: center;
                gap: 12px;
                padding: 0 12px;
                min-height: {TITLE_BAR};
                box-sizing: border-box;
                background: {color::SIDEBAR()};
                border: 0 0 1px 0;
                border-color: {color::BORDER()};
            },
        );
        ui.set_semantics(bar, Semantics::new(Role::Navigation).label(t("app.screens")));
        let bar_left = ui.add_box(
            bar,
            style! { display: flex; flex-direction: row; align-items: center; flex: 1; min-width: 0; },
        );
        let bar_center = ui.add_box(bar, style! { display: flex; flex-direction: row; });
        let right = ui.add_box(
            bar,
            style! { display: flex; flex-direction: row; align-items: center; justify-content: flex-end; gap: 8px; flex: 1; min-width: 0; },
        );
        let status = ui.add_box(
            right,
            style! { display: flex; flex-direction: row; align-items: center; gap: 6px; padding: 0 4px; font-size: 12px; color: {color::MUTED()}; },
        );
        ui.set_semantics(status, Semantics::new(Role::Status).live());
        let status_dot = ui.add_box(status, widgets::dot_style(Tone::Idle));
        let status_label = ui.add_box(status, style! {});
        let status_text = ui.add_text(status_label, t("app.connecting"));
        // In a narrow window only its light, so that the tabs stay in the
        // middle (what it says is its name, pointed at or read out).
        ui.when_style(status_label, widgets::narrower_than(720.0), "display: none");
        // Narrower still (the largest text in the smallest window), the tabs
        // go on a row of their own.
        let narrow = widgets::narrower_than(520.0);
        ui.when_style(bar, narrow.clone(), "flex-wrap: wrap; row-gap: 4px");
        ui.when_style(
            bar_center,
            narrow.clone(),
            "order: 1; width: 100%; justify-content: center",
        );
        let bar_actions = ui.add_box(
            right,
            style! { display: flex; flex-direction: row; align-items: center; },
        );

        // The page, under the engine's banner when it can't be used.
        let main = ui.add_box(
            root,
            style! { display: flex; flex-direction: column; flex: 1; min-width: 0; min-height: 0; },
        );
        let banner = ui.add_box(main, style! { display: flex; flex-direction: column; });
        let content = ui.add_box(
            main,
            style! { display: flex; flex-direction: column; flex: 1; padding: 32px 32px; gap: 16px; overflow: auto; width: 100%; max-width: 1200px; align-self: center; box-sizing: border-box; },
        );
        ui.when_style(content, narrow, "padding: 20px 14px");
        ui.set_semantics(content, Semantics::new(Role::TabPanel));
        // Under every page, as the web app had it: what this is not, whose it is.
        // One line (wrapping only when narrow): a line of every page back.
        let footer = ui.add_box(
            main,
            // Opaque and after the page: an icon scrolled half out of the
            // page (paths are not cut at the edge) stays behind it.
            style! { display: flex; flex-direction: row; flex-wrap: wrap; justify-content: center; column-gap: 6px; padding: 6px 32px 8px; background: {widgets::color::BACKGROUND()}; },
        );
        ui.set_semantics(footer, Semantics::new(Role::Region).label(t("disclaimer.title")));
        let note = widgets::text(
            ui,
            footer,
            t("disclaimer.footer"),
            style! { font-size: 11px; color: {widgets::color::MUTED()}; text-align: center; white-space: normal; },
        );
        ui.set_semantics(note, Semantics::new(Role::StaticText).label(t("disclaimer.footer")));
        widgets::text(
            ui,
            footer,
            crate::i18n::tf(
                "disclaimer.copyright",
                &[("year", &copyright_years()), ("app", crate::pages::help::APP_NAME)],
            ),
            style! { font-size: 11px; color: {widgets::color::MUTED()}; white-space: nowrap; },
        );

        if compact {
            // (the right of the bar kept, empty, as wide as its left: the
            // window's name in the middle stays in the middle)
            for hidden in [status, bar_actions, footer] {
                ui.update_style(hidden, |s| s.display = threers::ui::Display::None);
            }
            ui.update_style(content, |s| {
                s.padding.top = 4.0;
                s.padding.bottom = 16.0;
                s.padding.left = 20.0;
                s.padding.right = 20.0;
            });
        }
        let mut shell = Shell {
            route,
            snapshot: Snapshot::default(),
            labels: labels::State::default(),
            dashboard: crate::pages::dashboard::State::default(),
            help: help::State::default(),
            whats_new: whats_new::State::new(),
            onboarding: onboarding::State::default(),
            chat: chat::State::default(),
            history: history::State::default(),
            search: search::State::default(),
            compare: compare::State::default(),
            calibration_run: calibration_run::State::default(),
            virtual_devices: virtual_devices::State::default(),
            focus_timer: focus_timer::State::default(),
            ssvep: ssvep::State::default(),
            label_entry: label_entry::State::default(),
            montage: montage::State::default(),
            previous: Route::Dashboard,
            app_requests: vec![],
            pending_scroll: vec![],
            history_reveal: false,
            app_info: AppInfo::default(),
            onboarding_needed: false,
            palette_asked: false,
            streamed_since: false,
            quitting: false,
            quit_card: None,
            paints: Default::default(),
            palette: None,
            settings: settings::State::default(),
            bar: [bar_left, bar_center, bar_actions],
            content,
            body: content,
            status,
            status_dot,
            status_text,
            banner,
            pending: Some(route),
            views: Default::default(),
            own_windows: false,
            compact,
            title_bar: bar,
            drawn: None,
            daemon,
        };
        shell.update(ui, input);
        shell
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    /// Asks the daemon whether first-run setup is needed and whether this
    /// version's What's new was seen: setup opens if needed, else What's new
    /// if unseen (only from the Dashboard).
    pub fn check_whats_new(&self) {
        self.send(onboarding::status_request());
        self.send(Request::Fetch(Fetch::WhatsNewSeen));
    }

    /// The app came back to the front: re-read what may have changed while
    /// it was away (permissions granted in System Settings).
    pub fn refocused(&self) {
        if self.route == Route::Settings {
            for r in self.settings.on_focus() {
                self.send(r);
            }
        }
    }

    /// Asks for `route`; it opens at the next [`update`](Self::update).
    /// Acts on a `neuroskill://` link: a browser extension asking to pair
    /// opens Settings → Extensions with its approval; others open a screen.
    pub fn open_link(&mut self, url: &str) {
        if let Some(pair) = crate::single::pair_request(url) {
            self.settings.extensions.pair = Some(pair);
            self.settings_msg(settings::Msg::Tab(settings::Tab::Extensions));
            self.navigate(Route::Settings);
            return;
        }
        self.navigate(crate::single::deep_link(url).unwrap_or(Route::Dashboard));
    }

    pub fn navigate(&mut self, route: Route) {
        match route {
            // Its one page is the window's.
            _ if self.compact => {}
            r if self.own_windows && SATELLITES.contains(&r) => self.app_requests.push(AppRequest::OpenWindow(r)),
            _ => self.pending = Some(route),
        }
    }

    /// Away from adding a label: back where it was asked for.
    fn leave_label(&mut self) {
        if self.compact {
            self.app_requests.push(AppRequest::CloseWindow(self.route));
        } else {
            self.navigate(self.previous);
        }
    }

    /// What the app knows, its bar drawn by it.
    pub fn set_info(&mut self, ui: &mut Ui, input: &mut Input<Shell>, info: AppInfo) {
        self.app_info = info;
        self.draw_bar(ui, input);
    }

    /// Something on the Settings page.
    pub fn settings_msg(&mut self, msg: settings::Msg) {
        let tab = self.settings.tab;
        for r in self.settings.update(msg) {
            self.send(r);
        }
        // Another tab may want something else polled.
        if self.settings.tab != tab && self.route == Route::Settings {
            self.send(Request::Need(self.needs()));
        }
        self.app_requests.append(&mut self.settings.app);
    }

    /// What the screen on show wants polled.
    pub fn needs(&self) -> crate::daemon::Needs {
        let n = self.route.needs();
        if self.route != Route::Settings {
            return n;
        }
        // The open tab's, and the page's own downloads.
        let s = self.settings.needs();
        crate::daemon::Needs {
            downloads: n.downloads || s.downloads,
            ..s
        }
    }

    /// Something on the Labels page.
    pub fn chat_msg(&mut self, msg: chat::Msg) {
        for r in self.chat.update(msg) {
            self.send(r);
        }
    }

    /// One of the daemon's events. Returns whether the screen changed.
    pub fn event(&mut self, ui: &mut Ui, input: &mut Input<Shell>, e: &skill_daemon_common::EventEnvelope) -> bool {
        // The daemon asks for these to be spoken (calibration cues); its own
        // voice speaks them, whichever screen is open.
        if e.r#type == "calibration-tts"
            && let Some(text) = e.payload["text"].as_str().filter(|t| !t.trim().is_empty())
        {
            self.send(Request::post("/v1/tts/speak", serde_json::json!({ "text": text })));
        }
        for r in self.calibration_run.event(e) {
            self.send(r);
        }
        self.ssvep.event(e);
        self.chat.event(e);
        self.history.event(e);
        self.update(ui, input)
    }

    /// Before a frame: the SSVEP stimulus at `now_ms` (unix ms), its targets'
    /// brightness set straight on their boxes (no rebuild). Returns whether
    /// the next frame is wanted too (a run is drawing).
    pub fn animate(&mut self, ui: &mut Ui, now_ms: f64) -> bool {
        // Back where it was scrolled before the window was built anew, once
        // laid out (its content has a height to scroll in).
        if !self.pending_scroll.is_empty() {
            let places = std::mem::take(&mut self.pending_scroll);
            let mut waiting = vec![];
            for (path, offset) in places {
                match node_at(ui, &path) {
                    Some(n) if ui.style(n).scroll && ui.scroll_extent(n).0 > 0.0 => ui.scroll_to(n, offset),
                    Some(n) if ui.style(n).scroll => waiting.push((path, offset)),
                    _ => {}
                }
            }
            self.pending_scroll = waiting;
            if !self.pending_scroll.is_empty() {
                return true;
            }
            // (where it was is where it stays: not where the tab would show)
            self.settings.reveal.set(None);
        }
        // An item to scroll to, once layout has put it somewhere.
        if let Some(n) = self.settings.reveal.get() {
            if ui.contains(n) && ui.rect(n).height <= 0.0 {
                return true;
            }
            self.settings.reveal.set(None);
            if ui.contains(n) {
                ui.scroll_into_view(n);
            }
        }
        // The recording shown in History, at the top (its detail under it).
        if self.history_reveal
            && self.route == Route::History
            && let Some(n) = expanded(ui, self.content)
        {
            if ui.rect(n).height <= 0.0 {
                return true;
            }
            self.history_reveal = false;
            // (its card whole: the row is the card's first line)
            let card = ui.parent(n).unwrap_or(n);
            ui.scroll_into_view_with(card, threers::ui::scrolling::ScrollStrategy::Top);
        }
        if self.route != Route::Ssvep {
            return false;
        }
        let targets = ssvep::targets(ui, self.body);
        let (levels, requests) = self.ssvep.frame(now_ms, targets.len());
        for r in requests {
            self.send(r);
        }
        for (i, node) in targets {
            let level = levels.get(i).copied().flatten();
            ui.update_style(node, |s| {
                s.background = level.map(|v| [v, v, v, 1.0]);
            });
        }
        self.ssvep.animating()
    }

    /// A file dropped on the window: an image goes with Chat's next message
    /// (Chat open). Returns whether it was taken.
    pub fn dropped(&mut self, ui: &mut Ui, input: &mut Input<Shell>, path: &std::path::Path) -> bool {
        if self.route != Route::Chat || !self.chat.attach(path) {
            return false;
        }
        self.update(ui, input);
        true
    }

    /// Help → Voice: the test line, spoken by the daemon's voice.
    /// Live's question about the recordings: asked in a new conversation in
    /// Ask, which it opens.
    pub fn ask_about_data(&mut self) {
        let question = std::mem::take(&mut self.dashboard.ask).trim().to_string();
        self.dashboard.related.clear();
        self.dashboard.related_at = None;
        if question.is_empty() {
            return;
        }
        self.chat_msg(chat::Msg::NewChat);
        self.chat.draft = question;
        self.chat_msg(chat::Msg::Send);
        self.navigate(Route::Chat);
    }

    /// Ask, a new conversation, `question` begun in its box (to finish and
    /// send): a recording's "Ask about this recording…".
    /// The recording at `path`, begun at `start` (unix seconds), open in
    /// History: its day chosen, it opened. From a window of its own, asked
    /// of the main window.
    pub fn show_in_history(&mut self, path: String, start: f64) {
        if self.compact {
            self.app_requests.push(AppRequest::ShowInHistory(path, start));
            return;
        }
        let day = chrono::DateTime::from_timestamp(start as i64, 0)
            .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string())
            .unwrap_or_default();
        self.perform(Action::History(history::Msg::Day(day)));
        self.perform(Action::History(history::Msg::Open(path)));
        self.history_reveal = true;
        self.navigate(Route::History);
    }

    pub fn draft_question(&mut self, question: String) {
        self.chat_msg(chat::Msg::NewChat);
        self.chat.keep_new = true;
        self.chat.draft = question;
        self.navigate(Route::Chat);
    }

    pub fn help_speak(&mut self) {
        let text = self.help.voice.trim().to_string();
        if !text.is_empty() {
            self.send(Request::post("/v1/tts/speak", serde_json::json!({ "text": text })));
        }
    }

    /// Asks the app (outside the window) for `r`.
    pub fn ask_app(&mut self, r: AppRequest) {
        self.app_requests.push(r);
    }

    /// What screens asked of the app since last time.
    pub fn take_app_requests(&mut self) -> Vec<AppRequest> {
        std::mem::take(&mut self.app_requests)
    }

    /// The daemon worker's queue, for a shell built anew (a language change).
    pub fn worker(&self) -> Option<Sender<Request>> {
        self.daemon.clone()
    }

    /// The montage screen: opened from another screen, closed back to it.
    pub fn montage_msg(&mut self, msg: montage::Msg) {
        if matches!(msg, montage::Msg::Open(_)) && self.route != Route::Montage {
            self.previous = self.route;
            self.navigate(Route::Montage);
        }
        let (requests, leave) = self.montage.update(msg);
        for r in requests {
            self.send(r);
        }
        if leave {
            self.leave_label();
        }
    }

    pub fn label_entry_msg(&mut self, msg: label_entry::Msg) {
        let (requests, leave) = self.label_entry.update(msg);
        for r in requests {
            self.send(r);
        }
        if leave {
            self.navigate(self.previous);
        }
    }

    /// The recording `csv`, of `at` (unix seconds), opened in History.
    fn open_recording(&mut self, csv: String, at: i64) {
        let day = chrono::DateTime::from_timestamp(at, 0)
            .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string())
            .unwrap_or_default();
        for r in self.history.update(history::Msg::Day(day)) {
            self.send(r);
        }
        for r in self.history.update(history::Msg::Open(csv)) {
            self.send(r);
        }
        self.navigate(Route::History);
    }

    pub fn search_msg(&mut self, msg: search::Msg) {
        // A result's recording, on its day in History.
        if let search::Msg::Open(csv, at) = msg {
            self.open_recording(csv, at);
            return;
        }
        for r in self.search.update(msg) {
            self.send(r);
        }
    }

    /// An event of a stream (a chat reply, an EEG search), and the page
    /// redrawn for it (tests: the app takes them in, then updates once).
    #[cfg(test)]
    pub fn streamed(&mut self, ui: &mut Ui, input: &mut Input<Shell>, s: &crate::daemon::Streamed) -> bool {
        self.take_streamed(s);
        self.update(ui, input)
    }

    /// An event of a stream, taken in, the page not redrawn: a stream may
    /// send thousands at once, and the window redraws once for all of them
    /// (see `streamed_since`).
    pub fn take_streamed(&mut self, s: &crate::daemon::Streamed) {
        for r in self.chat.streamed(s) {
            self.send(r);
        }
        for r in self.search.streamed(s) {
            self.send(r);
        }
        self.dashboard.streamed(s);
        self.streamed_since = true;
    }

    /// Whether stream events came since this was last asked (and so the page
    /// wants an update).
    pub fn take_streamed_since(&mut self) -> bool {
        std::mem::take(&mut self.streamed_since)
    }

    pub fn labels_msg(&mut self, msg: labels::Msg) {
        for r in self.labels.update(msg) {
            self.send(r);
        }
    }

    /// When the shell next wants an [`update`](Self::update) without an
    /// event (a debounced search).
    pub fn deadline(&self) -> Option<Instant> {
        let labels = (self.route == Route::Labels).then(|| self.labels.deadline()).flatten();
        // Find's words, a moment after typing pauses.
        let words = (self.route == Route::Search).then(|| self.search.deadline()).flatten();
        // The focus timer runs whatever screen is open (it speaks, labels).
        let timer = self.focus_timer.deadline(Instant::now());
        // Adding a label shows how long since it began: each second.
        let entry = (self.route == Route::Label).then(|| Instant::now() + std::time::Duration::from_secs(1));
        // The open Settings tab's own (a task's clock, a scan).
        let tab = (self.route == Route::Settings)
            .then(|| self.settings.deadline(Instant::now()))
            .flatten();
        // A 3D picture being drawn off this thread: soon, to put it up.
        let painting = crate::paint::busy().then(|| Instant::now() + std::time::Duration::from_millis(8));
        [labels, words, timer, entry, tab, painting].into_iter().flatten().min()
    }

    /// Opens a screen asked for, runs what fell due, and redraws the page if
    /// it changed. Returns whether anything did.
    pub fn update(&mut self, ui: &mut Ui, input: &mut Input<Shell>) -> bool {
        // (the 3D pictures drawn since, on their thread)
        let mut changed = crate::paint::apply(&self.paints, ui);
        // Quitting: the card over the window, its step as the engine's.
        if self.quitting {
            let step = skill_daemon::shutdown_step();
            if self.quit_card.is_none_or(|(n, was)| was != step || !ui.contains(n)) {
                if let Some((n, _)) = self.quit_card.take()
                    && ui.contains(n)
                {
                    ui.remove(n);
                }
                let root = ui.root();
                let card = widgets::mount(ui, input, self, root, vec![quit_card_el(step)]);
                self.quit_card = Some((card, step));
                changed = true;
            }
        }
        if std::mem::take(&mut self.palette_asked) {
            match self.palette.take().filter(|&p| ui.contains(p)) {
                Some(open) => ui.remove(open),
                None => self.palette = Some(crate::palette::open(ui, input, self)),
            }
            changed = true;
        }
        if let Some(route) = self.pending.take() {
            self.open(ui, input, route);
            changed = true;
        }
        for r in self.focus_timer.tick(Instant::now()) {
            self.send(r);
        }
        if self.route == Route::Labels {
            for r in self.labels.tick(Instant::now()) {
                self.send(r);
            }
        }
        if self.route == Route::Search {
            let asked = self.search.tick(Instant::now());
            changed |= !asked.is_empty();
            for r in asked {
                self.send(r);
            }
        }
        if self.route == Route::Settings {
            for r in self.settings.tick(Instant::now()) {
                self.send(r);
            }
        }
        self.render_page(ui, input) || changed
    }

    fn open(&mut self, ui: &mut Ui, input: &mut Input<Shell>, route: Route) {
        if self.route != route {
            // What the old page polled is stale for the new one.
            self.snapshot.downloads = None;
            self.snapshot.reads.clear();
            self.snapshot.action_error = None;
            if self.route == Route::Compare {
                self.compare.left();
            }
            if self.route == Route::History {
                self.history_reveal = false;
            }
        }
        // Opened from another screen, or the app started on it.
        if route == Route::Label && (self.route != Route::Label || self.label_entry.start_utc == 0) {
            self.previous = self.route;
            for r in self.label_entry.open(chrono::Utc::now().timestamp()) {
                self.send(r);
            }
        }
        self.route = route;
        self.draw_bar(ui, input);
        // (what is polled is the main window's to say)
        if !self.compact {
            self.send(Request::Need(self.needs()));
        }
        let mut reads = route.on_enter();
        if route == Route::Settings {
            reads.extend(self.settings.on_enter());
        }
        for r in reads {
            self.send(r);
        }
        ui.clear_children(self.content);
        self.body = pages::frame(route, ui, input, self, self.content);
        self.drawn = None;
    }

    /// A new answer from the daemon. Returns whether anything on screen changed.
    pub fn apply(&mut self, ui: &mut Ui, input: &mut Input<Shell>, snap: Snapshot) -> bool {
        let summary = connection_summary(&snap);
        let status_changed = summary != connection_summary(&self.snapshot);
        // The ⋯ menu's device line says Connect / Disconnect as it is now.
        let device = |s: &Snapshot| s.status.as_ref().map(|st| st.state.clone());
        let redraw_bar = device(&snap) != device(&self.snapshot);
        if status_changed {
            ui.set_style(self.status_dot, widgets::dot_style(summary.0));
            ui.set_text(self.status_text, summary.1.clone());
            ui.set_semantics(self.status, Semantics::new(Role::Status).label(summary.1).live());
            ui.clear_children(self.banner);
            let els = crate::pages::dashboard::engine_banner(&snap);
            if !els.is_empty() {
                let banner = self.banner;
                widgets::mount(ui, input, self, banner, els);
            }
        }
        self.labels.receive(&snap.fetched, snap.action_error.as_deref());
        for r in self.settings.receive(&snap.fetched, snap.action_error.as_deref()) {
            self.send(r);
        }
        self.app_requests.append(&mut self.settings.app);
        self.settings
            .clients
            .observe(snap.read(crate::daemon::polled::IROH_CLIENTS));
        self.dashboard.observe(snap.read(crate::daemon::polled::LATEST_BANDS));
        self.dashboard.observe_status(snap.status.as_ref());
        self.chat.observe(snap.read(crate::daemon::polled::LATEST_BANDS));
        // A hook's "Open session": that recording, on its day, in History.
        if let Some((csv, at)) = self.settings.hooks.found.take() {
            self.open_recording(csv, at);
        }
        self.settings
            .lsl
            .observe(snap.status.as_ref().map(|s| s.state.as_str()));
        self.onboarding.receive(&snap.fetched);
        self.montage.receive(&snap.fetched);
        self.search.receive(&snap.fetched, snap.action_error.as_deref());
        // (the last kind answered: the map of them all)
        for r in self.search.ask_map() {
            self.send(r);
        }
        self.calibration_run.receive(&snap.fetched);
        self.virtual_devices.receive(&snap.fetched);
        // (a mark's label saved, from Settings or its own window)
        crate::pages::settings::signal::receive(&snap.fetched);
        self.ssvep.receive(&snap.fetched, snap.action_error.as_deref());
        if self.label_entry.receive(&snap.fetched, snap.action_error.as_deref()) && self.route == Route::Label {
            self.leave_label();
        }
        for r in self.compare.receive(&snap.fetched, snap.action_error.as_deref()) {
            self.send(r);
        }
        for r in self.history.receive(&snap.fetched) {
            self.send(r);
        }
        for r in self.chat.receive(&snap.fetched) {
            self.send(r);
        }
        for f in &snap.fetched {
            // Setup first: it replaces What's new if that opened already.
            if let Fetched::Json {
                tag: onboarding::STATUS_TAG,
                value,
            } = f
                && onboarding::needed(value)
                && matches!(self.route, Route::Dashboard | Route::WhatsNew)
            {
                self.onboarding_needed = true;
                self.navigate(Route::Onboarding);
            }
            // This version's notes not seen yet: show them, as the Tauri app
            // opens its What's new window.
            if let Fetched::WhatsNewSeen(seen) = f
                && seen != whats_new::APP_VERSION
                && self.route == Route::Dashboard
                && !self.onboarding_needed
            {
                self.navigate(Route::WhatsNew);
            }
        }
        // What it answered is the pages' now: not kept twice.
        self.snapshot = Snapshot {
            fetched: vec![],
            ..snap
        };
        if redraw_bar {
            self.draw_bar(ui, input);
        }
        let page_changed = self.update(ui, input);
        status_changed || page_changed
    }

    /// Draws the current page's body; `false` when it already shows that.
    fn render_page(&mut self, ui: &mut Ui, input: &mut Input<Shell>) -> bool {
        let m = pages::model(self.route, self);
        // While a menu is open what it is of stays put: drawn once it closes.
        if self.drawn.as_ref() == Some(&m) || menu_open(ui) {
            return false;
        }
        // What has focus is built anew: it keeps it, and its caret.
        let focused = input
            .focused()
            .filter(|&f| ui.contains(f))
            .and_then(|f| self.place_of(ui, f));
        let typed = input.focused_text(ui, self);
        // Its targets' light is set straight on them: built anew.
        if matches!(m, pages::Model::Ssvep(_)) {
            ui.clear_children(self.body);
        }
        let opened = self.drawn.is_none();
        let mut focus = pages::render(ui, input, self, self.body, &m);
        // Ask is for typing in: its box is ready as it opens.
        if opened && self.route == Route::Chat {
            focus = focus.or_else(|| pages::chat::composer(ui, self.body));
        }
        // The frame's own buttons (none yet) are kept; the body's replaced.
        self.drawn = Some(m);
        if let Some(f) = focus {
            input.set_focus(ui, self, Some(f));
            // The caret at the end, ready to add to what is there.
            if let Some((_, text, _, _)) = input.focused_text(ui, self) {
                let n = text.chars().count();
                input.set_focused_text(ui, self, text, n, n);
            }
        } else if let Some(n) = focused.and_then(|place| self.at_place(ui, &place))
            && input.focused() != Some(n)
        {
            input.set_focus(ui, self, Some(n));
            if let (Some((_, was, anchor, caret)), Some((_, now, ..))) = (typed, input.focused_text(ui, self))
                && was == now
            {
                input.set_focused_text(ui, self, now, anchor, caret);
            }
        }
        true
    }

    /// Where the focus is on the page, and whether its ring shows: to put it
    /// back ([`Self::restore_focus`]) once the window is built anew (a new
    /// language, theme or accent).
    pub fn focus_place(&self, ui: &Ui, input: &Input<Shell>) -> Option<(Place, bool)> {
        let f = input.focused().filter(|&f| ui.contains(f))?;
        Some((self.place_of(ui, f)?, input.focus_visible()))
    }

    /// ⌘F / Ctrl+F: the page's search box (the first, as read) takes the
    /// focus. False where the page has none.
    pub fn focus_search(&mut self, ui: &mut Ui, input: &mut Input<Shell>) -> bool {
        let mut stack = vec![ui.root()];
        let mut found = None;
        while let Some(id) = stack.pop() {
            if ui.semantics(id).is_some_and(|s| s.role == Role::SearchBox && !s.hidden) {
                found = Some(id);
                break;
            }
            stack.extend(ui.children(id).iter().rev().copied());
        }
        let Some(n) = found else { return false };
        input.set_focus(ui, self, Some(n));
        input.show_focus();
        ui.scroll_into_view(n);
        true
    }

    /// The focus back where [`Self::focus_place`] found it, its ring too.
    pub fn restore_focus(&mut self, ui: &mut Ui, input: &mut Input<Shell>, (place, ring): (Place, bool)) {
        if let Some(n) = self.at_place(ui, &place) {
            input.set_focus(ui, self, Some(n));
            if ring {
                input.show_focus();
            }
        }
    }

    /// Where `node` is on the page (which child of which), and what it is to
    /// assistive technology.
    fn place_of(&self, ui: &Ui, node: NodeId) -> Option<Place> {
        let what = ui.semantics(node).map(|s| (s.role, s.label.clone()));
        let mut path = vec![];
        let mut at = node;
        while at != self.content {
            let parent = ui.parent(at)?;
            path.push(ui.children(parent).iter().position(|&c| c == at)?);
            at = parent;
        }
        path.reverse();
        Some((path, what))
    }

    /// What is at `place` now, if it is the same kind of thing.
    fn at_place(&self, ui: &Ui, (path, what): &Place) -> Option<NodeId> {
        let mut at = self.content;
        for &i in path {
            at = *ui.children(at).get(i)?;
        }
        (ui.semantics(at).map(|s| (s.role, s.label.clone())) == *what).then_some(at)
    }

    /// Draws the page again from what is known (its state was put there).
    pub fn redraw(&mut self, ui: &mut Ui, input: &mut Input<Shell>) {
        let route = self.route;
        ui.clear_children(self.content);
        self.body = pages::frame(route, ui, input, self, self.content);
        self.drawn = None;
        self.update(ui, input);
    }

    /// Opens the command palette, or closes it.
    pub fn toggle_palette(&mut self) {
        self.palette_asked = !self.compact;
    }

    /// Does what `action` says (a button's, a kit view's: see
    /// [`widgets::act`](crate::widgets::act)).
    pub fn perform(&mut self, action: Action) {
        match Some(action) {
            Some(Action::Daemon(r)) => self.send(r),
            Some(Action::Labels(m)) => self.labels_msg(m),
            // A link from Help (a reference, a project): the browser's.
            Some(Action::Help(help::Msg::Open(url))) => self.app_requests.push(AppRequest::Open(url)),
            Some(Action::Help(help::Msg::Speak)) => self.help_speak(),
            Some(Action::Help(m)) => self.help.update(m),
            Some(Action::Settings(m)) => self.settings_msg(m),
            Some(Action::Navigate(r)) => self.navigate(r),
            Some(Action::ToggleTheme) => {
                // The other one of what is shown, kept in the daemon.
                let mode = if color::is_light() { "dark" } else { "light" };
                self.send(Request::post("/v1/ui/theme", serde_json::json!({ "value": mode })));
                self.app_requests.push(AppRequest::Prefs(Prefs {
                    theme: Some(mode.into()),
                    ..Prefs::default()
                }));
            }
            Some(Action::Chat(m)) => self.chat_msg(m),
            Some(Action::Search(m)) => self.search_msg(m),
            Some(Action::LabelEntry(m)) => self.label_entry_msg(m),
            Some(Action::Montage(m)) => self.montage_msg(m),
            Some(Action::Ssvep(m)) => {
                for r in self.ssvep.update(m) {
                    self.send(r);
                }
            }
            Some(Action::FocusTimer(m)) => {
                for r in self.focus_timer.update(m, Instant::now()) {
                    self.send(r);
                }
            }
            Some(Action::VirtualDevices(m)) => {
                for r in self.virtual_devices.update(m) {
                    self.send(r);
                }
            }
            Some(Action::CalibrationRun(m)) => {
                for r in self.calibration_run.update(m) {
                    self.send(r);
                }
            }
            Some(Action::Compare(m)) => {
                for r in self.compare.update(m) {
                    self.send(r);
                }
            }
            Some(Action::History(m)) => {
                for r in self.history.update(m) {
                    self.send(r);
                }
            }
            Some(Action::Onboarding(m)) => {
                let (requests, finished) = self.onboarding.update(m);
                for r in requests {
                    self.send(r);
                }
                if finished {
                    self.onboarding_needed = false;
                    self.navigate(Route::Dashboard);
                }
            }
            Some(Action::WhatsNew(m)) => {
                for r in whats_new::update(&mut self.whats_new, &m) {
                    self.send(r);
                }
                if m == whats_new::Msg::GotIt {
                    // In its own window: that window closes; else back home.
                    if self.compact {
                        self.app_requests.push(AppRequest::CloseWindow(self.route));
                    } else {
                        self.navigate(Route::Dashboard);
                    }
                }
            }
            None => {}
        }
    }

    pub fn send(&self, request: Request) {
        if let Some(tx) = &self.daemon
            && tx.send(request).is_err()
        {
            log::warn!("the daemon worker has stopped");
        }
    }

    #[cfg(test)]
    pub fn content(&self) -> NodeId {
        self.content
    }

    /// The title bar for the screen open: what its switch shows chosen.
    fn draw_bar(&self, ui: &mut Ui, input: &mut Input<Shell>) {
        use crate::pages::settings::{Tab, icons};
        use threers::ui::view::segmented;
        if self.compact {
            // A window of its own: its name in the middle of the bar, as a
            // Mac window has it (and the page no heading of its own).
            let name = match self.route {
                Route::Label => t("window.title.label"),
                Route::FocusTimer => t("focusTimer.title"),
                r => r.title(),
            };
            let title = threers::ui::view::text(name.clone())
                .css("font-size: 13px; font-weight: 600")
                .semantics(Semantics::new(Role::Heading(1)).label(name));
            ui.clear_children(self.bar[1]);
            widgets::mount_row(ui, input, self, self.bar[1], vec![title]);
            return;
        }
        use crate::pages::settings::{Msg as S, appearance};
        // The theme: the system's, light or dark, the one in use ticked.
        let mode = appearance::mode(&self.app_info.theme);
        let themes = appearance::THEMES;
        let theme_icon = match themes[mode].0 {
            "light" => SUN_ICON,
            "dark" => MOON_ICON,
            _ => SYSTEM_ICON,
        };
        let left = vec![
            widgets::icon_button(TAG_ICON, &Route::Label.title(), Action::Navigate(Route::Label)),
            // One click, the next theme (system → light → dark): no menu.
            widgets::icon_button(
                theme_icon,
                &format!(
                    "{}: {} → {}",
                    t("appearance.theme"),
                    t(themes[mode].1),
                    t(themes[(mode + 1) % themes.len()].1)
                ),
                Action::Settings(S::Appearance(appearance::Msg::Theme(
                    themes[(mode + 1) % themes.len()].0,
                ))),
            ),
        ];
        let chosen = MAIN.iter().position(|&r| r == self.route);
        let center = vec![segmented(MAIN.map(Route::title), chosen, |s: &mut Shell, i| {
            s.navigate(MAIN[i]);
        })];
        let more: Vec<Route> = Route::ALL
            .into_iter()
            .filter(|r| !MAIN.contains(r) && *r != Route::Settings)
            .collect();
        let actions = vec![
            widgets::icon_button(
                icons::of(Tab::Settings),
                &Route::Settings.title(),
                Action::Navigate(Route::Settings),
            ),
            // ⋯: the command palette, the other screens (a submenu), then what
            // the tray's menu had — the device, updates, launch at login, Quit.
            more_menu(self, &more),
        ];
        for (slot, els) in self.bar.into_iter().zip([left, center, actions]) {
            ui.clear_children(slot);
            widgets::mount_row(ui, input, self, slot, els);
        }
    }
}

/// The ⋯ menu: short enough to show whole — the other screens in a
/// submenu, then sections for the device, updates and the app.
fn more_menu(shell: &Shell, more: &[Route]) -> widgets::El {
    use threers::ui::menu::MenuItem;
    let action = |id: String, label: String, shortcut: Option<String>, checked: bool| MenuItem::Action {
        id,
        label,
        shortcut,
        disabled: false,
        destructive: false,
        checked,
    };
    let mut items = vec![
        action(
            "palette".into(),
            t("cmdK.title"),
            Some(crate::palette::chord().into()),
            false,
        ),
        MenuItem::Submenu {
            label: t("app.more"),
            items: more
                .iter()
                .map(|r| MenuItem::action(format!("screen:{}", r.web_route()), r.title()))
                .collect(),
        },
        MenuItem::Separator,
    ];
    match shell.snapshot.status.as_ref().map(|s| s.state.as_str()) {
        Some("connected") => items.push(MenuItem::action(
            "control:/v1/control/cancel-session",
            t("common.disconnect"),
        )),
        Some("scanning") => items.push(MenuItem::action(
            "control:/v1/control/cancel-session",
            t("common.cancel"),
        )),
        Some(_) => items.push(MenuItem::action(
            "control:/v1/control/retry-connect",
            t("common.connect"),
        )),
        None => {}
    }
    items.push(match &shell.app_info.update_available {
        Some(v) => MenuItem::action("update-install", crate::i18n::tf("app.tray.installUpdate", &[("v", v)])),
        None => MenuItem::action("update-check", t("app.tray.check")),
    });
    let login = shell.app_info.autostart;
    items.push(action(
        format!("autostart:{}", !login),
        t("updates.autostart"),
        None,
        login,
    ));
    items.push(MenuItem::Separator);
    let quit = if cfg!(target_os = "macos") { "⌘Q" } else { "Ctrl+Q" };
    items.push(action("quit".into(), t("app.tray.quit"), Some(quit.into()), false));
    let label = t("app.more");
    // Drawn again when what it says changes.
    let id = format!("more:{items:?}");
    widgets::El::host(id, move |ui, input, _, node| {
        threers::ui::svg::add_icon(ui, node, threers::style! { width: 18px; height: 18px; }, MORE_ICON, 1.8);
        let items = items.clone();
        threers::ui::menu::popover_menu(
            input,
            node,
            move |_| items.clone(),
            |s: &mut Shell, _, id: &str| {
                if id == "palette" {
                    s.toggle_palette();
                } else if id == "quit" {
                    s.app_requests.push(AppRequest::Quit);
                } else if id == "update-check" {
                    s.app_requests.push(AppRequest::CheckUpdate);
                } else if id == "update-install" {
                    s.app_requests.push(AppRequest::InstallUpdate);
                } else if let Some(on) = id.strip_prefix("autostart:") {
                    s.app_requests.push(AppRequest::Autostart(on == "true"));
                } else if let Some(path) = id.strip_prefix("control:") {
                    s.send(Request::post(path, serde_json::json!({})));
                } else if let Some(r) = id.strip_prefix("screen:").and_then(Route::parse) {
                    s.navigate(r);
                }
            },
        );
    })
    .css("display: flex; align-items: center; padding: 5px 8px; border-radius: 7px; cursor: pointer")
    .foreground(threers::ui::environment::Token::SecondaryText)
    .hover("background: var(--hover)")
    .semantics(Semantics::new(Role::Button).label(label))
}

/// Whether a menu is open over the window.
fn menu_open(ui: &Ui) -> bool {
    fn within(ui: &Ui, n: NodeId, depth: usize) -> bool {
        ui.semantics(n).is_some_and(|s| s.role == Role::Menu)
            || depth > 0 && ui.children(n).iter().any(|&c| within(ui, c, depth - 1))
    }
    // After the title bar and the page, what floats over them.
    ui.children(ui.root()).iter().skip(2).any(|&n| within(ui, n, 2))
}

/// The screens that have windows of their own, beside the main one.
/// The open one of what opens under `at` (History's recording shown).
fn expanded(ui: &Ui, at: NodeId) -> Option<NodeId> {
    if ui.semantics(at).is_some_and(|s| s.expanded == Some(true)) {
        return Some(at);
    }
    ui.children(at).iter().find_map(|&c| expanded(ui, c))
}

pub const SATELLITES: [Route; 4] = [Route::Label, Route::FocusTimer, Route::Signal, Route::WhatsNew];

/// Each scrolled box's place (its child indices from the root) and how far
/// it is scrolled: to scroll back to in a window built anew.
pub fn scroll_places(ui: &Ui) -> Vec<(Vec<usize>, f32)> {
    let mut out = vec![];
    let mut stack = vec![(ui.root(), vec![])];
    while let Some((id, path)) = stack.pop() {
        if ui.style(id).scroll && ui.scroll_extent(id).2 > 0.0 {
            out.push((path.clone(), ui.scroll_extent(id).2));
        }
        for (i, &c) in ui.children(id).iter().enumerate() {
            let mut p: Vec<usize> = path.clone();
            p.push(i);
            stack.push((c, p));
        }
    }
    out
}

/// The node at `path` (child indices from the root), if the tree has one.
fn node_at(ui: &Ui, path: &[usize]) -> Option<NodeId> {
    path.iter()
        .try_fold(ui.root(), |at, &i| ui.children(at).get(i).copied())
}

/// The title bar's height.
pub const TITLE_BAR: f32 = 44.0;

/// See [`Shell::place_of`].
pub type Place = (Vec<usize>, Option<(Role, Option<String>)>);

/// The screens the title bar's switch goes between, as the web app's.
pub const MAIN: [Route; 4] = [Route::Dashboard, Route::Search, Route::Chat, Route::History];
const TAG_ICON: &str = r#"<path d="M20.59 13.41l-7.17 7.17a2 2 0 0 1-2.83 0L2 12V2h10l8.59 8.59a2 2 0 0 1 0 2.82z"/><line x1="7" y1="7" x2="7.01" y2="7"/>"#;
/// Half light, half dark.
const SYSTEM_ICON: &str =
    r#"<circle cx="12" cy="12" r="9"/><path d="M12 3v18M12 7l4.9-1.8M12 11l8-3M12 15l8.6-3.2M12 19l7.4-2.8"/>"#;
/// Light: a sun (the Appearance tab's half disc reads as "system").
const SUN_ICON: &str = r#"<circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/>"#;
const MOON_ICON: &str = r#"<path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z"/>"#;
const MORE_ICON: &str =
    r#"<circle cx="5" cy="12" r="1"/><circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/>"#;

/// The card over the window while the app quits: a spinner, what the engine
/// is doing, and that Cmd-Q again quits at once.
fn quit_card_el(step: Option<skill_daemon::ShutdownStep>) -> widgets::El {
    use skill_daemon::ShutdownStep::*;
    use threers::ui::view::{HorizontalAlignment, text, vstack};
    let doing = t(match step {
        None | Some(Requests) => "app.quit.requests",
        Some(Model) => "app.quit.model",
        Some(Recording) => "app.quit.recording",
        Some(Data) => "app.quit.data",
        Some(Done) => "app.quit.done",
    });
    let card = vstack(
        widgets::Space::S,
        [
            widgets::spinner_el(t("app.quit.title"), 22.0),
            text(t("app.quit.title")).css("font-size: 16px; font-weight: 700"),
            widgets::muted_el(doing),
            widgets::small_el(t("app.quit.again")),
        ],
    )
    .alignment(HorizontalAlignment::Center)
    .css("padding: 22px 28px; border-radius: 14px; min-width: 260px")
    .background(threers::ui::environment::Token::Surface)
    .semantics(
        threers::ui::Semantics::new(threers::ui::Role::Status)
            .label(t("app.quit.title"))
            .live(),
    );
    vstack(0.0, [card]).alignment(HorizontalAlignment::Center).css(
        "position: absolute; left: 0px; top: 0px; width: 100%; height: 100%; \
             justify-content: center; background: rgba(0,0,0,0.45)",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::Method;
    use crate::pages::tests::connected;
    use skill_daemon_common::{LabelEntry, LlmDownloadItem, LlmDownloadState};
    use std::sync::mpsc;
    use threers::ui::input::{Event, PointerButton};
    use threers::ui::{FixedWidthText, KeyModifiers};

    /// A shell with a channel standing in for the daemon worker.
    struct Harness {
        ui: Ui,
        input: Input<Shell>,
        shell: Shell,
        rx: mpsc::Receiver<Request>,
        /// The window's height: a long form needs a tall one to be clicked.
        height: f32,
    }

    impl Harness {
        fn new(route: Route) -> Self {
            Self::build(route, false)
        }

        /// A window of one screen (see [`SATELLITES`]).
        fn satellite(route: Route) -> Self {
            Self::build(route, true)
        }

        fn build(route: Route, satellite: bool) -> Self {
            crate::i18n::set_language("en");
            let (tx, rx) = mpsc::channel();
            let mut ui = Ui::new();
            let mut input = Input::new();
            let shell = if satellite {
                Shell::build_satellite(&mut ui, &mut input, route, Some(tx))
            } else {
                Shell::build(&mut ui, &mut input, route, Some(tx))
            };
            let mut h = Harness {
                ui,
                input,
                shell,
                rx,
                height: 720.0,
            };
            h.layout();
            h
        }

        fn layout(&mut self) {
            self.ui.layout(1100.0, self.height, &mut FixedWidthText(7.0));
        }

        /// What the shell sent since last asked.
        fn sent(&mut self) -> Vec<Request> {
            self.rx.try_iter().collect()
        }

        fn apply(&mut self, snap: Snapshot) -> bool {
            let changed = self.shell.apply(&mut self.ui, &mut self.input, snap);
            self.layout();
            changed
        }

        /// A press and release at the middle of `node`, then the update the host makes.
        fn click(&mut self, node: NodeId) {
            let r = self.ui.rect(node);
            let (x, y) = (r.x + r.width / 2.0, r.y + r.height / 2.0);
            let button = PointerButton::Primary;
            for e in [Event::PointerDown { x, y, button }, Event::PointerUp { x, y, button }] {
                self.input.dispatch(&mut self.ui, &mut self.shell, e);
            }
            self.shell.update(&mut self.ui, &mut self.input);
            self.layout();
        }

        /// A click `dx` points in from `node`'s left edge, midway down.
        fn click_in(&mut self, node: NodeId, dx: f32) {
            let r = self.ui.rect(node);
            let (x, y) = (r.x + dx, r.y + r.height / 2.0);
            let button = PointerButton::Primary;
            for e in [Event::PointerDown { x, y, button }, Event::PointerUp { x, y, button }] {
                self.input.dispatch(&mut self.ui, &mut self.shell, e);
            }
            self.shell.update(&mut self.ui, &mut self.input);
            self.layout();
        }

        fn type_text(&mut self, text: &str) {
            self.input.type_text(&mut self.ui, &mut self.shell, text);
            self.shell.update(&mut self.ui, &mut self.input);
            self.layout();
        }

        /// With `SKILL_I18N_SNAPSHOTS` set, the window as it is, painted to
        /// `skill-page-{name}.png` there (measured again in real fonts, not
        /// the tests' stand-in widths), as tall as `height`.
        fn paint(&mut self, name: &str) {
            let Ok(dir) = std::env::var("SKILL_I18N_SNAPSHOTS") else {
                return;
            };
            crate::widgets::use_app_font();
            let (w, ht) = (1100u32, self.height as u32);
            let mut overlay = threers::overlay::Overlay::new(w, ht);
            self.ui.invalidate_layout();
            self.ui
                .layout(w as f32, ht as f32, &mut threers::ui::OverlayPainter::new(&mut overlay));
            let png = threers::encode_png(w, ht, &crate::widgets::picture(&self.ui, w, ht));
            std::fs::write(format!("{dir}/skill-page-{name}.png"), png).unwrap();
            self.layout();
        }

        /// The text field named `name` (one line or more).
        fn find_field(&self, name: &str) -> threers::ui::a11y::AccessNode {
            self.ui
                .accessibility_tree()
                .into_iter()
                .find(|a| matches!(a.role, Role::TextArea | Role::TextBox) && a.name == name)
                .unwrap_or_else(|| panic!("no field {name:?}"))
        }

        /// The control a screen reader finds by `role` and `name`.
        fn find(&self, role: Role, name: &str) -> threers::ui::a11y::AccessNode {
            self.ui
                .accessibility_tree()
                .into_iter()
                .find(|a| a.role == role && a.name == name)
                .unwrap_or_else(|| panic!("no {role:?} {name:?}"))
        }

        fn page_text(&self) -> Vec<String> {
            fn walk(ui: &Ui, id: NodeId, out: &mut Vec<String>) {
                out.extend(ui.text_lines_of(id));
                for &c in ui.children(id) {
                    walk(ui, c, out);
                }
            }
            let mut out = vec![];
            walk(&self.ui, self.shell.content(), &mut out);
            out
        }
    }

    /// Help → Voice: a sample line, then Speak, sends it to the daemon's
    /// voice; an empty line sends nothing.
    #[test]
    fn helps_voice_test_speaks_the_line() {
        let mut h = Harness::new(Route::Help);
        h.sent();
        // The controls sit below the help text, past the harness's window:
        // what their actions do, rather than where they are.
        h.shell.help_speak();
        assert!(h.sent().is_empty(), "nothing to say yet");
        h.shell.help.update(help::Msg::Sample(1));
        assert_eq!(h.shell.help.voice, "Eyes Open");
        h.shell.help_speak();
        let sent = h.sent();
        assert!(
            sent.iter().any(|r| matches!(r, Request::Call { path, body, .. } if path == "/v1/tts/speak" && body["text"] == "Eyes Open")),
            "{sent:?}"
        );
    }

    #[test]
    fn every_page_builds_and_lays_out() {
        let mut h = Harness::new(Route::Dashboard);
        h.apply(connected());
        for r in Route::ALL {
            h.shell.navigate(r);
            h.shell.update(&mut h.ui, &mut h.input);
            h.layout();
            let text = h.page_text();
            let title = match r {
                Route::Labels => t("labels.title"),
                // As the web app's, no title over the chat: its list's.
                Route::Chat => t("chat.sidebar.chats"),
                _ => r.title(),
            };
            assert!(text.contains(&title), "{r:?}: {text:?}");
        }
    }

    #[test]
    fn the_title_bar_navigates_and_tells_the_worker() {
        let mut h = Harness::new(Route::Dashboard);
        h.sent();
        // The switch: Find.
        h.click(h.find(Role::Radio, &Route::Search.title()).id);
        assert_eq!(h.shell.route, Route::Search);
        assert_eq!(h.find(Role::Radio, &Route::Search.title()).checked, Some(true));
        // The gear: Settings.
        h.click(h.find(Role::Button, &Route::Settings.title()).id);
        assert_eq!(h.shell.route, Route::Settings);
        // The rest from the ⋯ menu: Downloads, and the worker told.
        h.sent();
        h.click(h.find(Role::Button, &t("app.more")).id);
        // (the other screens are in its submenu)
        h.click(h.find(Role::MenuItem, &t("app.more")).id);
        let item = h.find(Role::MenuItem, &Route::Downloads.title()).id;
        h.click(item);
        assert_eq!(h.shell.route, Route::Downloads);
        assert_eq!(h.sent(), [Request::Need(Route::Downloads.needs())]);
    }

    /// ⌘K: typed, Enter goes there; again closes it.
    #[test]
    fn the_command_palette_goes_to_screens_and_tabs() {
        let mut h = Harness::new(Route::Dashboard);
        let key = |h: &mut Harness, key: &str| {
            h.input.dispatch(
                &mut h.ui,
                &mut h.shell,
                Event::Key {
                    key: key.into(),
                    modifiers: KeyModifiers::default(),
                },
            );
            h.shell.update(&mut h.ui, &mut h.input);
            h.layout();
        };
        let toggle = |h: &mut Harness| {
            h.shell.toggle_palette();
            h.shell.update(&mut h.ui, &mut h.input);
            h.layout();
        };
        toggle(&mut h);
        let name = t("cmdK.title");
        h.find(Role::Dialog, &name);
        for c in Route::Compare.title().chars() {
            key(&mut h, &c.to_string());
        }
        key(&mut h, "Enter");
        assert_eq!(h.shell.route, Route::Compare);
        toggle(&mut h);
        toggle(&mut h);
        assert!(
            !h.ui
                .accessibility_tree()
                .iter()
                .any(|n| n.role == Role::Dialog && n.name == name)
        );
        // From the ⋯ menu too.
        h.click(h.find(Role::Button, &t("app.more")).id);
        // (its shortcut is shown beside it, not in its name)
        h.click(h.find(Role::MenuItem, &name).id);
        h.find(Role::Dialog, &name);
    }

    #[test]
    fn a_download_button_sends_its_action() {
        let mut h = Harness::new(Route::Downloads);
        let mut snap = connected();
        snap.downloads = Some(vec![LlmDownloadItem {
            filename: "qwen.gguf".into(),
            state: LlmDownloadState::Paused,
            ..LlmDownloadItem::default()
        }]);
        h.apply(snap);
        h.sent();
        let resume = h.find(Role::Button, &t("downloads.resume")).id;
        h.click(resume);
        assert_eq!(
            h.sent(),
            [Request::post(
                "/v1/llm/download/resume",
                serde_json::json!({ "filename": "qwen.gguf" })
            )]
        );
    }

    fn label(id: i64, text: &str) -> LabelEntry {
        LabelEntry {
            id,
            text: text.into(),
            context: Some(String::new()),
            eeg_start: 0,
            eeg_end: 60,
            created_at: 1_795_200_000.0,
            embedding_model: None,
        }
    }

    /// Typing into the search box filters the list, the box keeps focus as
    /// the list below is redrawn, and editing a label saves it.
    #[test]
    fn labels_search_and_edit_through_the_ui() {
        let mut h = Harness::new(Route::Labels);
        let mut snap = connected();
        snap.fetched = vec![Fetched::Labels(vec![
            label(1, "eyes closed"),
            label(2, "deep focus"),
            label(3, "focus music"),
        ])];
        h.apply(snap);
        assert!(h.page_text().contains(&"3 labels".to_string()));

        // The search box is the frame's: click it, type.
        let field = h.find(Role::SearchBox, &t("labels.searchPlaceholder")).id;
        h.click(field);
        h.type_text("focus");
        assert_eq!(h.shell.labels.query, "focus");
        assert!(h.page_text().contains(&"2 labels".to_string()), "{:?}", h.page_text());
        assert_eq!(h.input.focused(), Some(field), "the box keeps focus");

        // Edit the first match, change it, save with the button.
        h.sent();
        // The first match's menu, then its Edit.
        let more = h.find(Role::Button, &t("app.chat.more")).id;
        h.click(more);
        let edit = h.find(Role::MenuItem, &t("labels.edit")).id;
        h.click(edit);
        assert_eq!(h.shell.labels.editing, Some(2));
        h.type_text("!");
        assert_eq!(h.shell.labels.edit_text, "deep focus!");
        h.click(h.find(Role::Button, &t("labels.saveEdit")).id);
        let sent = h.sent();
        assert!(
            matches!(&sent[..], [Request::Call { method: Method::Put, path, body, .. }]
                if path == "/v1/labels/2" && body["text"] == "deep focus!"),
            "{sent:?}"
        );
        assert!(h.page_text().contains(&"deep focus!".to_string()));
    }

    /// As the Tauri app opens its What's new window: once per version, at
    /// launch, and only from the dashboard.
    #[test]
    fn find_focuses_the_pages_search_box() {
        for route in [Route::WhatsNew, Route::Help, Route::Labels] {
            let mut h = Harness::new(route);
            assert!(
                h.shell.focus_search(&mut h.ui, &mut h.input),
                "{route:?} has a search box"
            );
            let focused = h.input.focused().expect("focused");
            assert_eq!(
                h.ui.semantics(focused).map(|s| s.role),
                Some(Role::SearchBox),
                "{route:?}"
            );
        }
        // In its own window too.
        let mut h = Harness::satellite(Route::WhatsNew);
        assert!(h.shell.focus_search(&mut h.ui, &mut h.input));
        // A page without one: nothing happens.
        let mut h = Harness::new(Route::Dashboard);
        assert!(!h.shell.focus_search(&mut h.ui, &mut h.input));
    }

    #[test]
    fn whats_new_opens_for_an_unseen_version() {
        let seen = |v: &str| Snapshot {
            fetched: vec![Fetched::WhatsNewSeen(v.into())],
            ..connected()
        };
        let mut h = Harness::new(Route::Dashboard);
        h.apply(seen(crate::pages::whats_new::APP_VERSION));
        assert_eq!(h.shell.route, Route::Dashboard, "seen: stays");
        h.apply(seen("0.0.1"));
        assert_eq!(h.shell.route, Route::WhatsNew);

        // As the app runs it, in a window of its own: the main one stays put.
        let mut h = Harness::new(Route::Dashboard);
        h.shell.own_windows = true;
        h.apply(seen("0.0.1"));
        assert_eq!(h.shell.route, Route::Dashboard);
        assert_eq!(h.shell.take_app_requests(), [AppRequest::OpenWindow(Route::WhatsNew)]);

        let mut h = Harness::new(Route::Labels);
        h.apply(seen(""));
        assert_eq!(h.shell.route, Route::Labels, "not from another screen");

        // Got it records this version and goes back.
        let mut h = Harness::new(Route::WhatsNew);
        h.sent();
        h.click(h.find(Role::Button, &t("whatsNew.gotIt")).id);
        assert_eq!(h.shell.route, Route::Dashboard);
        assert!(h.sent().contains(&Request::post(
            whats_new::SEEN_PATH,
            serde_json::json!({ "value": whats_new::APP_VERSION })
        )));

        // In a window of its own, Got it records the version and closes it.
        let mut h = Harness::satellite(Route::WhatsNew);
        h.sent();
        h.click(h.find(Role::Button, &t("whatsNew.gotIt")).id);
        assert!(h.sent().contains(&Request::post(
            whats_new::SEEN_PATH,
            serde_json::json!({ "value": whats_new::APP_VERSION })
        )));
        assert_eq!(h.shell.take_app_requests(), [AppRequest::CloseWindow(Route::WhatsNew)]);
    }

    /// Settings → Updates is drawn with threers' SwiftUI-style views: its
    /// switch and its interval picker, clicked, do the app's actions (found
    /// as a screen reader finds them, by role and name).
    #[test]
    fn the_updates_page_from_kit_views_does_its_actions() {
        use crate::pages::settings::{Msg as S, Tab};
        let mut h = Harness::new(Route::Settings);
        h.height = 1600.0;
        // Not clicked: "automatically" is kept in the updater's own file
        // (a test's own: other tests, the stress test, may have changed it).
        let _ = crate::updater::set_automatic(true);
        h.shell.settings.updates.automatic = true;
        h.shell.settings_msg(S::Tab(Tab::Updates));
        h.apply(connected());
        let login = h.find(Role::Switch, &t("updates.autostart"));
        assert_eq!(login.checked, Some(false));
        h.click(login.id);
        assert_eq!(h.shell.take_app_requests(), [AppRequest::Autostart(true)]);

        h.sent();
        h.click(h.find(Role::Radio, &t("updates.interval4h")).id);
        let sent = h.sent();
        assert!(
            sent.iter()
                .any(|r| matches!(r, Request::Call { body, .. } if body["value"] == 14400)),
            "{sent:?}"
        );
        assert_eq!(
            h.find(Role::Radio, &t("updates.interval4h")).checked,
            Some(true),
            "drawn again, chosen"
        );
    }

    /// Settings → Sleep, drawn with kit views: a preset card chosen by a
    /// click is saved and shown chosen; a time stepped makes it custom.
    /// With `SKILL_I18N_SNAPSHOTS`, painted there.
    #[test]
    fn the_sleep_page_from_kit_views_chooses_and_steps() {
        use crate::pages::settings::{Msg as S, Tab, sleep};
        let mut h = Harness::new(Route::Settings);
        h.height = 1200.0;
        h.shell.settings_msg(S::Tab(Tab::Sleep));
        h.apply(Snapshot {
            fetched: vec![Fetched::Json {
                tag: sleep::TAG,
                value: serde_json::json!({ "bedtime": "23:00", "wake_time": "07:00", "preset": "default" }),
            }],
            ..connected()
        });
        let owl = t("sleepSettings.presetNightOwl");
        assert_eq!(h.find(Role::Radio, &owl).checked, Some(false));
        h.sent();
        h.click(h.find(Role::Radio, &owl).id);
        let sent = h.sent();
        assert!(
            sent.iter().any(|r| matches!(r, Request::Call { path, body, .. }
                if path == sleep::PATH && body["preset"] == "night_owl" && body["bedtime"] == "01:00")),
            "{sent:?}"
        );
        assert_eq!(h.find(Role::Radio, &owl).checked, Some(true), "drawn again, chosen");

        // The first stepper is bedtime's: a quarter of an hour on.
        h.click(h.find(Role::Button, &t("app.step.increase")).id);
        let sent = h.sent();
        assert!(
            sent.iter().any(|r| matches!(r, Request::Call { body, .. }
                if body["bedtime"] == "01:15" && body["preset"] == "custom")),
            "{sent:?}"
        );
        assert!(h.page_text().iter().any(|l| l.contains("01:15")), "the new time shown");

        h.paint("sleep");
    }

    /// Settings → Appearance from kit views: an accent swatch and a theme,
    /// clicked, are saved to the daemon and handed to the app at once.
    /// A new theme or language builds the window anew: what had the focus
    /// (the accent's swatch, by keyboard) has it again, its ring too.
    #[test]
    fn the_focus_is_kept_through_a_rebuild() {
        use crate::pages::settings::{Msg as S, Tab};
        let mut h = Harness::new(Route::Settings);
        h.height = 1600.0;
        h.shell.settings_msg(S::Tab(Tab::Appearance));
        h.apply(connected());
        let swatch = h.find(Role::Radio, &t("app.accent.teal")).id;
        h.input.set_focus(&mut h.ui, &mut h.shell, Some(swatch));
        h.input.show_focus();
        let place = h.shell.focus_place(&h.ui, &h.input).expect("a place");
        // (as `App::apply_prefs` does)
        let (tx, _rx) = mpsc::channel();
        h.ui = Ui::new();
        h.input = Input::new();
        h.shell = Shell::build(&mut h.ui, &mut h.input, Route::Settings, Some(tx));
        h.shell.settings_msg(S::Tab(Tab::Appearance));
        h.apply(connected());
        h.shell.restore_focus(&mut h.ui, &mut h.input, place);
        let f = h.input.focused().expect("focused again");
        assert_eq!(
            h.ui.semantics(f).and_then(|s| s.label.clone()),
            Some(t("app.accent.teal"))
        );
        assert!(h.input.focus_visible(), "its ring shows");
    }

    /// Built anew (a new accent), the window is scrolled where it was.
    #[test]
    fn the_scroll_is_kept_through_a_rebuild() {
        use crate::pages::settings::{Msg as S, Tab};
        let mut h = Harness::new(Route::Settings);
        h.height = 400.0;
        h.shell.settings_msg(S::Tab(Tab::Appearance));
        h.apply(connected());
        let scroller = scroll_places(&h.ui);
        assert!(scroller.is_empty(), "not scrolled yet");
        // Scroll the page's box down.
        let boxed = {
            let mut stack = vec![h.ui.root()];
            let mut found = None;
            while let Some(n) = stack.pop() {
                if h.ui.style(n).scroll && h.ui.scroll_extent(n).0 > h.ui.scroll_extent(n).1 + 100.0 {
                    found = Some(n);
                }
                stack.extend_from_slice(h.ui.children(n));
            }
            found.expect("a box that scrolls")
        };
        h.ui.scroll_to(boxed, 120.0);
        h.layout();
        let places = scroll_places(&h.ui);
        assert_eq!(places.len(), 1, "{places:?}");
        // (as `App::apply_prefs` does)
        let (tx, _rx) = mpsc::channel();
        h.ui = Ui::new();
        h.input = Input::new();
        h.shell = Shell::build(&mut h.ui, &mut h.input, Route::Settings, Some(tx));
        h.shell.settings_msg(S::Tab(Tab::Appearance));
        h.apply(connected());
        h.shell.pending_scroll = places.clone();
        h.shell.animate(&mut h.ui, 0.0);
        h.layout();
        h.shell.animate(&mut h.ui, 0.0);
        h.layout();
        assert_eq!(scroll_places(&h.ui), places);
    }

    #[test]
    fn the_appearance_page_from_kit_views_saves_choices() {
        use crate::pages::settings::{Msg as S, Tab};
        let mut h = Harness::new(Route::Settings);
        h.height = 1600.0;
        h.shell.settings_msg(S::Tab(Tab::Appearance));
        h.apply(connected());
        h.sent();
        h.click(h.find(Role::Radio, &t("app.accent.teal")).id);
        h.click(h.find(Role::Radio, &t("appearance.themeLight")).id);
        let paths: Vec<String> = h
            .sent()
            .into_iter()
            .filter_map(|r| match r {
                Request::Call { path, .. } => Some(path),
                _ => None,
            })
            .collect();
        assert_eq!(paths, ["/v1/ui/accent-color", "/v1/ui/theme"]);
        let prefs = h.shell.take_app_requests();
        assert!(
            prefs
                .iter()
                .any(|r| matches!(r, AppRequest::Prefs(p) if p.accent.as_deref() == Some("teal")))
        );
        assert!(
            prefs
                .iter()
                .any(|r| matches!(r, AppRequest::Prefs(p) if p.theme.as_deref() == Some("light")))
        );
    }

    /// Settings → Goals, Screenshots and Extensions from kit views, with
    /// data: a goal stepped and chosen, a capture setting changed then
    /// applied, an extension installed — each sent as the daemon reads it.
    #[test]
    fn goals_screenshots_and_extensions_from_kit_views_do_their_actions() {
        use crate::pages::settings::{Msg as S, Tab, goals, screenshots};
        let json = |tag: &'static str, value: serde_json::Value| Fetched::Json { tag, value };
        let calls = |sent: Vec<Request>| -> Vec<String> {
            sent.into_iter()
                .filter_map(|r| match r {
                    Request::Call { path, .. } => Some(path),
                    _ => None,
                })
                .collect()
        };

        let mut h = Harness::new(Route::Settings);
        h.height = 2000.0;
        h.shell.settings_msg(S::Tab(Tab::Goals));
        let days: Vec<_> = (1..=30)
            .map(|d| serde_json::json!({ "day": format!("2026-11-{d:02}"), "minutes": ((d * 37) % 110) as f64 }))
            .collect();
        h.apply(Snapshot {
            fetched: vec![
                json("settings.goals.goal", serde_json::json!({ "value": 60 })),
                json("settings.goals.history", serde_json::json!(days)),
                json(
                    goals::DND,
                    serde_json::json!({ "enabled": true, "focus_threshold": 60, "duration_secs": 300 }),
                ),
            ],
            ..connected()
        });
        h.sent();
        h.click(h.find(Role::Button, &t("app.step.increase")).id);
        assert!(calls(h.sent()).contains(&goals::GOAL_PATH.to_string()));
        assert_eq!(h.shell.settings.goals.goal, Some(65), "stepped by five");
        h.paint("goals");

        h.shell.settings_msg(S::Tab(Tab::Screenshots));
        h.apply(Snapshot {
            fetched: vec![json(
                screenshots::TAG,
                serde_json::json!({ "enabled": true, "interval_secs": 5, "image_size": 768, "quality": 60,
                    "embed_backend": "rlx", "ocr_engine": "ocrs" }),
            )],
            ..connected()
        });
        let apply = t("common.apply");
        assert!(!h.find(Role::Button, &apply).focusable, "nothing to apply yet");
        h.click(h.find(Role::Button, &t("app.step.increase")).id);
        h.sent();
        h.click(h.find(Role::Button, &apply).id);
        assert_eq!(calls(h.sent()), [screenshots::PATH.to_string()]);
        h.paint("screenshots");

        h.shell.settings_msg(S::Tab(Tab::Extensions));
        h.apply(Snapshot {
            fetched: vec![json(
                "extensions",
                serde_json::json!({ "vscode_forks": [{ "id": "cursor", "name": "Cursor", "available": true, "installed": false }],
                    "chrome": true }),
            )],
            ..connected()
        });
        h.sent();
        h.click(h.find(Role::Button, &t("extensions.install")).id);
        assert_eq!(calls(h.sent()), ["/v1/extensions/install".to_string()]);
        h.paint("extensions");
    }

    /// Settings → API Tokens from kit views: a name typed into its field
    /// (which keeps its focus as the page updates), Enter creates the token
    /// with that name.
    #[test]
    fn a_token_is_named_in_a_kit_field_and_created_with_enter() {
        use crate::pages::settings::{Msg as S, Tab};
        let mut h = Harness::new(Route::Settings);
        h.height = 1400.0;
        h.shell.settings_msg(S::Tab(Tab::Tokens));
        h.apply(connected());
        let field = h.find_field(&t("tokens.namePlaceholder")).id;
        h.click(field);
        h.type_text("c");
        h.type_text("i");
        assert_eq!(
            h.shell.settings.tokens.name, "ci",
            "both letters, the field still focused"
        );
        h.sent();
        h.input.dispatch(
            &mut h.ui,
            &mut h.shell,
            Event::Key {
                key: "Enter".into(),
                modifiers: KeyModifiers::default(),
            },
        );
        h.shell.update(&mut h.ui, &mut h.input);
        let sent = h.sent();
        assert!(
            sent.iter()
                .any(|r| matches!(r, Request::Call { body, .. } if body["name"] == "ci")),
            "{sent:?}"
        );
        h.paint("tokens");
    }

    /// What the daemon polls redraws the tab, but neither scrolls it back
    /// nor takes the caret; another tab starts at its top, its item in view.
    #[test]
    fn a_poll_keeps_the_place_and_the_caret() {
        use crate::daemon::polled::LAST_INPUT;
        use crate::pages::settings::{Msg as S, Tab};
        let mut h = Harness::new(Route::Settings);
        h.height = 500.0;
        h.shell.settings_msg(S::Tab(Tab::Settings));
        h.apply(connected());
        h.shell.animate(&mut h.ui, 0.0);
        h.layout();
        let side = h.ui.children(h.ui.parent(h.shell.body).unwrap())[0];
        assert!(h.ui.style(side).scroll_top > 0.0, "the chosen tab is in view");
        let field = h.find_field("8375").id;
        h.ui.scroll_into_view(field);
        h.layout();
        h.click(h.find_field("8375").id);
        h.type_text("90");
        let at = h.ui.style(h.shell.body).scroll_top;
        assert!(at > 0.0);
        for n in 1..3 {
            let mut snap = connected();
            snap.reads.insert(LAST_INPUT, serde_json::json!({ "keyboard": n }));
            snap.fetched = vec![Fetched::Json {
                tag: "/v1/settings/hf-endpoint",
                value: serde_json::json!({ "value": format!("https://{n}") }),
            }];
            h.shell.settings.general.ws_host = format!("127.0.0.{n}");
            assert!(h.apply(snap), "redrawn");
        }
        assert_eq!(h.ui.style(h.shell.body).scroll_top, at, "where it was");
        h.type_text("1");
        assert!(
            h.shell.settings.general.port.ends_with("901"),
            "{}",
            h.shell.settings.general.port
        );
        h.shell.settings_msg(S::Tab(Tab::Tools));
        h.shell.update(&mut h.ui, &mut h.input);
        assert_eq!(h.ui.style(h.shell.body).scroll_top, 0.0, "another tab, at its top");
    }

    /// Settings → General: the API port typed in its field, letter after
    /// letter, while Save appears beside it.
    #[test]
    fn the_api_port_is_typed_in_full() {
        use crate::pages::settings::{Msg as S, Tab};
        let mut h = Harness::new(Route::Settings);
        h.height = 3000.0;
        h.shell.settings_msg(S::Tab(Tab::Settings));
        h.apply(connected());
        let field = h.find_field("8375").id;
        h.click(field);
        for c in ["9", "1", "0"] {
            h.type_text(c);
        }
        assert!(
            h.shell.settings.general.port.ends_with("910"),
            "{:?}",
            h.shell.settings.general.port
        );
    }

    /// With the engine unreachable, every page says so and why, above it;
    /// back again, the note goes.
    #[test]
    fn an_unreachable_engine_is_explained_above_the_page() {
        let mut h = Harness::new(Route::History);
        let banner = |h: &Harness| {
            let name = t("daemon.connection");
            let tree = h.ui.accessibility_tree();
            tree.iter().any(|a| a.role == Role::Status && a.name == name)
        };
        assert!(!banner(&h), "nothing while connecting");
        h.apply(Snapshot {
            connection: crate::daemon::Connection::Unreachable("connection refused".into()),
            ..Snapshot::default()
        });
        assert!(banner(&h));
        let words: Vec<String> = h.ui.accessibility_tree().into_iter().map(|a| a.name).collect();
        assert!(words.contains(&t("app.error.offline")), "the reason: {words:?}");
        h.paint("engine-unreachable");
        h.apply(connected());
        assert!(!banner(&h), "gone once it answers");
    }

    /// History: the streak over a month of days, those recorded lit and
    /// chosen with a click.
    #[test]
    fn history_shows_its_streak_and_a_month_to_choose_from() {
        let mut h = Harness::new(Route::History);
        h.height = 900.0;
        let today = chrono::Local::now().date_naive();
        let day = |back: i64| (today - chrono::Duration::days(back)).format("%Y-%m-%d").to_string();
        let days: Vec<serde_json::Value> = [0, 1, 2, 5]
            .map(|b| serde_json::json!({ "key": day(b), "start_utc": 0, "end_utc": 0 }))
            .into();
        h.apply(Snapshot {
            fetched: vec![
                Fetched::Json { tag: "history.days", value: serde_json::Value::Array(days) },
                Fetched::Json {
                    tag: "history.stats",
                    value: serde_json::json!({ "total_sessions": 6, "total_secs": 19800, "this_week_secs": 7200, "last_week_secs": 0 }),
                },
            ],
            ..connected()
        });
        let text = h.page_text();
        let streak = crate::i18n::tf("history.streakDays", &[("n", "3")]);
        assert!(text.contains(&streak), "{text:?}");
        let label = |k: &str| {
            chrono::NaiveDate::parse_from_str(k, "%Y-%m-%d")
                .map(crate::format::day)
                .unwrap()
        };
        // The newest day is chosen at first; another, a click away.
        assert_eq!(h.find(Role::Button, &label(&day(0))).selected, Some(true));
        h.sent();
        // On the 1st, yesterday is a month back.
        if chrono::Datelike::day(&today) == 1 {
            h.click(h.find(Role::Button, &crate::i18n::t("app.history.prevMonth")).id);
        }
        h.click(h.find(Role::Button, &label(&day(1))).id);
        assert!(h.sent().iter().any(|r| format!("{r:?}").contains(&day(1))));
        h.paint("history");
    }

    /// A poll changes a row in place: its menu, open, stays so, and does what
    /// it is of now.
    #[test]
    fn a_rows_menu_stays_open_and_follows_its_row() {
        let mut h = Harness::new(Route::History);
        let day = |paths: &[&str]| {
            let mut snap = connected();
            let days = Fetched::Json {
                tag: "history.days",
                value: serde_json::json!([{ "key": "2026-11-24", "start_utc": 0, "end_utc": 9 }]),
            };
            let rows = Fetched::Json {
                tag: "history.day",
                value: serde_json::json!(
                    paths
                        .iter()
                        .map(|p| serde_json::json!({ "csv_path": p, "session_start_utc": 1, "session_end_utc": 2 }))
                        .collect::<Vec<_>>()
                ),
            };
            snap.fetched = vec![days, rows];
            snap
        };
        h.height = 1400.0;
        h.apply(day(&["a.csv", "b.csv"]));
        let more = t("app.chat.more");
        let button = h.find(Role::Button, &more).id;
        h.click(button);
        let delete = t("history.delete");
        assert!(h.ui.accessibility_tree().iter().any(|n| n.name == delete), "open");
        h.apply(day(&["b.csv"]));
        assert!(h.ui.contains(button), "its button is kept");
        // Chosen: of the row it was opened on; then the page catches up.
        let item =
            h.ui.accessibility_tree()
                .into_iter()
                .find(|n| n.name == delete)
                .unwrap();
        h.click(item.id);
        h.shell.update(&mut h.ui, &mut h.input);
        h.layout();
        assert!(!h.ui.contains(button) || !menu_open(&h.ui));
        assert!(format!("{:?}", h.shell.history).contains("confirm_delete: Some(\"a.csv\")"));
        // The row there now is b's, and its menu is b's.
        h.shell.perform(Action::History(history::Msg::CancelDelete));
        h.shell.update(&mut h.ui, &mut h.input);
        h.layout();
        h.click(h.find(Role::Button, &more).id);
        let item =
            h.ui.accessibility_tree()
                .into_iter()
                .find(|n| n.name == delete)
                .unwrap();
        h.click(item.id);
        assert!(format!("{:?}", h.shell.history).contains("confirm_delete: Some(\"b.csv\")"));
    }

    /// History's "side by side with…" waits for the choice in Compare only
    /// while Compare is open: a choice made there another time compares.
    #[test]
    fn leaving_compare_forgets_a_side_by_side_choice() {
        let mut h = Harness::new(Route::Compare);
        h.shell.compare.side_by_side_next();
        h.shell.update(&mut h.ui, &mut h.input);
        assert!(h.shell.compare.side_by_side, "kept while Compare is open");
        h.shell.navigate(Route::Dashboard);
        h.shell.update(&mut h.ui, &mut h.input);
        assert!(!h.shell.compare.side_by_side, "forgotten on leaving");
    }

    /// Raw Signal's recording shown in History: its day chosen, it opened.
    #[test]
    fn a_recording_is_shown_in_history() {
        let mut h = Harness::new(Route::Signal);
        let start = 1_764_000_000.0;
        h.shell.show_in_history("a.csv".into(), start);
        h.shell.update(&mut h.ui, &mut h.input);
        assert_eq!(h.shell.route, Route::History);
        assert_eq!(h.shell.history.open.as_deref(), Some("a.csv"));
        let day = chrono::DateTime::from_timestamp(start as i64, 0)
            .unwrap()
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d")
            .to_string();
        assert_eq!(h.shell.history.day.as_deref(), Some(day.as_str()));
        // Its day's rows in, it well down among them: scrolled to, at the top.
        let mut snap = connected();
        let rows: Vec<_> = (0..20)
            .map(|i| {
                if i == 8 {
                    "a.csv".to_string()
                } else {
                    format!("{i}.csv")
                }
            })
            .map(|p| serde_json::json!({ "csv_path": p, "session_start_utc": 1, "session_end_utc": 2 }))
            .collect();
        snap.fetched = vec![
            Fetched::Json {
                tag: "history.days",
                value: serde_json::json!([{ "key": day, "start_utc": 0, "end_utc": 9 }]),
            },
            Fetched::Json {
                tag: "history.day",
                value: serde_json::json!(rows),
            },
        ];
        h.apply(snap);
        assert_eq!(h.ui.style(h.shell.body).scroll_top, 0.0);
        while h.shell.animate(&mut h.ui, 0.0) {
            h.layout();
        }
        h.layout();
        let open = expanded(&h.ui, h.shell.content).expect("its row open");
        assert!(h.ui.style(h.shell.body).scroll_top > 0.0, "scrolled to");
        let (row, view) = (h.ui.rect(open), h.ui.rect(h.shell.body));
        assert!(
            row.y >= view.y - 1.0 && row.y < view.y + 40.0,
            "at the top: {row:?} in {view:?}"
        );
    }

    /// A question typed on Live is asked in a new conversation in Ask.
    #[test]
    fn a_question_on_live_is_asked_in_ask() {
        let mut h = Harness::new(Route::Dashboard);
        h.apply(connected());
        h.shell.dashboard.ask = "  When was I most focused?  ".into();
        h.shell.ask_about_data();
        // (Ask opens with the next frame)
        assert_eq!(h.shell.pending, Some(Route::Chat));
        assert!(h.shell.dashboard.ask.is_empty());
        // (the question, then its answer on its way)
        let asked = h.shell.chat.messages.first().expect("asked");
        assert_eq!(
            (asked.role.as_str(), asked.content.as_str()),
            ("user", "When was I most focused?")
        );
    }

    /// Stopped on a mistake last time: Live says so, the report to show,
    /// and Close asks the app to put it away.
    #[test]
    fn live_says_when_the_app_crashed_last_time() {
        let mut h = Harness::new(Route::Dashboard);
        h.shell.app_info.crashed = Some("/tmp/report.txt".into());
        h.apply(connected());
        h.find(Role::Region, &t("app.crash.title"));
        h.find(Role::Button, &t("app.crash.show"));
        h.click(h.find(Role::Button, &t("common.close")).id);
        assert_eq!(h.shell.take_app_requests(), [AppRequest::DismissCrash]);
    }

    /// Another NeuroSkill's engine on the address: Live says so, and the
    /// button asks the app to take over from it.
    #[test]
    fn live_says_when_the_engine_is_another_apps() {
        let mut h = Harness::new(Route::Dashboard);
        h.shell.app_info.foreign_engine = Some("0.0.9".into());
        h.apply(connected());
        h.find(Role::Region, &t("app.engine.foreignTitle"));
        assert!(h.page_text().iter().any(|l| l.contains("0.0.9")), "{:?}", h.page_text());
        h.click(h.find(Role::Button, &t("app.engine.takeOver")).id);
        assert_eq!(h.shell.take_app_requests(), [AppRequest::TakeOverEngine]);
    }

    /// Live: the headset's column, its photo among it.
    #[test]
    fn live_says_what_is_happening_now_and_what_to_do() {
        let mut h = Harness::new(Route::Dashboard);
        h.height = 900.0;
        h.apply(connected());
        // One status at the top, the one thing to do, and the electrodes on a head.
        let now = h.find(Role::Region, &t("app.now.recording"));
        assert!(h.ui.rect(now.id).width > 0.0);
        h.find(Role::Button, &t("app.now.stop"));
        assert!(
            h.page_text().iter().any(|l| l.starts_with("Muse S")),
            "{:?}",
            h.page_text()
        );
        // (the head in 3D, its electrodes on it)
        h.find(Role::Image, &t("electrode.title"));
        h.paint("live");
    }

    /// SSVEP with no EEG streaming: Start is off and says why; a start the
    /// daemon refuses anyway shows its words, not the route's.
    #[test]
    fn ssvep_without_a_device_says_why_it_cannot_start() {
        let mut h = Harness::new(Route::Ssvep);
        let mut snap = connected();
        snap.status.as_mut().unwrap().state = "disconnected".into();
        snap.fetched = vec![Fetched::Json {
            tag: "ssvep.layouts",
            value: serde_json::json!({ "layouts": [
                { "id": "yes-no", "name": "Yes / No", "paradigm": "ssvep", "pages": [{ "targets": [] }] },
            ]}),
        }];
        h.apply(snap.clone());
        assert!(h.page_text().iter().any(|l| l.contains(&t("ssvep.noDevice"))));
        assert_eq!(h.find(Role::Button, &t("ssvep.start")).disabled, true);
        h.apply(Snapshot {
            action_error: Some("/v1/ssvep/start: no EEG device is streaming: connect one first".into()),
            fetched: vec![],
            ..snap
        });
        let text = h.page_text();
        assert!(
            text.iter().any(|l| l.starts_with("no EEG device is streaming")),
            "{text:?}"
        );
        assert!(
            !text.iter().any(|l| l.contains("/v1/ssvep")),
            "no route in what the user reads"
        );
    }

    /// SSVEP: the waveform picker shows the chosen layout's own (cVEP
    /// square), a sine chosen goes with the run when it starts.
    #[test]
    fn an_ssvep_run_starts_with_the_waveform_chosen() {
        let mut h = Harness::new(Route::Ssvep);
        h.height = 900.0;
        let target = |l: &str| serde_json::json!({ "label": l });
        h.apply(Snapshot {
            fetched: vec![Fetched::Json {
                tag: "ssvep.layouts",
                value: serde_json::json!({ "layouts": [
                    { "id": "yes-no", "name": "Yes / No", "paradigm": "ssvep", "pages": [{ "targets": [target("Yes"), target("No")] }] },
                    { "id": "cvep-yes-no", "name": "Yes / No (cVEP)", "paradigm": "cvep", "pages": [{ "targets": [target("Yes"), target("No")] }] },
                ]}),
            }],
            ..connected()
        });
        let (sine, square) = (t("app.ssvep.sine"), t("app.ssvep.square"));
        assert_eq!(h.find(Role::Radio, &sine).checked, Some(true), "SSVEP's own: sine");
        h.click(h.find(Role::Radio, "Yes / No (cVEP)").id);
        assert_eq!(h.find(Role::Radio, &square).checked, Some(true), "cVEP's own: square");
        h.click(h.find(Role::Radio, &sine).id);
        assert_eq!(h.find(Role::Radio, &sine).checked, Some(true));
        h.sent();
        h.click(h.find(Role::Button, &t("ssvep.start")).id);
        let sent = h.sent();
        assert!(
            sent.iter().any(|r| matches!(r, Request::Call { body, .. }
                if body["layoutId"] == "cvep-yes-no" && body["waveform"] == "sine")),
            "{sent:?}"
        );
        h.paint("ssvep");
    }

    /// Settings → Calibration through the UI: New, a name and an action
    /// label typed into their fields, Save — sent as the daemon reads it.
    #[test]
    fn a_calibration_profile_is_made_through_its_form() {
        use crate::pages::settings::{Msg as S, Tab, calibration};
        let mut h = Harness::new(Route::Settings);
        h.height = 2400.0;
        h.shell.settings_msg(S::Tab(Tab::Calibration));
        h.apply(Snapshot {
            fetched: vec![Fetched::Json {
                tag: "cal.profiles",
                value: serde_json::json!([calibration::blank()]),
            }],
            ..connected()
        });
        h.click(h.find(Role::Button, &t("calibration.newProfile")).id);
        // The form's first field is the name, then one per action.
        fn fields(ui: &Ui, id: NodeId, out: &mut Vec<NodeId>) {
            if ui
                .semantics(id)
                .is_some_and(|s| matches!(s.role, Role::TextArea | Role::TextBox))
            {
                out.push(id);
            }
            for &c in ui.children(id) {
                fields(ui, c, out);
            }
        }
        let mut f = vec![];
        fields(&h.ui, h.shell.content(), &mut f);
        // (not the sidebar's search over the tabs)
        let search = t("app.settings.search");
        f.retain(|&id| h.ui.semantics(id).and_then(|s| s.label.as_deref()) != Some(search.as_str()));
        assert_eq!(f.len(), 3, "name and two actions");
        h.click(f[0]);
        h.type_text("Focus drill");
        let mut f = vec![];
        fields(&h.ui, h.shell.content(), &mut f);
        f.retain(|&id| h.ui.semantics(id).and_then(|s| s.label.as_deref()) != Some(search.as_str()));
        // (at the very start of its text: the caret goes before the first letter)
        h.click_in(f[2], 2.0);
        h.type_text("!");
        h.sent();
        h.click(h.find(Role::Button, &t("common.save")).id);
        let sent = h.sent();
        let Some(Request::Call { body, .. }) = sent
            .iter()
            .find(|r| matches!(r, Request::Call { path, .. } if path == calibration::PROFILES_PATH))
        else {
            panic!("{sent:?}")
        };
        assert_eq!(body["profile"]["name"], "Focus drill");
        assert_eq!(
            body["profile"]["actions"][1]["label"], "!Eyes Closed",
            "typed where the click put the caret"
        );
    }

    /// Chat through the UI: typed into the box, Enter sends it streaming;
    /// the reply's tokens reach the page as they come; Shift+Enter is a new
    /// line, not a send.
    #[test]
    fn a_chat_question_streams_its_answer_onto_the_page() {
        use crate::daemon::{StreamEvent, Streamed};
        use crate::pages::chat;
        let mut h = Harness::new(Route::Chat);
        h.apply(connected());
        fn field(ui: &Ui, id: NodeId) -> Option<NodeId> {
            if ui
                .semantics(id)
                .is_some_and(|s| matches!(s.role, Role::TextArea | Role::TextBox))
            {
                return Some(id);
            }
            ui.children(id).iter().find_map(|&c| field(ui, c))
        }
        let f = field(&h.ui, h.shell.content()).expect("the chat box");
        h.click(f);
        h.type_text("Why");
        let press = |h: &mut Harness, key: &str, shift: bool| {
            let modifiers = KeyModifiers {
                shift,
                ..KeyModifiers::default()
            };
            h.input.dispatch(
                &mut h.ui,
                &mut h.shell,
                Event::Key {
                    key: key.into(),
                    modifiers,
                },
            );
            h.shell.update(&mut h.ui, &mut h.input);
            h.layout();
        };
        let key = |h: &mut Harness, shift: bool| press(h, "Enter", shift);
        let named = |h: &Harness, name: &str| h.ui.accessibility_tree().iter().any(|n| n.name == name);
        let (send, stop) = (t("chat.btn.send"), t("chat.btn.stop"));
        assert!(named(&h, &send) && !named(&h, &stop), "Send, until an answer comes");
        key(&mut h, true);
        assert_eq!(h.shell.chat.draft, "Why\n", "Shift+Enter: a new line");
        h.type_text("?");
        h.sent();
        key(&mut h, false);
        let sent = h.sent();
        let Some(Request::Stream { body, .. }) = sent.iter().find(|r| matches!(r, Request::Stream { .. })) else {
            panic!("{sent:?}")
        };
        // After the system prompt, the question.
        assert_eq!(body["messages"][1]["content"], "Why\n?");
        assert_eq!(h.shell.chat.draft, "", "sent, and the box cleared");
        assert!(named(&h, &stop) && !named(&h, &send), "Stop, while it comes");

        for piece in ["Because ", "of tests."] {
            let s = Streamed {
                tag: chat::STREAM_TAG,
                event: StreamEvent::Data(serde_json::json!({ "choices": [{ "delta": { "content": piece } }] })),
            };
            h.shell.streamed(&mut h.ui, &mut h.input, &s);
        }
        h.layout();
        assert!(
            h.page_text().iter().any(|t| t.contains("Because of tests.")),
            "{:?}",
            h.page_text()
        );
        // Escape in the box asks the daemon to stop it.
        h.sent();
        press(&mut h, "Escape", false);
        let sent = h.sent();
        assert!(
            sent.iter()
                .any(|r| matches!(r, Request::Call { path, .. } if path == "/v1/llm/abort-stream")),
            "{sent:?}"
        );
    }

    /// History through the UI: the day's session is listed; clicking it
    /// reads its metrics, and its averages and trend lines appear.
    #[test]
    fn a_history_session_opens_to_its_metrics_and_trends() {
        let mut h = Harness::new(Route::History);
        let day = |tag: &'static str, value: serde_json::Value| Fetched::Json { tag, value };
        h.apply(Snapshot {
            fetched: vec![day(
                "history.days",
                serde_json::json!([{ "key": "2026-11-21", "start_utc": 1 }]),
            )],
            ..connected()
        });
        h.apply(Snapshot {
            fetched: vec![day(
                "history.day",
                serde_json::json!([{
                    "csv_path": "/s/exg_1.parquet", "session_start_utc": 1795257377,
                    "session_end_utc": 1795257452, "session_duration_s": 75,
                    "device_name": "SkillVirtualEEG", "avg_snr_db": 23.5, "file_size_bytes": 2150950
                }]),
            )],
            ..connected()
        });
        assert!(
            h.page_text().iter().any(|t| t.contains("SkillVirtualEEG")),
            "{:?}",
            h.page_text()
        );
        h.sent();
        // The session's heading: a button, collapsed.
        let session =
            h.ui.accessibility_tree()
                .into_iter()
                .find(|a| a.role == Role::Button && a.expanded == Some(false))
                .expect("the session");
        h.click(session.id);
        let sent = h.sent();
        assert!(
            sent.iter().any(
                |r| matches!(r, Request::Fetch(Fetch::PostJson { path, .. }) if path == "/v1/analysis/csv-metrics")
            ),
            "{sent:?}"
        );
        let rows: Vec<_> = (0..20)
            .map(|i| serde_json::json!({ "relaxation": 40.0 + i as f64, "ra": 0.5 }))
            .collect();
        h.apply(Snapshot {
            fetched: vec![day(
                "history.detail",
                serde_json::json!({ "n_rows": 20, "summary": { "relaxation": 49.5, "engagement": 0.0 }, "timeseries": rows }),
            )],
            ..connected()
        });
        let text = h.page_text();
        assert!(text.iter().any(|t| t == "49.50"), "{text:?}");
        fn charts(ui: &Ui, id: NodeId, n: &mut usize) {
            if ui.semantics(id).is_some_and(|s| s.role == Role::Image) {
                *n += 1;
            }
            for &c in ui.children(id) {
                charts(ui, c, n);
            }
        }
        let mut n = 0;
        charts(&h.ui, h.shell.content(), &mut n);
        assert_eq!(n, 2, "relaxation and alpha drawn; the rest had no values");
    }

    /// Find through the UI: Text mode, a query typed, Enter searches; the
    /// labels found are listed with how alike they are.
    #[test]
    fn quitting_shows_what_the_engine_is_doing() {
        let mut h = Harness::new(Route::Dashboard);
        h.apply(connected());
        h.shell.quitting = true;
        h.shell.update(&mut h.ui, &mut h.input);
        h.layout();
        // (the card is over the window, not in the page)
        fn walk(ui: &Ui, id: NodeId, out: &mut Vec<String>) {
            out.extend(ui.text_lines_of(id));
            for &c in ui.children(id) {
                walk(ui, c, out);
            }
        }
        let mut all = vec![];
        walk(&h.ui, h.ui.root(), &mut all);
        assert!(all.iter().any(|l| l.contains(&t("app.quit.title"))), "{all:?}");
        assert!(
            all.iter().any(|l| l.contains(&t("app.quit.requests"))),
            "no shutdown asked yet: the first step"
        );
        // Updated again with nothing new: the card stays as it is.
        assert!(!h.shell.update(&mut h.ui, &mut h.input), "nothing changed");
    }

    #[test]
    fn a_text_search_lists_the_labels_found() {
        let mut h = Harness::new(Route::Search);
        h.apply(connected());
        // (one search for every kind: no tab to choose)
        fn field(ui: &Ui, id: NodeId) -> Option<NodeId> {
            if ui
                .semantics(id)
                .is_some_and(|s| matches!(s.role, Role::SearchBox | Role::TextBox | Role::TextArea))
            {
                return Some(id);
            }
            ui.children(id).iter().find_map(|&c| field(ui, c))
        }
        h.click(field(&h.ui, h.shell.content()).expect("the query box"));
        h.type_text("focus");
        h.sent();
        h.input.dispatch(
            &mut h.ui,
            &mut h.shell,
            Event::Key {
                key: "Enter".into(),
                modifiers: KeyModifiers::default(),
            },
        );
        h.shell.update(&mut h.ui, &mut h.input);
        let sent = h.sent();
        let Some(Request::Fetch(Fetch::PostJson { body, .. })) = sent
            .iter()
            .find(|r| matches!(r, Request::Fetch(Fetch::PostJson { path, .. }) if path.contains("labels/search")))
        else {
            panic!("{sent:?}")
        };
        assert_eq!(body["query"], "focus");
        h.apply(Snapshot {
            fetched: vec![Fetched::Json {
                tag: "search.text",
                value: serde_json::json!({ "results": [{ "text": "deep focus while coding", "distance": 0.25, "eeg_start": 1 }] }),
            }],
            ..connected()
        });
        let text = h.page_text();
        assert!(
            text.iter().any(|t| t == "deep focus while coding") && text.iter().any(|t| t == "75%"),
            "{text:?}"
        );
    }

    /// Calibration follows the daemon's events: a phase arriving shows the
    /// action to do and its countdown; its spoken cue goes to the daemon's voice.
    #[test]
    fn a_calibration_run_follows_the_daemons_events() {
        let mut h = Harness::new(Route::Calibration);
        h.apply(Snapshot {
            fetched: vec![Fetched::Json {
                tag: "calrun.profiles",
                value: serde_json::json!([crate::pages::settings::calibration::blank()]),
            }],
            ..connected()
        });
        let event = |t: &str, payload: serde_json::Value| skill_daemon_common::EventEnvelope {
            r#type: t.into(),
            ts_unix_ms: 0,
            correlation_id: None,
            payload,
        };
        h.sent();
        h.shell.event(
            &mut h.ui,
            &mut h.input,
            &event("calibration-tts", serde_json::json!({ "text": "Eyes closed" })),
        );
        let sent = h.sent();
        assert!(
            sent.iter().any(|r| matches!(r, Request::Call { path, body, .. } if path == "/v1/tts/speak" && body["text"] == "Eyes closed")),
            "{sent:?}"
        );
        h.shell.event(
            &mut h.ui,
            &mut h.input,
            &event(
                "calibration-phase",
                serde_json::json!({ "kind": "action", "action_index": 1, "running": true, "countdown": 7, "total_secs": 10, "loop_number": 2 }),
            ),
        );
        h.layout();
        let text = h.page_text();
        assert!(
            text.iter().any(|t| t == "Eyes Closed") && text.iter().any(|t| t == "7s"),
            "{text:?}"
        );
    }

    /// Settings → Validation: Run PVT opens the task, Start runs it (the
    /// shell then wakes for its clock), a click on the field answers, Cancel
    /// leaves; the workload form opens with its six sliders and posts them.
    #[test]
    fn the_reaction_task_and_workload_form_run_in_the_validation_tab() {
        use crate::pages::settings::{Msg as S, Tab};
        let mut h = Harness::new(Route::Settings);
        h.height = 3000.0;
        h.apply(connected());
        h.shell.settings_msg(S::Tab(Tab::Validation));
        let mut snap = connected();
        snap.fetched = vec![Fetched::Json {
            tag: "validation.config",
            value: serde_json::json!({ "respect_flow": true, "quiet_before_hour": 9, "quiet_after_hour": 18,
                "kss": { "enabled": false }, "tlx": { "enabled": true, "max_per_day": 3, "min_task_min": 30, "end_of_day": false },
                "pvt": { "enabled": false }, "eeg_fatigue": { "enabled": false } }),
        }];
        h.apply(snap);
        h.sent();
        let text = h.page_text();
        assert!(text.iter().any(|t| t == "Run PVT now (3 min)"), "{text:?}");

        let run = h.find(Role::Button, &t("validation.pvt.runNow")).id;
        h.click(run);
        let start = h.find(Role::Button, &t("validation.pvt.task.start")).id;
        h.click(start);
        assert!(h.shell.settings.validation.pvt_running());
        assert!(h.shell.deadline().is_some(), "the task's clock wakes the app");
        let field = h.find(Role::Button, &t("validation.pvt.task.title")).id;
        h.click(field);
        assert!(
            h.page_text().iter().any(|t| t == "Too fast — wait for the dot."),
            "no dot yet: a false start"
        );
        let cancel = h.find(Role::Button, &t("validation.pvt.task.cancel")).id;
        h.click(cancel);
        assert!(h.shell.settings.validation.pvt.is_none());

        let form = h.find(Role::Button, &t("validation.tlx.form.title")).id;
        h.click(form);
        assert!(h.page_text().iter().any(|t| t == "Frustration"));
        let save = h.find(Role::Button, &t("common.save")).id;
        h.click(save);
        assert!(h.sent().iter().any(|r| matches!(r, Request::Call { path, body, .. }
            if path == "/v1/validation/tlx" && body["frustration"] == 50)));
    }

    /// The montage screen opens from Settings → Settings on the library and
    /// reads it, draws, and Close goes back where it came from.
    #[test]
    fn the_montage_screen_opens_from_settings_and_closes_back() {
        use crate::pages::settings::{Msg as S, Tab};
        let mut h = Harness::new(Route::Settings);
        h.height = 3000.0;
        h.apply(connected());
        h.shell.settings_msg(S::Tab(Tab::Settings));
        h.apply(connected());
        h.sent();
        h.click(h.find(Role::Button, &t("settings.montageOpen")).id);
        assert_eq!(h.shell.route, Route::Montage);
        assert!(
            h.sent()
                .iter()
                .any(|r| matches!(r, Request::Fetch(f) if format!("{f:?}").contains("/v1/settings/montages")))
        );
        assert!(h.page_text().iter().any(|t| t == "Montage"), "{:?}", h.page_text());
        h.click(h.find(Role::Button, &t("common.close")).id);
        assert_eq!(h.shell.route, Route::Settings);
    }

    /// SSVEP: once the daemon says the run is drawing, each frame sets the
    /// targets' brightness for its moment (here a 10 Hz sine at its peak)
    /// without rebuilding the page, and asks for the next frame.
    #[test]
    fn ssvep_targets_flicker_frame_by_frame() {
        use crate::pages::ssvep;
        let mut h = Harness::new(Route::Ssvep);
        h.apply(connected());
        let run = serde_json::json!({
            "run_id": 1, "phase": "running", "paradigm": "ssvep", "page": 0, "selections": 0,
            "frequencies": [10.0, 12.0],
            "layout": { "id": "yes-no", "pages": [{ "targets": [{ "label": "Yes" }, { "label": "No" }] }] },
        });
        h.shell.event(
            &mut h.ui,
            &mut h.input,
            &skill_daemon_common::EventEnvelope {
                r#type: "SsvepState".into(),
                ts_unix_ms: 0,
                correlation_id: None,
                payload: serde_json::json!({ "running": true, "run": run }),
            },
        );
        let targets = ssvep::targets(&h.ui, h.shell.content());
        assert_eq!(targets.len(), 2);
        assert!(h.shell.animate(&mut h.ui, 25.0), "a drawing run wants every frame");
        let bg = |h: &Harness, n| h.ui.style(n).background.map(|c| c[0]);
        let top = bg(&h, targets[0].1).expect("lit");
        assert!((top - 1.0).abs() < 1e-3, "10 Hz at 25 ms is at its peak: {top}");
        h.shell.animate(&mut h.ui, 75.0);
        assert!(bg(&h, targets[0].1).unwrap() < 1e-3, "and dark half a period on");
    }

    /// Adding a label from Labels: the form opens with the label starting
    /// now, ⌘↩ saves what is typed, and once saved it goes back to Labels.
    #[test]
    fn a_label_is_added_from_the_labels_page_and_it_returns() {
        let mut h = Harness::new(Route::Labels);
        h.apply(connected());
        h.click(h.find(Role::Button, &Route::Label.title()).id);
        assert_eq!(h.shell.route, Route::Label);
        let started = h.shell.label_entry.start_utc;
        assert!((chrono::Utc::now().timestamp() - started).abs() <= 2, "starts now");
        fn field(ui: &Ui, id: NodeId) -> Option<NodeId> {
            if ui
                .semantics(id)
                .is_some_and(|s| matches!(s.role, Role::TextArea | Role::TextBox))
            {
                return Some(id);
            }
            ui.children(id).iter().find_map(|&c| field(ui, c))
        }
        h.click(field(&h.ui, h.shell.content()).expect("the text box"));
        h.type_text("deep focus");
        h.sent();
        h.input.dispatch(
            &mut h.ui,
            &mut h.shell,
            Event::Key {
                key: "Enter".into(),
                modifiers: KeyModifiers {
                    meta: true,
                    ..KeyModifiers::default()
                },
            },
        );
        h.shell.update(&mut h.ui, &mut h.input);
        let sent = h.sent();
        let Some(Request::Call { body, .. }) = sent
            .iter()
            .find(|r| matches!(r, Request::Call { path, .. } if path == "/v1/labels"))
        else {
            panic!("{sent:?}")
        };
        assert_eq!(
            (body["text"].as_str(), body["labelStartUtc"].as_i64()),
            (Some("deep focus"), Some(started))
        );
        assert_eq!(h.shell.label_entry.text, "deep focus", "not a newline: ⌘↩ is save");
        h.apply(Snapshot {
            fetched: vec![Fetched::Called {
                tag: "label.saved",
                response: serde_json::json!({ "id": 1 }),
            }],
            ..connected()
        });
        assert_eq!(h.shell.route, Route::Labels, "back where it came from");
    }

    #[test]
    fn an_unchanged_poll_redraws_nothing() {
        let mut h = Harness::new(Route::Dashboard);
        assert!(h.apply(connected()));
        assert!(!h.apply(connected()));
    }

    /// Every screen and Settings tab drawn, and laid out, in each state the
    /// engine can be in — before it answers, unreachable, connected, and
    /// lost after it was — with no mistake (a style it does not take panics
    /// in a test) and nothing in the way of drawing.
    #[test]
    fn every_screen_draws_in_every_state() {
        use crate::daemon::Connection;
        type State = (&'static str, fn() -> Snapshot);
        let states: [State; 4] = [
            ("connecting", Snapshot::default),
            ("unreachable", || Snapshot {
                connection: Connection::Unreachable("connection refused".into()),
                ..Snapshot::default()
            }),
            ("connected", connected),
            ("connected, then lost", connected),
        ];
        let mut screens: Vec<(Route, Option<crate::pages::settings::Tab>)> = Route::ALL
            .into_iter()
            .chain([Route::Onboarding, Route::Label, Route::Montage, Route::Signal])
            .filter(|r| *r != Route::Settings)
            .map(|r| (r, None))
            .collect();
        screens.extend(crate::pages::settings::all_tabs().map(|t| (Route::Settings, Some(t))));
        let mut bad = vec![];
        for (route, tab) in &screens {
            for (name, state) in &states {
                let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut h = Harness::new(*route);
                    if let Some(t) = tab {
                        h.shell.settings_msg(crate::pages::settings::Msg::Tab(*t));
                    }
                    h.apply(state());
                    if *name == "connected, then lost" {
                        h.apply(Snapshot {
                            connection: Connection::Unreachable("gone".into()),
                            ..Snapshot::default()
                        });
                    }
                    h.layout();
                    assert!(h.ui.rect(h.ui.root()).width > 0.0);
                }));
                if let Err(e) = run {
                    let why = e
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_default();
                    bad.push(format!("{route:?} {tab:?} {name}: {why}"));
                }
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    /// Raw Signal on a recording, its window read, marks listed: drawn.
    #[test]
    fn raw_signal_draws_a_recording_and_its_marks() {
        use crate::pages::settings::signal;
        let mut h = Harness::new(Route::Settings);
        h.apply(connected());
        signal::open_recording(
            &mut h.shell,
            "/r/exg_1.csv".into(),
            "10:00 – 10:05".into(),
            1000.0,
            1300.0,
        );
        let window: Vec<Vec<f64>> = (0..4)
            .map(|c| (0..1280).map(|k| ((k + c) as f64 * 0.2).sin() * 20.0).collect())
            .collect();
        h.apply(Snapshot {
            fetched: vec![Fetched::Called {
                tag: "signal.raw",
                response: serde_json::json!({
                    "ok": true, "rate": 256.0, "channels": ["TP9", "AF7", "AF8", "TP10"],
                    "startUtc": 1000.0, "endUtc": 1300.0, "fromUtc": 1000.0, "data": window,
                }),
            }],
            ..connected()
        });
        h.layout();
        h.find(Role::Slider, &t("app.signal.position"));
        h.find(Role::Button, &t("app.signal.backToLive"));
    }

    /// The files under the user's own app folders (the updater's, the
    /// app's) changed since `since`: a test must change none of them.
    fn real_files_changed_since(since: std::time::SystemTime) -> Vec<std::path::PathBuf> {
        let mut roots = vec![];
        roots.extend(dirs::data_local_dir().map(|d| d.join("com.neuroskill.skill")));
        roots.extend(skill_daemon_common::paths::config_root().and_then(|c| c.parent().map(|p| p.join("app"))));
        let mut out = vec![];
        let mut stack = roots;
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if e.metadata().and_then(|m| m.modified()).is_ok_and(|m| m >= since) {
                    out.push(p);
                }
            }
        }
        out
    }

    /// Every screen and settings tab under random use: presses on whatever
    /// can be pressed, typing, keys, window sizes, the device coming and
    /// going. Nothing may panic. `SHELL_STRESS_STEPS` for more.
    #[test]
    fn no_screen_panics_whatever_is_pressed() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        // (and changes nothing of the user's, whatever is pressed)
        let started = std::time::SystemTime::now();
        // In another language or the light theme: run this test alone
        // (`SHELL_STRESS_LANG=he SHELL_STRESS_LIGHT=1 cargo test -p skill-app
        // no_screen_panics`): both are the whole process's.
        let lang = std::env::var("SHELL_STRESS_LANG").ok();
        let light = std::env::var_os("SHELL_STRESS_LIGHT").is_some();
        crate::widgets::color::set_light(light);
        let steps: usize = std::env::var("SHELL_STRESS_STEPS")
            .ok()
            .and_then(|n| n.parse().ok())
            .unwrap_or(150);
        let mut screens: Vec<(Route, Option<crate::pages::settings::Tab>)> = Route::ALL
            .into_iter()
            .chain([Route::Onboarding, Route::Label, Route::Montage, Route::Signal])
            .filter(|r| *r != Route::Settings)
            .map(|r| (r, None))
            .collect();
        screens.extend(crate::pages::settings::all_tabs().map(|t| (Route::Settings, Some(t))));
        let mut bad = vec![];
        for (n, (route, tab)) in screens.iter().enumerate() {
            let did = std::cell::RefCell::new(Vec::<String>::new());
            let run = catch_unwind(AssertUnwindSafe(|| {
                let mut seed = 0x9E37_79B9_u64.wrapping_mul(n as u64 + 1) | 1;
                let mut next = |m: usize| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    (seed >> 11) as usize % m.max(1)
                };
                let mut h = Harness::new(*route);
                if let Some(l) = &lang {
                    crate::i18n::set_language(l);
                }
                if let Some(t) = tab {
                    h.shell.settings_msg(crate::pages::settings::Msg::Tab(*t));
                }
                h.apply(connected());
                for _ in 0..steps {
                    let what = next(10);
                    did.borrow_mut().push(format!("{what}"));
                    match what {
                        0..=4 => {
                            let pressable: Vec<_> =
                                h.ui.accessibility_tree()
                                    .into_iter()
                                    .filter(|a| {
                                        matches!(
                                            a.role,
                                            Role::Button
                                                | Role::Switch
                                                | Role::Tab
                                                | Role::MenuItem
                                                | Role::Radio
                                                | Role::ComboBox
                                                | Role::TextBox
                                                | Role::TextArea
                                        ) && !a.disabled
                                    })
                                    .collect();
                            if pressable.is_empty() {
                                continue;
                            }
                            let a = &pressable[next(pressable.len())];
                            // (not what would quit, or leave the screen for another)
                            if a.name.contains("Quit") {
                                continue;
                            }
                            did.borrow_mut().push(format!("press {:?} {:?}", a.role, a.name));
                            if h.ui.contains(a.id) {
                                h.click(a.id);
                            }
                        }
                        5 => h.type_text(["hello", "1", "", "é漢", "999999999999"][next(5)]),
                        6 => {
                            let key = ["Escape", "Tab", "Enter", "ArrowDown", "ArrowUp", "Backspace"][next(6)];
                            let modifiers = KeyModifiers::default();
                            h.input.dispatch(
                                &mut h.ui,
                                &mut h.shell,
                                Event::Key {
                                    key: key.into(),
                                    modifiers,
                                },
                            );
                            h.shell.update(&mut h.ui, &mut h.input);
                            h.layout();
                        }
                        7 => {
                            h.height = [300.0, 720.0, 1400.0][next(3)];
                            h.layout();
                        }
                        8 => {
                            let mut snap = connected();
                            if next(2) == 0 {
                                let s = snap.status.as_mut().unwrap();
                                s.state = "disconnected".into();
                                s.channel_quality.clear();
                            }
                            h.apply(snap);
                        }
                        _ => {
                            h.shell.animate(&mut h.ui, n as f64 * 1000.0);
                            h.shell.update(&mut h.ui, &mut h.input);
                            h.layout();
                        }
                    }
                    // (what it asked of the daemon goes nowhere)
                    let _ = h.sent();
                }
            }));
            if let Err(e) = run {
                let why = e
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()));
                let d = did.borrow();
                bad.push(format!(
                    "{route:?} {tab:?}: {why:?} after {:?}",
                    &d[d.len().saturating_sub(4)..]
                ));
            }
        }
        let touched = real_files_changed_since(started);
        assert!(
            touched.is_empty(),
            "the user's own files were written by a test: {touched:?}"
        );
        assert!(
            bad.is_empty(),
            "{} of {}:\n{}",
            bad.len(),
            screens.len(),
            bad.join("\n")
        );
    }
}

/// "2026–2027" for the footer, as in the source headers; the end follows the
/// clock once it passes 2027.
fn copyright_years() -> String {
    use chrono::Datelike;
    let end = chrono::Local::now().year().max(2027);
    format!("2026–{end}")
}
