// SPDX-License-Identifier: GPL-3.0-only
//! What the app is on the desktop besides its window: the menu-bar (tray)
//! icon with its menu, and the global keyboard shortcuts — as the Tauri
//! shell has them (`src-tauri/src/tray*.rs`, `shortcut_cmds.rs`).
//!
//! Both are decided by pure functions (`menu_spec`, `bindings`, `command`)
//! so tests can read them; `Desktop` only hands them to the OS. The
//! shortcuts come from the daemon (`/v1/settings/shortcuts`), like every
//! other setting. As in the Tauri app, only "show the app" works while the
//! app is in the background; the others need it focused.

use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use serde_json::json;
use skill_daemon_common::{SHOW_APP_SHORTCUT, Shortcuts};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::daemon::{Request, Snapshot};
use crate::i18n::{t, tf};
use crate::pages::Route;

/// What the tray menu and the shortcuts ask the app for.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Bring the window to the front.
    Show,
    /// The tray icon clicked: hide the window when it is showing, else
    /// bring it to the front.
    Toggle,
    /// Bring it to the front on a screen.
    Open(Route),
    /// Bring it to the front for a `neuroskill://` link.
    Link(String),
    Daemon(Request),
    /// Turn launch at login on or off.
    Autostart(bool),
    CheckUpdate,
    InstallUpdate,
    /// Switch between the light and the dark theme (and keep it).
    ToggleTheme,
    Quit,
}

/// Where looking for and installing updates stands, for the tray.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(String),
    Installing,
    Failed(String),
}

/// The name launch at login is registered under: the Tauri builds' too, so
/// turning it on replaces their entry with this app.
pub const AUTOSTART_NAME: &str = "neuroskill";

/// One line of the tray menu.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// A line to click (`enabled`) or just read; `id` is what `command` takes.
    Line {
        id: String,
        label: String,
        enabled: bool,
    },
    /// A line with a tick.
    Check {
        id: String,
        label: String,
        checked: bool,
    },
    Separator,
}

fn line(id: impl Into<String>, label: impl Into<String>, enabled: bool) -> Item {
    Item::Line {
        id: id.into(),
        label: label.into(),
        enabled,
    }
}

/// The screens the tray lists, in the Tauri tray's order.
const MENU_SCREENS: [Route; 11] = [
    Route::Chat,
    Route::FocusTimer,
    Route::Calibration,
    Route::Ssvep,
    Route::Search,
    Route::Labels,
    Route::History,
    Route::Compare,
    Route::VirtualDevices,
    Route::Downloads,
    Route::Settings,
];

/// The device's state the way the tray says it (the Tauri tray's words).
fn device_line(snap: &Snapshot) -> String {
    let Some(st) = &snap.status else {
        return t("app.tray.engineOff");
    };
    match st.state.as_str() {
        "connected" => format!(
            "● {}",
            st.device_name.clone().unwrap_or_else(|| t("app.tray.bciDevice"))
        ),
        "scanning" => match &st.target_display_name {
            Some(n) => tf("app.tray.searchingFor", &[("name", n)]),
            None => t("app.tray.scanning"),
        },
        "bt_off" => format!("⚠ {}", t("dashboard.bluetoothUnavailable")),
        _ => t("app.tray.disconnected"),
    }
}

/// Which icon goes with the device's state.
fn icon_state(snap: &Snapshot) -> &'static str {
    match snap.status.as_ref().map(|s| s.state.as_str()) {
        Some("connected") => "connected",
        Some("scanning") => "scanning",
        Some("bt_off") => "bt_off",
        _ => "disconnected",
    }
}

