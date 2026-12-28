// SPDX-License-Identifier: GPL-3.0-only
//! The app's frame: a sidebar of every screen the Tauri app has, the daemon's
//! connection at its foot, and the screen on the right (see [`pages`]).
//!
//! Listeners only change state (a click on the sidebar asks for a screen, a
//! button sends its [`Action`]); [`Shell::update`], called by the host after
//! every event it dispatched and every answer from the daemon, builds and
//! redraws what changed. It has the [`Input`] the pages' text fields need.

use std::sync::mpsc::Sender;

use threers::ui::{NodeId, Role, Ui};

use crate::daemon::{Request, Snapshot};
use crate::pages::{Action, Route};
use crate::widgets::color;

/// How the window is drawn, as the daemon keeps it (`/v1/ui/*`): each one
/// given is used, the rest left as they are.
static DATA_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Where the app keeps its data (the engine's folder), as the app was told
/// at start ([`set_data_dir`]); `SKILL_DATA_DIR` before that.
pub fn data_dir() -> std::path::PathBuf {
    DATA_DIR
        .get()
        .cloned()
        .unwrap_or_else(|| std::env::var_os("SKILL_DATA_DIR").map(Into::into).unwrap_or_default())
}

/// The app's data folder, from the engine, once at start.
pub fn set_data_dir(dir: std::path::PathBuf) {
    let _ = DATA_DIR.set(dir);
}

/// Pages' states, one of each type.
#[derive(Default)]
pub struct PageStates(std::collections::HashMap<std::any::TypeId, Box<dyn std::any::Any>>);

impl PageStates {
    /// With `state` as its type's.
    pub fn with<T: std::any::Any>(mut self, state: T) -> Self {
        self.0.insert(std::any::TypeId::of::<T>(), Box::new(state));
        self
    }
}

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
    /// Each page's state, by its type (see [`page`](Self::page)): the shell
    /// itself knows no page.
    pub pages: PageStates,
    pub snapshot: Snapshot,
    /// The screen before this one (where adding a label goes back to).
    pub previous: Route,
    /// What screens asked of the app, for it to take.
    pub app_requests: Vec<AppRequest>,
    /// Scrolled boxes to scroll back to (their place, how far) once the
    /// window built anew is laid out.
    pub pending_scroll: Vec<(Vec<usize>, f32)>,
    /// A recording asked to be shown in History: its row, open, scrolled
    /// to once its day's rows are in.
    pub history_reveal: bool,
    /// What the app tells screens.
    pub app_info: AppInfo,
    /// The daemon said setup is needed: it goes before What's new.
    pub onboarding_needed: bool,
    /// The title bar's places for its icons, the main screens' switch and
    /// the actions at its end: drawn again as the screen changes.
    pub bar: [NodeId; 3],
    pub content: NodeId,
    /// Where the current page's body is drawn (inside its frame).
    pub body: NodeId,
    pub status: NodeId,
    pub status_dot: NodeId,
    pub status_text: NodeId,
    /// Above the page: why the engine can't be used, when it can't.
    pub banner: NodeId,
    /// A screen asked for, built at the next [`update`](Self::update).
    pub pending: Option<Route>,
    /// The command palette asked for (or away), and its box while it is open.
    pub palette_asked: bool,
    /// Stream events taken in since the page was last updated for them.
    pub streamed_since: bool,
    /// Quitting: a card over the window says what the engine is doing.
    pub quitting: bool,
    /// (its step, as the engine named it: `Debug` of its `ShutdownStep`)
    pub quit_card: Option<(NodeId, String)>,
    /// The 3D pictures drawn for this window, off its thread (see `paint`).
    pub paints: crate::paint::Outbox,
    pub palette: Option<NodeId>,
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
    /// (the app's page model, compared by the app: see `app_shell`)
    pub drawn: Option<Box<dyn std::any::Any>>,
    /// To the daemon worker; `None` when there is none (snapshots, tests).
    pub daemon: Option<Sender<Request>>,
}

impl Shell {
    /// A shell with no frame drawn: every box `ui`'s root. For a page's view
    /// built on its own (tests); the app builds its windows with
    /// `ShellApp::build`.
    pub fn bare(ui: &Ui, pages: PageStates, route: Route, daemon: Option<Sender<Request>>) -> Shell {
        let root = ui.root();
        Shell {
            route,
            pages,
            snapshot: Snapshot::default(),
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
            bar: [root; 3],
            content: root,
            body: root,
            status: root,
            status_dot: root,
            status_text: root,
            banner: root,
            pending: Some(route),
            views: Default::default(),
            own_windows: false,
            compact: false,
            title_bar: root,
            drawn: None,
            daemon,
        }
    }