/// The tray menu for what the daemon last said, and whether the app
/// launches at login.
pub fn menu_spec(snap: &Snapshot, autostart: bool, update: &UpdateStatus) -> Vec<Item> {
    let mut m = vec![line("open", t("app.tray.open"), true), Item::Separator];
    m.push(line("info", device_line(snap), false));
    if let Some(st) = snap
        .status
        .as_ref()
        .filter(|s| s.state == "connected" && s.battery > 0.0)
    {
        m.push(line("battery", format!("🔋 {:.0}%", st.battery), false));
    }
    m.push(Item::Separator);
    match snap.status.as_ref().map(|s| s.state.as_str()) {
        Some("connected") => m.push(line("disconnect", t("common.disconnect"), true)),
        Some("scanning") => m.push(line("cancel", t("common.cancel"), true)),
        Some(_) => m.push(line("retry", t("common.connect"), true)),
        None => {}
    }
    m.push(Item::Separator);
    for r in MENU_SCREENS {
        m.push(line(
            format!("route:{}", r.web_route().trim_start_matches('/')),
            r.title(),
            true,
        ));
    }
    m.push(Item::Separator);
    m.push(line("route:help", Route::Help.title(), true));
    m.push(Item::Separator);
    match update {
        UpdateStatus::Checking => m.push(line("update-status", t("app.tray.checking"), false)),
        UpdateStatus::Installing => m.push(line("update-status", t("app.tray.installing"), false)),
        UpdateStatus::Available(v) => m.push(line("update-install", tf("app.tray.installUpdate", &[("v", v)]), true)),
        other => {
            if let UpdateStatus::UpToDate = other {
                m.push(line("update-status", t("app.tray.upToDate"), false));
            }
            if let UpdateStatus::Failed(e) = other {
                let e: String = e.chars().take(60).collect();
                m.push(line("update-status", tf("app.updateFailed", &[("e", &e)]), false));
            }
            m.push(line("update-check", t("app.tray.check"), true));
        }
    }
    m.push(Item::Check {
        id: if autostart { "autostart-off" } else { "autostart-on" }.into(),
        label: t("updates.autostart"),
        checked: autostart,
    });
    m.push(Item::Separator);
    m.push(line("quit", t("app.tray.quit"), true));
    m
}

fn control(path: &str) -> Request {
    Request::post(path, json!({}))
}

/// What clicking the menu line `id` does.
pub fn command(id: &str) -> Option<Command> {
    Some(match id {
        "open" => Command::Show,
        "toggle" => Command::Toggle,
        "quit" => Command::Quit,
        "autostart-on" => Command::Autostart(true),
        "autostart-off" => Command::Autostart(false),
        "update-check" => Command::CheckUpdate,
        "update-install" => Command::InstallUpdate,
        "retry" => Command::Daemon(control("/v1/control/retry-connect")),
        "disconnect" | "cancel" => Command::Daemon(control("/v1/control/cancel-session")),
        _ => Command::Open(Route::parse(id.strip_prefix("route:")?)?),
    })
}

/// The shortcuts to register: "show the app" always, the rest while the
/// app has focus. `api` opens what the native app does not have yet (the API
/// window) and is left out.
pub fn bindings(s: &Shortcuts, focused: bool) -> Vec<(String, Command)> {
    let mut out = vec![(SHOW_APP_SHORTCUT.to_string(), Command::Show)];
    if !focused {
        return out;
    }
    for (accel, route) in [
        (&s.label, Route::Label),
        (&s.search, Route::Search),
        (&s.settings, Route::Settings),
        (&s.calibration, Route::Calibration),
        (&s.help, Route::Help),
        (&s.history, Route::History),
        (&s.focus_timer, Route::FocusTimer),
        (&s.chat, Route::Chat),
        (&s.compare, Route::Compare),
    ] {
        if !accel.trim().is_empty() {
            out.push((accel.trim().to_string(), Command::Open(route)));
        }
    }
    if !s.theme.trim().is_empty() {
        out.push((s.theme.trim().to_string(), Command::ToggleTheme));
    }
    out
}

const ICON_CONNECTED: &[u8] = include_bytes!("../../../app/icons/tray-connected.png");
const ICON_DISCONNECTED: &[u8] = include_bytes!("../../../app/icons/tray-disconnected.png");
const ICON_SCANNING: &[u8] = include_bytes!("../../../app/icons/tray-scanning.png");
const ICON_BT_OFF: &[u8] = include_bytes!("../../../app/icons/tray-bt-off.png");

fn icon(state: &str) -> Option<Icon> {
    let png = match state {
        "connected" => ICON_CONNECTED,
        "scanning" => ICON_SCANNING,
        "bt_off" => ICON_BT_OFF,
        _ => ICON_DISCONNECTED,
    };
    let img = threers::decode_png(png).ok()?;
    Icon::from_rgba(img.rgba, img.width, img.height).ok()
}

/// What the OS delivers on its own threads, sent on to the event loop.
#[derive(Debug)]
pub enum OsEvent {
    Menu(String),
    HotKey(u32),
}

/// Sends menu clicks and shortcut presses to `send` (the event loop's proxy).
pub fn forward_events(send: impl Fn(OsEvent) + Send + Sync + Clone + 'static) {
    let s = send.clone();
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| s(OsEvent::Menu(e.id.0))));
    // The tray icon clicked: shows the app, or hides it when it is showing.
    let c = send.clone();
    tray_icon::TrayIconEvent::set_event_handler(Some(move |e: tray_icon::TrayIconEvent| {
        if let tray_icon::TrayIconEvent::Click {
            button: tray_icon::MouseButton::Left,
            button_state: tray_icon::MouseButtonState::Up,
            ..
        } = e
        {
            c(OsEvent::Menu("toggle".into()));
        }
    }));
    GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
        if e.state == HotKeyState::Pressed {
            send(OsEvent::HotKey(e.id));
        }
    }));
}

/// What the tray shows: its menu, its icon's state, its tooltip.
#[derive(Debug, Clone, PartialEq)]
struct TrayView {
    spec: Vec<Item>,
    state: &'static str,
    tooltip: String,
}

/// Builds the tray icon.
fn build_tray() -> Option<TrayIcon> {
    match TrayIconBuilder::new()
        .with_id("skill-app")
        .with_tooltip("NeuroSkill")
        // Linux's tray (an AppIndicator) reports no clicks, only its menu.
        .with_menu_on_left_click(cfg!(target_os = "linux"))
        .build()
    {
        Ok(t) => Some(t),
        Err(e) => {
            log::warn!("no tray icon: {e}");
            None
        }
    }
}

/// Shows `view` in `tray`; its icon and tooltip only when `icon_changed`.
fn apply(tray: &TrayIcon, view: &TrayView, icon_changed: bool) {
    let menu = Menu::new();
    for item in &view.spec {
        let r = match item {
            Item::Line { id, label, enabled } => menu.append(&MenuItem::with_id(id.as_str(), label, *enabled, None)),
            Item::Check { id, label, checked } => {
                menu.append(&CheckMenuItem::with_id(id.as_str(), label, true, *checked, None))
            }
            Item::Separator => menu.append(&PredefinedMenuItem::separator()),
        };
        if let Err(e) = r {
            log::warn!("tray menu: {e}");
        }
    }
    // A click shows or hides the app (`forward_events`); what the menu had is in the
    // main window's ⋯ menu. Linux keeps it: its tray reports no clicks.
    if cfg!(target_os = "linux") {
        tray.set_menu(Some(Box::new(menu)));
    }
    if icon_changed {
        let _ = tray.set_icon(icon(view.state));
        let _ = tray.set_tooltip(Some(view.tooltip.clone()));
    }
}

/// Where the tray lives: on this thread, or (Linux) on a GTK thread of its
/// own — the tray there needs GTK's loop running where it was made, which
/// the window's winit loop is not — fed what to show over a channel.
enum Tray {
    Here(TrayIcon),
    #[cfg(target_os = "linux")]
    Gtk(std::sync::mpsc::Sender<(TrayView, bool)>),
}

impl Tray {
    fn start() -> Option<Tray> {
        #[cfg(target_os = "linux")]
        {
            let (tx, rx) = std::sync::mpsc::channel::<(TrayView, bool)>();
            let (ready_tx, ready_rx) = std::sync::mpsc::channel();
            let spawned = std::thread::Builder::new().name("tray-gtk".into()).spawn(move || {
                if let Err(e) = gtk::init() {
                    log::warn!("no tray icon: GTK: {e}");
                    let _ = ready_tx.send(false);
                    return;
                }
                let Some(tray) = build_tray() else {
                    let _ = ready_tx.send(false);
                    return;
                };
                let _ = ready_tx.send(true);
                // What the window thread sends, applied on this one.
                gtk::glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
                    while let Ok((view, icon_changed)) = rx.try_recv() {
                        apply(&tray, &view, icon_changed);
                    }
                    gtk::glib::ControlFlow::Continue
                });
                gtk::main();
            });
            return match spawned {
                Ok(_) if ready_rx.recv().unwrap_or(false) => Some(Tray::Gtk(tx)),
                _ => None,
            };
        }
        #[allow(unreachable_code)]
        build_tray().map(Tray::Here)
    }

    fn show(&self, view: &TrayView, icon_changed: bool) {
        match self {
            Tray::Here(t) => apply(t, view, icon_changed),
            #[cfg(target_os = "linux")]
            Tray::Gtk(tx) => {
                let _ = tx.send((view.clone(), icon_changed));
            }
        }
    }
}