    /// The state of the page whose state is a `T`.
    pub fn page<T: std::any::Any>(&self) -> &T {
        self.pages
            .0
            .get(&std::any::TypeId::of::<T>())
            .and_then(|b| b.downcast_ref())
            .unwrap_or_else(|| panic!("no page state {}", std::any::type_name::<T>()))
    }

    /// The same, to change.
    pub fn page_mut<T: std::any::Any>(&mut self) -> &mut T {
        self.pages
            .0
            .get_mut(&std::any::TypeId::of::<T>())
            .and_then(|b| b.downcast_mut())
            .unwrap_or_else(|| panic!("no page state {}", std::any::type_name::<T>()))
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    pub fn navigate(&mut self, route: Route) {
        match route {
            // Its one page is the window's.
            _ if self.compact => {}
            r if self.own_windows && SATELLITES.contains(&r) => self.app_requests.push(AppRequest::OpenWindow(r)),
            _ => self.pending = Some(route),
        }
    }

    /// `msg` on its page (see [`PageMsg`](crate::pages::PageMsg)).
    pub fn msg<M: crate::pages::PageMsg>(&mut self, msg: M) {
        msg.apply(self);
    }

    /// `route` opened from this screen: [`back`](Self::back) returns here.
    pub fn open_from_here(&mut self, route: Route) {
        if self.route != route {
            self.previous = self.route;
            self.navigate(route);
        }
    }

    /// Back to the screen this one was opened from.
    pub fn back(&mut self) {
        self.navigate(self.previous);
    }

    /// History, once open, scrolls to the recording it opens.
    pub fn reveal_in_history(&mut self) {
        self.history_reveal = true;
    }

    /// First-run setup is done: to the Dashboard.
    pub fn onboarding_finished(&mut self) {
        self.onboarding_needed = false;
        self.navigate(Route::Dashboard);
    }

    /// A screen done with: its window closes (one of its own), else `to`.
    pub fn leave_to(&mut self, to: Route) {
        if self.compact {
            self.app_requests.push(AppRequest::CloseWindow(self.route));
        } else {
            self.navigate(to);
        }
    }

    /// Away from adding a label: back where it was asked for.
    pub fn leave_label(&mut self) {
        if self.compact {
            self.app_requests.push(AppRequest::CloseWindow(self.route));
        } else {
            self.navigate(self.previous);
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

    /// Whether stream events came since this was last asked (and so the page
    /// wants an update).
    pub fn take_streamed_since(&mut self) -> bool {
        std::mem::take(&mut self.streamed_since)
    }

    /// Opens the command palette, or closes it.
    pub fn toggle_palette(&mut self) {
        self.palette_asked = !self.compact;
    }

    /// Does what `action` says (a button's, a kit view's: see
    /// [`widgets::act`](crate::widgets::act)).
    pub fn perform(&mut self, action: Action) {
        match action {
            Action::Daemon(r) => self.send(r),
            Action::Page(m) => m.apply(self),
            Action::Navigate(r) => self.navigate(r),
            Action::ToggleTheme => {
                // The other one of what is shown, kept in the daemon.
                let mode = if color::is_light() { "dark" } else { "light" };
                self.send(Request::post("/v1/ui/theme", serde_json::json!({ "value": mode })));
                self.app_requests.push(AppRequest::Prefs(Prefs {
                    theme: Some(mode.into()),
                    ..Prefs::default()
                }));
            }
        }
    }

    pub fn send(&self, request: Request) {
        if let Some(tx) = &self.daemon
            && tx.send(request).is_err()
        {
            log::warn!("the daemon worker has stopped");
        }
    }

    pub fn content(&self) -> NodeId {
        self.content
    }
}

pub const SATELLITES: [Route; 4] = [Route::Label, Route::FocusTimer, Route::Signal, Route::WhatsNew];

/// The title bar's height.
pub const TITLE_BAR: f32 = 44.0;

/// See [`Shell::place_of`].
pub type Place = (Vec<usize>, Option<(Role, Option<String>)>);

/// The screens the title bar's switch goes between, as the web app's.
pub const MAIN: [Route; 4] = [Route::Dashboard, Route::Search, Route::Chat, Route::History];