/// The tray icon and the registered shortcuts.
#[derive(Default)]
pub struct Desktop {
    tray: Option<Tray>,
    /// What the tray shows now: rebuilt only when this changes (a rebuild
    /// while the menu is open closes it).
    shown: Option<(Vec<Item>, &'static str)>,
    hotkeys: Option<GlobalHotKeyManager>,
    registered: Vec<(HotKey, Command)>,
    /// The bindings last asked for.
    wanted: Vec<(String, Command)>,
}

impl Desktop {
    /// The tray icon and the shortcut manager. Either can be missing (no
    /// tray on this desktop, another app holding the keys): the window works
    /// without them.
    pub fn new() -> Self {
        let mut d = Desktop::default();
        match GlobalHotKeyManager::new() {
            Ok(m) => d.hotkeys = Some(m),
            Err(e) => log::warn!("no global shortcuts: {e}"),
        }
        d.tray = Tray::start();
        d
    }

    /// Forgets what the tray shows, so the next `show` rebuilds it.
    pub fn invalidate(&mut self) {
        self.shown = None;
    }

    pub fn has_tray(&self) -> bool {
        self.tray.is_some()
    }

    /// Shows what the daemon last said in the tray.
    pub fn show(&mut self, snap: &Snapshot, update: &UpdateStatus) {
        let Some(tray) = &self.tray else { return };
        let spec = menu_spec(snap, skill_autostart::is_enabled(AUTOSTART_NAME), update);
        let state = icon_state(snap);
        if self.shown.as_ref().is_some_and(|(s, i)| *s == spec && *i == state) {
            return;
        }
        let icon_changed = self.shown.as_ref().is_none_or(|(_, i)| *i != state);
        let view = TrayView {
            spec: spec.clone(),
            state,
            tooltip: format!("NeuroSkill – {}", device_line(snap)),
        };
        tray.show(&view, icon_changed);
        self.shown = Some((spec, state));
    }

    /// Registers `wanted` (from `bindings`), unregistering what it replaces.
    pub fn bind(&mut self, wanted: Vec<(String, Command)>) {
        if wanted == self.wanted {
            return;
        }
        let Some(m) = &self.hotkeys else { return };
        for (k, _) in self.registered.drain(..) {
            let _ = m.unregister(k);
        }
        for (accel, cmd) in &wanted {
            match accel.parse::<HotKey>() {
                Ok(k) => match m.register(k) {
                    Ok(()) => self.registered.push((k, cmd.clone())),
                    // Most often the Tauri app, holding the same keys.
                    Err(e) => log::warn!("shortcut {accel}: {e}"),
                },
                Err(e) => log::warn!("shortcut {accel:?}: {e}"),
            }
        }
        self.wanted = wanted;
    }

    /// What the pressed shortcut `id` does.
    pub fn hotkey(&self, id: u32) -> Option<Command> {
        self.registered
            .iter()
            .find(|(k, _)| k.id() == id)
            .map(|(_, c)| c.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The theme shortcut switches the theme while the app has focus.
    #[test]
    fn the_theme_shortcut_is_bound_while_focused() {
        let s = Shortcuts {
            theme: "CmdOrCtrl+Shift+T".into(),
            ..Default::default()
        };
        assert!(
            bindings(&s, true)
                .iter()
                .any(|(k, c)| k == "CmdOrCtrl+Shift+T" && matches!(c, Command::ToggleTheme))
        );
        assert!(
            !bindings(&s, false)
                .iter()
                .any(|(_, c)| matches!(c, Command::ToggleTheme))
        );
    }
    use skill_daemon_common::StatusResponse;

    fn with_state(state: &str, battery: f32) -> Snapshot {
        let status = StatusResponse {
            state: state.into(),
            device_name: Some("Muse-1234".into()),
            battery,
            ..StatusResponse::default()
        };
        Snapshot {
            status: Some(status),
            ..Snapshot::default()
        }
    }

    fn ids(spec: &[Item]) -> Vec<&str> {
        spec.iter()
            .filter_map(|i| match i {
                Item::Line { id, enabled: true, .. } | Item::Check { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_menu_follows_the_device() {
        let on = menu_spec(&with_state("connected", 80.0), false, &UpdateStatus::Idle);
        assert!(on.contains(&line("info", "● Muse-1234", false)));
        assert!(on.contains(&line("battery", "🔋 80%", false)));
        assert!(ids(&on).contains(&"disconnect"));
        let off = menu_spec(&with_state("disconnected", 0.0), false, &UpdateStatus::Idle);
        assert!(ids(&off).contains(&"retry"));
        assert!(
            !off.iter()
                .any(|i| matches!(i, Item::Line { id, .. } if id == "battery"))
        );
        let gone = menu_spec(&Snapshot::default(), false, &UpdateStatus::Idle);
        assert!(
            !ids(&gone).iter().any(|i| ["retry", "disconnect"].contains(i)),
            "no daemon: no device actions"
        );
    }

    #[test]
    fn every_enabled_line_does_something() {
        for snap in [
            with_state("connected", 50.0),
            with_state("scanning", 0.0),
            Snapshot::default(),
        ] {
            for id in ids(&menu_spec(&snap, false, &UpdateStatus::Idle)) {
                assert!(command(id).is_some(), "{id}");
            }
        }
        assert_eq!(command("route:chat"), Some(Command::Open(Route::Chat)));
        let on = menu_spec(&Snapshot::default(), true, &UpdateStatus::Idle);
        let ready = menu_spec(&Snapshot::default(), false, &UpdateStatus::Available("0.2.0".into()));
        assert!(ids(&ready).contains(&"update-install") && !ids(&ready).contains(&"update-check"));
        assert_eq!(command("update-install"), Some(Command::InstallUpdate));
        let busy = menu_spec(&Snapshot::default(), false, &UpdateStatus::Installing);
        assert!(
            !ids(&busy).iter().any(|i| i.starts_with("update-")),
            "nothing to click while installing"
        );
        assert!(
            on.iter().any(
                |i| matches!(i, Item::Check { id, checked: true, .. } if command(id) == Some(Command::Autostart(false)))
            ),
            "a ticked line turns it off"
        );
        assert!(
            matches!(command("disconnect"), Some(Command::Daemon(Request::Call { path, .. })) if path == "/v1/control/cancel-session")
        );
    }

    #[test]
    fn shortcuts_need_focus_except_show() {
        let s = Shortcuts {
            chat: "CmdOrCtrl+Shift+I".into(),
            search: " ".into(),
            ..Shortcuts::default()
        };
        assert_eq!(
            bindings(&s, false),
            vec![(SHOW_APP_SHORTCUT.to_string(), Command::Show)]
        );
        let on = bindings(&s, true);
        assert_eq!(on.len(), 2, "blank ones are not bound: {on:?}");
        assert_eq!(on[1], ("CmdOrCtrl+Shift+I".to_string(), Command::Open(Route::Chat)));
        for (accel, _) in &on {
            accel.parse::<HotKey>().unwrap_or_else(|e| panic!("{accel}: {e}"));
        }
    }

    #[test]
    fn the_tray_icons_decode() {
        for s in ["connected", "scanning", "bt_off", "disconnected"] {
            assert!(icon(s).is_some(), "{s}");
        }
    }
}

/// Opens `target` — a folder in the file manager, a URL in the browser.
pub fn open(target: &str) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    if let Err(e) = std::process::Command::new(opener).arg(target).spawn() {
        log::warn!("{opener} {target}: {e}");
    }
}

/// The system clipboard, kept for the app's life: on X11 what was copied
/// lasts only while the clipboard that copied it does.
pub fn copy(text: &str) -> bool {
    thread_local! {
        static BOARD: std::cell::RefCell<Option<arboard::Clipboard>> = const { std::cell::RefCell::new(None) };
    }
    BOARD.with(|b| {
        let mut b = b.borrow_mut();
        if b.is_none() {
            *b = arboard::Clipboard::new().ok();
        }
        b.as_mut().is_some_and(|c| c.set_text(text.to_string()).is_ok())
    })
}
