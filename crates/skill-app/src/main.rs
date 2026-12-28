// SPDX-License-Identifier: GPL-3.0-only
//! NeuroSkill's native app: a winit window, threers-ui drawn with wgpu, and
//! skill-daemon running in the same process (one binary). The UI is still a
//! thin client of the daemon's loopback HTTP API: every fact on screen comes
//! from the daemon.
//!
//! ```text
//! cargo run -p skill-app                        # the window
//! cargo run -p skill-app -- --route chat        # open on a screen
//! cargo run -p skill-app -- --lang de           # in German (else SKILL_LANG / LANG)
//! cargo run -p skill-app -- --snapshot out.png  # one frame to a PNG, no window
//! cargo run -p skill-app -- --external-daemon   # use a daemon already running
//! ```

// The debug binary is large enough (~340 MB) that macOS ld notes its unwind
// table cannot use the compact encoding. That is about size, not a fault, and
// release builds never reach it; the note would otherwise end every build.
#![allow(linker_messages)]
// A release build on Windows is a GUI program: no console window beside the
// app (the Tauri shell had this; it was lost in the move to threers, so
// 0.1.5-rc.4 and rc.5 opened one). Started from a terminal, it writes to that
// terminal instead: see `attach_parent_console`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// What pages are written against, at the paths they use.
use skill_app_core::{daemon, events, i18n, paint, shell, single, updater, widgets};

mod app_shell;
mod crash;
mod desktop;
mod drive;
mod embedded;
mod engine;
#[cfg(test)]
mod live_tests;
#[cfg(target_os = "macos")]
mod mac_links;
mod pages;
mod palette;
mod places;

use crate::app_shell::ShellApp;
use std::sync::Arc;
use std::time::{Duration, Instant};

use threers::renderer::{UiPass, WindowBackend, WindowRenderer};
use threers::renderer::{live_resize, titlebar};
use threers::ui::input::{Event as UiEvent, Input, PointerButton};
use threers::ui::{KeyModifiers, Ui};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{Window, WindowId};

use crate::daemon::{Connection, DaemonClient, Snapshot};
use crate::desktop::{Command, Desktop};
use crate::pages::Route;
use crate::shell::Shell;

const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Set on the process an update restarts into.
const RELAUNCH_ENV: &str = "SKILL_APP_RELAUNCH";
/// What shows where nothing is drawn (a resize under way): the page's own.
fn clear() -> [f32; 4] {
    widgets::color::BACKGROUND()
}

/// What other threads wake the event loop with.
enum AppEvent {
    Daemon(Box<Snapshot>),
    /// A tray menu click or a global shortcut.
    Os(desktop::OsEvent),
    /// What looking for an update found.
    UpdateChecked(Result<Option<updater::Update>, String>),
    /// An update was installed (or not): restart into it.
    UpdateInstalled(Result<updater::Installed, String>),
    /// One of the daemon's events (calibration phases, …).
    DaemonEvent(Box<skill_daemon_common::EventEnvelope>),
    /// An event of a reply streaming in (a chat answer).
    Stream(daemon::Streamed),
    /// A `neuroskill://` link macOS opened the app with.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Link(String),
    /// A screen reader wants the tree, or does something in it.
    Access(accesskit_winit::Event),
    /// A second launch's request, handed over.
    Single(single::Request),
    /// The language and text size, as the daemon keeps them.
    Prefs(shell::Prefs),
    /// The shortcuts, as the daemon keeps them.
    Shortcuts(Box<skill_daemon_common::Shortcuts>),
    /// The engine that was not this app's has gone (or would not): start ours.
    EngineFreed(Result<(), String>),
}

impl From<accesskit_winit::Event> for AppEvent {
    fn from(e: accesskit_winit::Event) -> Self {
        AppEvent::Access(e)
    }
}

struct Args {
    route: Route,
    /// `--route` was given: open there, and don't jump to What's new.
    route_given: bool,
    /// `--route settings/<tab>`: the Settings tab to open on.
    settings_tab: Option<pages::settings::Tab>,
    snapshot: Option<std::path::PathBuf>,
    /// `--do`: what to press and type before the snapshot.
    steps: Vec<drive::Step>,
    size: (u32, u32),
    /// `--scale`: a picture's pixels to a point.
    scale: f32,
    /// Don't start the daemon in this process: use one already running.
    external_daemon: bool,
    /// `--headless`: the engine alone, no window.
    headless: bool,
    /// `--lang` (or `SKILL_LANG`) chose the language: the daemon's setting
    /// does not override it.
    lang_given: bool,
    /// The `neuroskill://` link the app was started with.
    link: Option<String>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        route: Route::Dashboard,
        route_given: false,
        settings_tab: None,
        snapshot: None,
        steps: Vec::new(),
        size: (1100, 720),
        scale: 1.0,
        external_daemon: false,
        headless: false,
        lang_given: std::env::var_os("SKILL_LANG").is_some(),
        link: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--route" => {
                let r = it.next().ok_or("--route needs a name")?;
                let (r, tab) = r.split_once('/').map_or((r.as_str(), None), |(a, b)| (a, Some(b)));
                args.route = Route::parse(r).ok_or_else(|| format!("unknown route {r:?}"))?;
                if let Some(tab) = tab.filter(|t| !t.is_empty()) {
                    let tab =
                        pages::settings::Tab::parse(tab).ok_or_else(|| format!("unknown settings tab {tab:?}"))?;
                    args.settings_tab = Some(tab);
                }
                args.route_given = true;
            }
            "--lang" => {
                let l = it.next().ok_or("--lang needs a code")?;
                if !i18n::set_language(&l) {
                    return Err(format!("no translation for {l:?}"));
                }
                args.lang_given = true;
            }
            "--snapshot" => args.snapshot = Some(it.next().ok_or("--snapshot needs a path")?.into()),
            "--do" => args
                .steps
                .push(drive::Step::parse(&it.next().ok_or("--do needs a step")?)?),
            "--size" => {
                let s = it.next().ok_or("--size needs WxH")?;
                let (w, h) = s.split_once('x').ok_or("--size is WxH")?;
                args.size = (
                    w.parse().map_err(|_| "bad width")?,
                    h.parse().map_err(|_| "bad height")?,
                );
            }
            "--scale" => {
                args.scale = it
                    .next()
                    .and_then(|s| s.parse().ok())
                    .filter(|s| (0.5..=4.0).contains(s))
                    .ok_or("--scale is 0.5 to 4")?;
            }
            "--external-daemon" => args.external_daemon = true,
            "--headless" => args.headless = true,
            // A `neuroskill://` link (a widget tap, a browser extension pairing):
            // Windows and Linux pass it as an argument; macOS as an Apple Event.
            link if single::is_link(link) => {
                args.route = single::deep_link(link).unwrap_or(Route::Dashboard);
                args.route_given = true;
                args.link = Some(link.to_string());
            }
            "-h" | "--help" => {
                println!(
                    "skill-app [--route NAME] [--lang CODE] [--external-daemon] [neuroskill://…] \
                     [--snapshot OUT.png [--size WxH] [--scale N] [--do STEP]…]\n\
                     skill-app --headless   the engine alone, no window: its HTTP API on \
                     SKILL_DAEMON_ADDR (127.0.0.1:18444); Ctrl-C stops it\n{}",
                    drive::USAGE
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    if args.headless && (args.snapshot.is_some() || args.external_daemon || args.route_given || args.link.is_some()) {
        return Err("--headless runs the engine alone: no window, route, link or snapshot".into());
    }
    if args.snapshot.is_none() && !args.steps.is_empty() {
        return Err("--do needs --snapshot".into());
    }
    Ok(args)
}

/// The bundle's resources (espeak data, NeuTTS samples, bundled TTS
/// weights): `Contents/Resources` in a macOS bundle, else `resources/` beside
/// the executable; `SKILL_RESOURCE_DIR` wins, as for the daemon on its own.
fn resource_dir() -> Option<std::path::PathBuf> {
    if let Some(d) = std::env::var_os("SKILL_RESOURCE_DIR") {
        return Some(d.into());
    }
    bundled_resources(&std::env::current_exe().ok()?)
}

/// The resources beside the executable `exe`.
fn bundled_resources(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    let dir = exe.parent()?;
    [dir.join("../Resources"), dir.join("resources")]
        .into_iter()
        .find(|d| d.is_dir())
        .and_then(|d| d.canonicalize().ok())
}

/// Tells the speech engine where its bundled files are, as the Tauri shell
/// does in its own process — the daemon now shares this one.
fn init_resources() {
    let Some(dir) = resource_dir() else { return };
    skill_tts::init_espeak_bundled_data_path(&dir);
    skill_tts::init_neutts_samples_dir(dir.join("neutts-samples"));
    skill_tts::init_tts_resource_dir(dir.clone());
    // SAFETY: first thing in `main`, before any other thread exists.
    unsafe { std::env::set_var("SKILL_RESOURCE_DIR", &dir) };
}

/// With `SKILL_STARTUP_TRACE` set, how long from the start each step of it
/// took (to stderr): to find what keeps the first window waiting.
fn startup(step: &str) {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let start = START.get_or_init(std::time::Instant::now);
    if *ON.get_or_init(|| std::env::var_os("SKILL_STARTUP_TRACE").is_some()) {
        eprintln!("startup {:>6.0} ms  {step}", start.elapsed().as_secs_f64() * 1e3);
    }
}

/// A Windows GUI program has no console of its own: started from one (cmd,
/// PowerShell), write `--help`, `--snapshot` reports and logs to it. Output
/// already redirected (a pipe, a file, ssh) keeps going there.
#[cfg(all(windows, not(debug_assertions)))]
fn attach_parent_console() {
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> isize;
        fn AttachConsole(pid: u32) -> i32;
    }
    // SAFETY: plain Win32 calls with constant arguments, before any other
    // thread exists. With no parent console AttachConsole fails, harmlessly.
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE) == 0 {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn main() {
    #[cfg(all(windows, not(debug_assertions)))]
    attach_parent_console();
    startup("main");
    // A mistake in how the UI is used (CSS it does not take): skipped and
    // logged in the app, a debug build too, rather than the window gone;
    // the tests and the driver still stop on it (see `drive`).
    threers::ui::mistake::set_panics(Some(false));
    // A panic leaves a report the next start offers to show.
    crash::install();
    threers::ui::mistake::set_hook(|what| log::warn!("{what}"));
    init_resources();
    // Settings shows (and opens) the engine's folder.
    shell::set_data_dir(skill_daemon::skill_data_dir());
    // Notifications are this app's (a bare binary shows none on macOS).
    #[cfg(target_os = "macos")]
    skill_daemon::set_notifier(mac_links::notify);
    // A click in a text field finds its letter with the painter's widths.
    threers::ui::fields::set_field_measure({
        let mut overlay = threers::overlay::Overlay::new(8, 8);
        move |text, style| {
            use threers::ui::TextMeasure;
            threers::ui::OverlayPainter::new(&mut overlay).measure(text, style).0
        }
    });
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    startup("resources");
    // The user's language, before `--lang` may name another.
    i18n::init();
    startup("language");
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("skill-app: {e}");
            std::process::exit(2);
        }
    };
    if args.headless {
        headless();
    }
    if let Some(path) = &args.snapshot {
        let made = if args.steps.is_empty() {
            snapshot(path, args.route, args.settings_tab, args.size)
        } else {
            drive::run(path, args.route, args.settings_tab, args.size, args.scale, &args.steps)
        };
        if let Err(e) = made {
            eprintln!("skill-app: {e}");
            std::process::exit(1);
        }
        return;
    }

    startup("arguments, language");
    let event_loop = EventLoop::<AppEvent>::with_user_event().build().expect("an event loop");
    let proxy = event_loop.create_proxy();
    // Text fields copy to and paste from the system clipboard (⌘C / ⌘V
    // with other apps), not only between the app's own fields. On the UI
    // thread, which this is.
    if let Err(e) = threers::ui::system_clipboard::install() {
        log::warn!("{e}; copy and paste stay within the app");
    }
    // macOS opens the app with links as Apple Events: take them from the start.
    #[cfg(target_os = "macos")]
    {
        let links = std::sync::Mutex::new(proxy.clone());
        mac_links::listen(move |url| {
            if single::is_link(&url)
                && let Ok(p) = links.lock()
            {
                let _ = p.send_event(AppEvent::Link(url));
            }
        });
    }

    // One app at a time: a second launch hands its request over and exits.
    let request = if let Some(link) = &args.link {
        single::Request::Link(link.clone())
    } else if args.route_given {
        single::Request::Open(args.route)
    } else {
        single::Request::Show
    };
    // After an update the new build starts while the old one shuts down.
    let relaunched = std::env::var_os(RELAUNCH_ENV).is_some();
    if let Ok(exe) = std::env::current_exe() {
        updater::cleanup(&exe);
    }
    let forward = proxy.clone();
    let _primary = match single::dir().map(|d| {
        single::claim(&d, request, relaunched, move |r| {
            let _ = forward.send_event(AppEvent::Single(r));
        })
    }) {
        Some(Ok(Some(p))) => Some(p),
        Some(Ok(None)) => {
            eprintln!("NeuroSkill is running already: it was asked to show its window.");
            return;
        }
        Some(Err(e)) => {
            log::warn!("single instance: {e}");
            None
        }
        None => None,
    };

    let daemon = if args.external_daemon {
        None
    } else {
        // The daemon used to run as a service of its own; one still
        // installed would hold the port the one inside the app needs.
        startup("single instance");
        // (the old service retired on the engine's own thread, not this one)
        match embedded::start() {
            Ok(d) => {
                startup("engine started");
                Some(d)
            }
            Err(e) => {
                eprintln!("skill-app: could not start the daemon: {e}");
                std::process::exit(1);
            }
        }
    };
    let mut app = App {
        route: args.route,
        check_whats_new: !args.route_given,
        settings_tab: args.settings_tab,
        proxy,
        window: None,
        satellites: vec![],
        desktop: None,
        shortcuts: None,
        focused: true,
        connected: false,
        daemon,
        quitting: None,
        update: desktop::UpdateStatus::Idle,
        available: None,
        relaunch: false,
        installer: None,
        lang_given: args.lang_given,
        close_window: false,
        quit: false,
        session_state: None,
        link: args.link.clone(),
    };
    event_loop.run_app(&mut app).expect("the event loop");
    // The daemon has shut down (`exiting`): run the update's installer, which
    // starts the new build itself…
    if let Some(installer) = &app.installer {
        if let Err(e) = std::process::Command::new(installer).args(["/S", "/RELAUNCH"]).spawn() {
            eprintln!("skill-app: starting the installer {}: {e}", installer.display());
        }
    // …or start the new build.
    } else if app.relaunch {
        match std::env::current_exe() {
            Ok(exe) => {
                if let Err(e) = std::process::Command::new(&exe).env(RELAUNCH_ENV, "1").spawn() {
                    eprintln!("skill-app: restarting {}: {e}", exe.display());
                }
            }
            Err(e) => eprintln!("skill-app: restarting: {e}"),
        }
    }
}

/// `--headless`: the engine alone — no window, tray, shortcuts or updates —
/// on a server, a Raspberry Pi over ssh, or under a service manager. Clients
/// use its HTTP API with the usual token; Ctrl-C or SIGTERM stop it the way
/// quitting the app does (the recording closed properly). It claims no single
/// instance: the app opened meanwhile uses this engine.
fn headless() -> ! {
    let daemon = match embedded::start() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("skill-app: could not start the engine: {e}");
            std::process::exit(1);
        }
    };
    eprintln!(
        "NeuroSkill {} without a window: the engine serves http://{} (Ctrl-C stops it)",
        env!("CARGO_PKG_VERSION"),
        skill_daemon::address()
    );
    match daemon.wait() {
        Ok(()) => std::process::exit(0),
        Err(e) => {
            eprintln!("skill-app: the engine did not start: {e}");
            std::process::exit(1);
        }
    }
}

/// Whether the colour theme `mode` (`system`, `light`, `dark`) draws light:
/// `system` follows the window's (the OS's) theme.
fn wants_light(mode: &str, window: Option<winit::window::Theme>) -> bool {
    match mode {
        "light" => true,
        "dark" => false,
        _ => window == Some(winit::window::Theme::Light),
    }
}

/// One poll of the daemon, one frame painted on the CPU, written as a PNG.
fn snapshot(
    path: &std::path::Path,
    route: Route,
    settings_tab: Option<pages::settings::Tab>,
    (w, h): (u32, u32),
) -> Result<(), String> {
    widgets::use_app_font();
    let mut ui = Ui::new();
    let mut input = Input::new();
    // What the page asks for goes here; reads are done in line below.
    let (tx, rx) = std::sync::mpsc::channel();
    let mut shell = Shell::build(&mut ui, &mut input, route, Some(tx));
    if let Some(tab) = settings_tab {
        crate::pages::settings::state_mut(&mut shell).update(pages::settings::Msg::Tab(tab));
    }
    // One poll, then what the screen reads when it opens, and what those
    // answers ask for next (a day's sessions after the days), a few rounds.
    // Only reads: an action is never taken for a picture.
    let client = DaemonClient::from_env();
    // The screen opens on the first answer, and asks for what it reads.
    shell.apply(&mut ui, &mut input, client.poll(&shell.needs()));
    let mut reads = pages::on_enter(route);
    if route == Route::Settings {
        reads.extend(crate::pages::settings::state_mut(&mut shell).on_enter());
    }
    for _ in 0..5 {
        let asked: Vec<_> = reads.drain(..).chain(rx.try_iter()).collect();
        let mut snap = client.poll(&shell.needs());
        let mut read_any = false;
        for r in asked {
            if let daemon::Request::Fetch(f) = r {
                read_any = true;
                match client.fetch(&f) {
                    Ok(got) => snap.fetched.push(got),
                    Err(e) => snap.action_error = Some(format!("{}: {e}", f.path())),
                }
            }
        }
        shell.apply(&mut ui, &mut input, snap);
        if !read_any {
            break;
        }
    }
    let mut overlay = threers::overlay::Overlay::new(w, h);
    ui.layout(w as f32, h as f32, &mut threers::ui::OverlayPainter::new(&mut overlay));
    let rgba = crate::widgets::picture(&ui, w, h);
    std::fs::write(path, threers::encode_png(w, h, &rgba)).map_err(|e| format!("{}: {e}", path.display()))?;
    println!(
        "wrote {} ({route:?}, daemon: {:?})",
        path.display(),
        shell.snapshot().connection
    );
    Ok(())
}

/// The longest a quit waits for the engine to shut down properly.
const QUIT_WAIT: Duration = Duration::from_secs(20);

struct App {
    /// ⌘W / Ctrl+W was pressed in the window being handled: it closes once
    /// its event is done (see `window_event`).
    close_window: bool,
    /// ⌘Q / Ctrl+Q was pressed: the app quits once the event is done.
    quit: bool,
    route: Route,
    /// The session's state as last polled (the widgets reload on a change).
    session_state: Option<String>,
    /// A `neuroskill://` link to act on once the window is up.
    link: Option<String>,
    /// Open on What's new if this version's notes were not seen.
    check_whats_new: bool,
    /// `--route settings/<tab>`.
    settings_tab: Option<pages::settings::Tab>,
    proxy: EventLoopProxy<AppEvent>,
    window: Option<MainWindow>,
    /// The windows of single screens open beside it.
    satellites: Vec<MainWindow>,
    /// The tray icon and global shortcuts, made once the loop runs (macOS
    /// wants them made on its main thread, inside the loop).
    desktop: Option<Desktop>,
    shortcuts: Option<skill_daemon_common::Shortcuts>,
    focused: bool,
    /// Was connected at the last poll: the shortcuts are read on each (re)connect.
    connected: bool,
    /// The daemon running in this process (none with `--external-daemon`).
    daemon: Option<embedded::Embedded>,
    /// Quitting since: the engine asked to stop, the window shows how it goes.
    quitting: Option<Instant>,
    update: desktop::UpdateStatus,
    /// The update the last check found.
    available: Option<updater::Update>,
    /// Restart into an installed update once the loop ends.
    relaunch: bool,
    /// An update's installer, to run once the app has quit.
    installer: Option<std::path::PathBuf>,
    /// The language came from the command line: keep it.
    lang_given: bool,
}

impl App {
    /// Registers the shortcuts for whether the window has focus.
    fn rebind(&mut self) {
        if let (Some(d), Some(s)) = (self.desktop.as_mut(), &self.shortcuts) {
            d.bind(desktop::bindings(s, self.focused));
        }
    }

    fn run(&mut self, target: &ActiveEventLoop, cmd: Command) {
        let Some(w) = self.window.as_mut() else { return };
        match cmd {
            // Cmd-Q: the engine asked to stop, the window kept and saying
            // what it does (closing the recording, stopping the model) till
            // it is done (about_to_wait exits then); again, at once.
            Command::Quit => {
                let embedded = self.daemon.as_ref().is_some_and(embedded::Embedded::running);
                if self.quitting.is_some() || !embedded {
                    target.exit();
                    return;
                }
                self.quitting = Some(Instant::now());
                if let Some(d) = self.daemon.as_mut() {
                    d.ask_stop();
                }
                w.shell.quitting = true;
                w.shell.update(&mut w.ui, &mut w.input);
                w.window.request_redraw();
                return;
            }
            Command::Daemon(r) => {
                w.shell.send(r);
                return;
            }
            Command::ToggleTheme => {
                // The other one of what is shown, kept in the daemon.
                let mode = if widgets::color::is_light() { "dark" } else { "light" };
                w.shell.send(daemon::Request::post(
                    "/v1/ui/theme",
                    serde_json::json!({ "value": mode }),
                ));
                self.apply_prefs(shell::Prefs {
                    theme: Some(mode.into()),
                    ..Default::default()
                });
                return;
            }
            Command::CheckUpdate => {
                self.check_update();
                return;
            }
            Command::InstallUpdate => {
                let Some(u) = self.available.clone() else { return };
                self.update = desktop::UpdateStatus::Installing;
                self.show_update();
                let proxy = self.proxy.clone();
                std::thread::spawn(move || {
                    let done = std::env::current_exe()
                        .map_err(|e| e.to_string())
                        .and_then(|exe| updater::download_and_install(&u, &exe));
                    let _ = proxy.send_event(AppEvent::UpdateInstalled(done));
                });
                return;
            }
            Command::Autostart(on) => {
                if let Err(e) = skill_autostart::set_enabled(desktop::AUTOSTART_NAME, on) {
                    log::warn!("launch at login: {e:#}");
                }
                if let Some(d) = self.desktop.as_mut() {
                    d.invalidate();
                    d.show(w.shell.snapshot(), &self.update);
                }
                return;
            }
            Command::Open(r) if shell::SATELLITES.contains(&r) => return self.open_satellite(target, r),
            Command::Open(r) => {
                w.shell.navigate(r);
                w.shell.update(&mut w.ui, &mut w.input);
            }
            Command::Link(url) => {
                w.shell.open_link(&url);
                w.shell.update(&mut w.ui, &mut w.input);
            }
            // The tray's click: a window in front and focused closes, as ⌘W;
            // one behind others (or hidden) comes forward, below.
            Command::Toggle
                if w.window.is_visible() == Some(true)
                    && w.window.is_minimized() != Some(true)
                    && w.window.has_focus() =>
            {
                self.close_main(target);
                return;
            }
            Command::Show | Command::Toggle => {}
        }
        w.window.set_visible(true);
        w.window.set_minimized(false);
        w.window.focus_window();
        #[cfg(target_os = "macos")]
        mac_links::bring_forward(&w.window);
        w.window.request_redraw();
    }

    /// Shows `self.update` in the tray.
    fn show_update(&mut self) {
        if let (Some(d), Some(w)) = (self.desktop.as_mut(), self.window.as_ref()) {
            d.show(w.shell.snapshot(), &self.update);
        }
        self.publish_info();
    }

    fn check_update(&mut self) {
        if matches!(
            self.update,
            desktop::UpdateStatus::Checking | desktop::UpdateStatus::Installing
        ) {
            return;
        }
        self.update = desktop::UpdateStatus::Checking;
        self.show_update();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let _ = proxy.send_event(AppEvent::UpdateChecked(updater::check(updater::channel())));
        });
    }

    /// Looks for updates on the daemon's interval (`0` = never), while
    /// "update automatically" is on.
    fn schedule_update_checks(&self) {
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            // Let the app and its daemon come up first.
            std::thread::sleep(Duration::from_secs(30));
            loop {
                let secs = DaemonClient::from_env()
                    .get::<serde_json::Value>("/v1/settings/update-check-interval")
                    .ok()
                    .and_then(|v| v["value"].as_u64())
                    .unwrap_or(skill_constants::UPDATER_CHECK_INTERVAL_SECS);
                if secs > 0 && updater::automatic() {
                    let found = updater::check(updater::channel());
                    if proxy.send_event(AppEvent::UpdateChecked(found)).is_err() {
                        return;
                    }
                }
                std::thread::sleep(Duration::from_secs(if secs > 0 { secs.max(600) } else { 3600 }));
            }
        });
    }

    /// Something a screen asked of the app.
    fn take_request(&mut self, target: &ActiveEventLoop, r: shell::AppRequest) {
        match r {
            shell::AppRequest::Prefs(p) => self.apply_prefs(p),
            shell::AppRequest::RefreshShortcuts => self.fetch_shortcuts(),
            shell::AppRequest::CheckUpdate => self.run(target, Command::CheckUpdate),
            shell::AppRequest::InstallUpdate => self.run(target, Command::InstallUpdate),
            shell::AppRequest::Autostart(on) => self.run(target, Command::Autostart(on)),
            shell::AppRequest::Open(target) => desktop::open(&target),
            shell::AppRequest::OpenWindow(r) => self.open_satellite(target, r),
            shell::AppRequest::TakeOverEngine => self.take_over_engine(),
            shell::AppRequest::ShowInHistory(path, start) => {
                if let Some(w) = self.window.as_mut() {
                    crate::pages::history::show(&mut w.shell, path, start);
                    w.shell.update(&mut w.ui, &mut w.input);
                }
                self.run(target, Command::Show);
            }
            shell::AppRequest::DismissCrash => {
                crash::dismiss();
                if let Some(w) = self.window.as_mut() {
                    w.shell.app_info.crashed = None;
                    w.window.request_redraw();
                }
            }
            shell::AppRequest::Quit => self.run(target, Command::Quit),
            shell::AppRequest::ResetWindows => {
                places::reset();
                // Those open: beside the main window, at their first size.
                let at = (self.window.as_ref()).and_then(|w| {
                    w.window
                        .outer_position()
                        .ok()
                        .map(|p| p.to_logical::<f64>(w.window.scale_factor()))
                });
                for (k, l) in self.satellites.iter().enumerate() {
                    let size = match l.shell.route {
                        Route::FocusTimer => (520.0, 680.0),
                        Route::Signal => (900.0, 760.0),
                        _ => (560.0, 520.0),
                    };
                    let _ = l
                        .window
                        .request_inner_size(winit::dpi::LogicalSize::new(size.0, size.1));
                    if let Some(at) = at {
                        let step = 40.0 * (k as f64 + 1.0);
                        l.window
                            .set_outer_position(winit::dpi::LogicalPosition::new(at.x + step, at.y + step));
                    }
                }
            }
            shell::AppRequest::CloseWindow(r) => {
                if let Some(i) = self.satellites.iter().position(|w| w.shell.route == r) {
                    self.close_satellite(i);
                }
            }
        }
        self.publish_info();
    }

    /// Uses the prefs given: the language and the colours (theme, accent,
    /// contrast) rebuild the shell (every word and colour on screen is drawn
    /// in them), the size zooms the window.
    fn apply_prefs(&mut self, p: shell::Prefs) {
        let shell::Prefs {
            language,
            scale,
            theme,
            accent,
            high_contrast,
            glass,
        } = p;
        let Some(w) = self.window.as_mut() else { return };
        if let Some(pct) = scale {
            w.zoom = (pct.clamp(50, 200) as f32) / 100.0;
            w.shell.app_info.scale = pct;
        }
        if let Some(mode) = theme.filter(|m| !m.is_empty()) {
            w.shell.app_info.theme = mode;
        }
        // The frame (its buttons, its shadow) as the app; with the system,
        // the system's to say.
        let mode = w.shell.app_info.theme.as_str();
        w.window.set_theme(match mode {
            "light" => Some(winit::window::Theme::Light),
            "dark" => Some(winit::window::Theme::Dark),
            _ => None,
        });
        let light = wants_light(mode, w.system);
        let mut recolour = light != widgets::color::is_light();
        widgets::color::set_light(light);
        if let Some(a) = accent.filter(|a| *a != widgets::color::accent())
            && widgets::color::set_accent(&a)
        {
            w.shell.app_info.accent = a;
            recolour = true;
        }
        if let Some(on) = glass {
            w.shell.app_info.glass = on;
            if widgets::color::glass_able() && on != widgets::color::is_glass() {
                widgets::color::set_glass(on);
                recolour = true;
            }
        }
        if let Some(on) = high_contrast.filter(|on| *on != widgets::color::is_high_contrast()) {
            widgets::color::set_high_contrast(on);
            w.shell.app_info.high_contrast = on;
            recolour = true;
        }
        let relanguage = language
            .filter(|l| !l.is_empty() && *l != i18n::language())
            .is_some_and(|lang| i18n::set_language(&lang));
        if relanguage || recolour {
            // (what had the focus has it again in the window built anew)
            let focus = w.shell.focus_place(&w.ui, &w.input);
            // (and what was scrolled, scrolled as far)
            let scrolled = app_shell::scroll_places(&w.ui);
            let (route, tab) = (w.shell.route, crate::pages::settings::state_mut(&mut w.shell).tab);
            let worker = w.shell.worker();
            let info = w.shell.app_info.clone();
            // (a timer running goes on)
            let timer = std::mem::take(crate::pages::focus_timer::state_mut(&mut w.shell));
            w.ui = Ui::new();
            w.input = Input::new();
            // The pass's painter keeps the faces it was made with: made
            // again, it has the new language's.
            w.pass = None;
            w.shell = Shell::build(&mut w.ui, &mut w.input, route, worker);
            w.shell.msg(pages::settings::Msg::Tab(tab));
            w.shell.own_windows = true;
            *crate::pages::focus_timer::state_mut(&mut w.shell) = timer;
            w.shell.set_info(&mut w.ui, &mut w.input, info);
            w.shell.update(&mut w.ui, &mut w.input);
            if let Some(f) = focus {
                w.shell.restore_focus(&mut w.ui, &mut w.input, f);
            }
            w.shell.pending_scroll = scrolled;
            if let Some(d) = self.desktop.as_mut() {
                d.invalidate();
            }
        }
        // (the theme's menu ticks the one in use)
        let info = w.shell.app_info.clone();
        w.shell.set_info(&mut w.ui, &mut w.input, info);
        // The bar grows with the text; the window's buttons do not.
        w.frame = titlebar::TitleBar::new(shell::TITLE_BAR * w.zoom);
        w.fit_title_bar();
        w.window.request_redraw();
        // The other windows in the same, what is in them kept.
        let (zoom, worker, theme) = (w.zoom, w.shell.worker(), w.window.theme());
        for l in &mut self.satellites {
            let typed = std::mem::take(crate::pages::label_entry::state_mut(&mut l.shell));
            let timer = std::mem::take(crate::pages::focus_timer::state_mut(&mut l.shell));
            let route = l.shell.route;
            l.zoom = zoom;
            l.window.set_theme(theme);
            (l.ui, l.input, l.pass) = (Ui::new(), Input::new(), None);
            l.shell = Shell::build_satellite(&mut l.ui, &mut l.input, route, worker.clone());
            *crate::pages::label_entry::state_mut(&mut l.shell) = typed;
            *crate::pages::focus_timer::state_mut(&mut l.shell) = timer;
            l.shell.redraw(&mut l.ui, &mut l.input);
            l.frame = titlebar::TitleBar::new(shell::TITLE_BAR * zoom);
            l.fit_title_bar();
            l.window.request_redraw();
        }
    }

    /// Stops the engine on this app's address that is not its own (an
    /// older NeuroSkill's: asked to end, as quitting it would), then starts
    /// this app's once the address is free. Off the window's thread.
    fn take_over_engine(&mut self) {
        let Some(w) = self.window.as_mut() else { return };
        if w.shell.app_info.taking_over {
            return;
        }
        w.shell.app_info.taking_over = true;
        w.window.request_redraw();
        let base = DaemonClient::from_env().base_url().to_string();
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new()
            .name("engine-takeover".into())
            .spawn(move || {
                let freed = engine::free_address(&base);
                let _ = proxy.send_event(AppEvent::EngineFreed(freed));
            });
    }

    /// The window of one screen, in front; opened if it is not yet.
    fn open_satellite(&mut self, target: &ActiveEventLoop, route: Route) {
        let open = |w: &MainWindow| w.shell.route == route;
        if !self.satellites.iter().any(open) {
            let Some(main) = self.window.as_mut() else { return };
            let (width, height) = match route {
                Route::FocusTimer => (520.0, 680.0),
                Route::Signal => (900.0, 760.0),
                Route::WhatsNew => (620.0, 700.0),
                _ => (560.0, 520.0),
            };
            // Where it was last, if that is still on a screen.
            let screens: Vec<(f64, f64, f64, f64)> = target
                .available_monitors()
                .map(|m| {
                    let s = m.scale_factor();
                    let (p, z) = (m.position().to_logical::<f64>(s), m.size().to_logical::<f64>(s));
                    (p.x, p.y, z.width, z.height)
                })
                .collect();
            let last = places::load(route.web_route()).filter(|p| places::on_a_screen(p, &screens));
            let (width, height) = last.map_or((width, height), |p| (p.width, p.height));
            let mut attributes = Window::default_attributes();
            if let Some(p) = last {
                attributes = attributes.with_position(winit::dpi::LogicalPosition::new(p.x, p.y));
            }
            let attributes = titlebar::invisible(
                attributes
                    .with_title(route.title())
                    .with_theme(main.window.theme())
                    .with_inner_size(winit::dpi::LogicalSize::new(width, height))
                    .with_min_inner_size(winit::dpi::LogicalSize::new(420, 400))
                    .with_visible(false)
                    .with_transparent(widgets::color::glass_able()),
            );
            let window = match target.create_window(attributes) {
                Ok(w) => Arc::new(w),
                Err(e) => return log::warn!("the window of {route:?}: {e}"),
            };
            let mut renderer = match WindowRenderer::with_backend_lazy(window.clone(), WindowBackend::Wgpu) {
                Ok(r) => r,
                Err(e) => return log::warn!("the window of {route:?}: {e}"),
            };
            renderer.set_blend_space(widgets::BLEND);
            // Glass as the main window is.
            #[cfg(target_os = "macos")]
            if widgets::color::glass_able() && renderer.set_transparent(true) {
                mac_links::frost(&window);
            }
            live_resize::in_step(&window);
            let access = accesskit_winit::Adapter::with_event_loop_proxy(target, &window, self.proxy.clone());
            window.set_visible(true);
            let (mut ui, mut input) = (Ui::new(), Input::new());
            let mut shell = Shell::build_satellite(&mut ui, &mut input, route, main.shell.worker());
            // The timer is this window's while it is open, running or not.
            if route == Route::FocusTimer {
                *crate::pages::focus_timer::state_mut(&mut shell) =
                    std::mem::take(crate::pages::focus_timer::state_mut(&mut main.shell));
                shell.redraw(&mut ui, &mut input);
            }
            let mut w = MainWindow {
                window,
                access,
                frame: titlebar::TitleBar::new(shell::TITLE_BAR * main.zoom),
                system: main.system,
                renderer,
                pass: None,
                ui,
                input,
                shell,
                cursor: (0.0, 0.0),
                pressed: false,
                modifiers: ModifiersState::empty(),
                start: Instant::now(),
                zoom: main.zoom,
                occluded: false,
                retry: None,
            };
            w.fit_title_bar();
            self.satellites.push(w);
        }
        if let Some(w) = self.satellites.iter().find(|w| open(w)) {
            w.window.focus_window();
            #[cfg(target_os = "macos")]
            mac_links::bring_forward(&w.window);
            w.window.request_redraw();
        }
    }

    /// Closes a window of one screen; a timer in it goes on in the main one.
    fn close_satellite(&mut self, i: usize) {
        let mut closed = self.satellites.swap_remove(i);
        // Where it was: it opens there next time.
        let scale = closed.window.scale_factor();
        if let Ok(at) = closed.window.outer_position() {
            let (at, size) = (
                at.to_logical::<f64>(scale),
                closed.window.inner_size().to_logical::<f64>(scale),
            );
            places::save(
                closed.shell.route.web_route(),
                places::Place {
                    x: at.x,
                    y: at.y,
                    width: size.width,
                    height: size.height,
                },
            );
        }
        if closed.shell.route == Route::FocusTimer
            && let Some(w) = self.window.as_mut()
        {
            *crate::pages::focus_timer::state_mut(&mut w.shell) =
                std::mem::take(crate::pages::focus_timer::state_mut(&mut closed.shell));
            w.window.request_redraw();
        }
    }

    /// Tells screens what the app knows (updates, launch at login).
    fn publish_info(&mut self) {
        let Some(w) = self.window.as_mut() else { return };
        let info = &mut w.shell.app_info;
        info.update = match &self.update {
            desktop::UpdateStatus::Idle => String::new(),
            desktop::UpdateStatus::Checking => i18n::t("app.tray.checking"),
            desktop::UpdateStatus::UpToDate => i18n::t("app.tray.upToDate"),
            desktop::UpdateStatus::Available(v) => i18n::tf("app.updateReady", &[("v", v)]),
            desktop::UpdateStatus::Installing => i18n::t("app.tray.installing"),
            desktop::UpdateStatus::Failed(e) => i18n::tf("app.updateFailed", &[("e", e)]),
        };
        info.update_available = match &self.update {
            desktop::UpdateStatus::Available(v) => Some(v.clone()),
            _ => None,
        };
        info.autostart = skill_autostart::is_enabled(desktop::AUTOSTART_NAME);
        // The ⋯ menu's update and launch-at-login lines say what is so now.
        let info = info.clone();
        w.shell.set_info(&mut w.ui, &mut w.input, info);
        w.window.request_redraw();
    }

    /// Reads the language and text size kept in the daemon, off the loop.
    fn fetch_prefs(&self) {
        let proxy = self.proxy.clone();
        let lang_given = self.lang_given;
        std::thread::spawn(move || {
            let client = DaemonClient::from_env();
            let value = |path: &str| client.get::<serde_json::Value>(path).ok().map(|v| v["value"].clone());
            let language = if lang_given {
                None
            } else {
                value("/v1/ui/language").and_then(|v| v.as_str().map(str::to_string))
            };
            let scale = value("/v1/ui/scale").and_then(|v| v.as_u64());
            let text = |path: &str| value(path).and_then(|v| v.as_str().map(str::to_string));
            let _ = proxy.send_event(AppEvent::Prefs(shell::Prefs {
                language,
                scale,
                theme: text("/v1/ui/theme"),
                accent: text("/v1/ui/accent-color"),
                high_contrast: value("/v1/ui/high-contrast").and_then(|v| v.as_bool()),
                glass: value("/v1/ui/glass").and_then(|v| v.as_bool()),
            }));
        });
    }

    /// Reads the shortcuts from the daemon, off the event loop.
    fn fetch_shortcuts(&self) {
        let proxy = self.proxy.clone();
        std::thread::spawn(move || match DaemonClient::from_env().get("/v1/settings/shortcuts") {
            Ok(s) => {
                let _ = proxy.send_event(AppEvent::Shortcuts(Box::new(s)));
            }
            Err(e) => log::warn!("shortcuts: {e}"),
        });
    }
}

/// The window and everything drawn in it.
struct MainWindow {
    window: Arc<Window>,
    /// What screen readers are told of it.
    access: accesskit_winit::Adapter,
    /// The app's bar in the title bar's place.
    frame: titlebar::TitleBar,
    /// Light or dark, as the OS is (whatever this window is).
    system: Option<winit::window::Theme>,
    /// threers' window renderer (the surface and its device): the UI is
    /// drawn into each frame it presents.
    renderer: WindowRenderer,
    /// Made on the first frame, from the renderer's device.
    pass: Option<UiPass>,
    ui: Ui,
    input: Input<Shell>,
    shell: Shell,
    cursor: (f32, f32),
    /// A button of the pointer is held (what it drags follows it).
    pressed: bool,
    modifiers: ModifiersState,
    start: Instant,
    /// The text size: UI units per logical pixel (the daemon's `ui_scale_pct`).
    zoom: f32,
    /// Hidden (covered, minimised, another Space): macOS gives it no
    /// drawable, so nothing is drawn until it shows again.
    occluded: bool,
    /// A frame skipped (no drawable): when to try again, rather than at once
    /// (which spun the main thread at 100 %).
    retry: Option<Instant>,
}

impl MainWindow {
    /// The window's own buttons in the app's bar, and the room they need.
    fn fit_title_bar(&mut self) {
        let bar = self.shell.title_bar;
        // (the tabs, or a window's name, in the window's middle)
        self.frame.fit_centred(&self.window, &mut self.ui, bar, self.zoom, 12.0);
    }

    /// Physical pixels per UI unit: the display's scale and the text size.
    fn scale(&self) -> f32 {
        self.window.scale_factor() as f32 * self.zoom
    }
}

impl ApplicationHandler<AppEvent> for App {
    fn resumed(&mut self, target: &ActiveEventLoop) {
        startup("event loop running");
        if self.window.is_some() {
            return;
        }
        let proxy = self.proxy.clone();
        desktop::forward_events(move |e| {
            let _ = proxy.send_event(AppEvent::Os(e));
        });
        #[cfg(target_os = "macos")]
        {
            let proxy = std::sync::Mutex::new(self.proxy.clone());
            mac_links::on_reopen(move || {
                if let Ok(p) = proxy.lock() {
                    let _ = p.send_event(AppEvent::Single(single::Request::Show));
                }
            });
        }
        let mut d = Desktop::new();
        d.bind(desktop::bindings(&Default::default(), false));
        self.desktop = Some(d);
        self.schedule_update_checks();
        let attributes = Window::default_attributes()
            .with_title("NeuroSkill")
            .with_inner_size(winit::dpi::LogicalSize::new(1100, 720))
            .with_min_inner_size(winit::dpi::LogicalSize::new(640, 420));
        // (screen readers are told of it before it shows)
        let attributes = titlebar::invisible(attributes).with_visible(false);
        // Frosted glass on a Mac that does not ask for less transparency.
        #[cfg(target_os = "macos")]
        let glass = std::env::var_os("SKILL_NO_GLASS").is_none() && !mac_links::reduce_transparency();
        #[cfg(not(target_os = "macos"))]
        let glass = false;
        // (see-through whenever it can be: glass is then a choice, on and
        // off at once; opaque colours over it look as an opaque window)
        widgets::color::set_glass_able(glass);
        widgets::color::set_glass(true);
        let attributes = attributes.with_transparent(glass);
        let window = Arc::new(target.create_window(attributes).expect("a window"));
        startup("window made");
        let access = accesskit_winit::Adapter::with_event_loop_proxy(target, &window, self.proxy.clone());
        window.set_visible(true);
        let frame = titlebar::TitleBar::new(shell::TITLE_BAR);
        frame.place_buttons(&window);
        let system = target.system_theme().or(window.theme());
        // wgpu: threers' native Metal backend draws scenes, not a UiPass.
        let mut renderer = match WindowRenderer::with_backend_lazy(window.clone(), WindowBackend::Wgpu) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("skill-app: no GPU for the window: {e}");
                target.exit();
                return;
            }
        };
        startup("renderer made");
        // Washes and tints mixed as the web app's (CSS's): see `widgets::BLEND`.
        renderer.set_blend_space(widgets::BLEND);
        if glass && !renderer.set_transparent(true) {
            eprintln!("glass: the window cannot be see-through here");
            widgets::color::set_glass_able(false);
        }
        // (after the renderer: it makes the layer the blur goes under)
        #[cfg(target_os = "macos")]
        if widgets::color::glass_able() {
            mac_links::frost(&window);
        }
        live_resize::in_step(&window);
        // Emoji in colour (the flag beside each language's name, ⏱ and the
        // like), before the first painter is made; read from the font as
        // they are drawn.
        widgets::use_app_font();
        // Until the daemon says otherwise, the theme is the system's.
        widgets::color::set_light(wants_light("system", system));
        let mut ui = Ui::new();
        let mut input = Input::new();
        let proxy = self.proxy.clone();
        let events_proxy = proxy.clone();
        events::spawn(DaemonClient::from_env().base_url().to_string(), move |e| {
            events_proxy.send_event(AppEvent::DaemonEvent(Box::new(e))).is_ok()
        });
        let streams = proxy.clone();
        let worker = daemon::spawn_worker(
            DaemonClient::from_env(),
            POLL_INTERVAL,
            move |snap| proxy.send_event(AppEvent::Daemon(Box::new(snap))).is_ok(),
            move |s| {
                let _ = streams.send_event(AppEvent::Stream(s));
            },
        );
        let mut shell = Shell::build(&mut ui, &mut input, self.route, Some(worker));
        shell.own_windows = true;
        if let Some(tab) = self.settings_tab {
            shell.msg(pages::settings::Msg::Tab(tab));
        }
        if self.check_whats_new {
            shell.check_whats_new();
        }
        if let Some(link) = self.link.take() {
            shell.open_link(&link);
        }

        startup("shell built");
        // Stopped on a mistake last time: offered to show (on Live).
        shell.app_info.crashed = crash::pending().map(|p| p.display().to_string());
        frame.fit_centred(&window, &mut ui, shell.title_bar, 1.0, 12.0);
        window.request_redraw();
        self.window = Some(MainWindow {
            window,
            access,
            frame,
            system,
            renderer,
            pass: None,
            ui,
            input,
            shell,
            cursor: (0.0, 0.0),
            pressed: false,
            modifiers: ModifiersState::empty(),
            start: Instant::now(),
            zoom: 1.0,
            occluded: false,
            retry: None,
        });
        #[cfg(target_os = "macos")]
        if let Some(w) = &self.window {
            mac_links::bring_forward(&w.window);
        }
        self.publish_info();
    }

    /// Woken for a deadline the shell set (a debounced search): run it.
    fn new_events(&mut self, _: &ActiveEventLoop, cause: StartCause) {
        if !matches!(cause, StartCause::ResumeTimeReached { .. }) {
            return;
        }
        for w in self.window.iter_mut().chain(&mut self.satellites) {
            let retry = w.retry.is_some_and(|at| at <= Instant::now());
            if retry {
                w.retry = None;
            }
            if w.shell.update(&mut w.ui, &mut w.input) || retry {
                w.window.request_redraw();
            }
        }
    }

    /// Quit, from wherever: the daemon in this process shuts down properly
    /// (clients told, LLM stopped, the recording session ended) first.
    fn exiting(&mut self, _: &ActiveEventLoop) {
        // Gone at once: the wait below is for the engine, not the screen.
        for w in self
            .window
            .iter()
            .map(|w| &w.window)
            .chain(self.satellites.iter().map(|w| &w.window))
        {
            w.set_visible(false);
        }
        if let Some(mut d) = self.daemon.take() {
            d.stop(Duration::from_secs(20));
        }
    }

    fn about_to_wait(&mut self, target: &ActiveEventLoop) {
        // Quitting: gone once the engine is (or after `QUIT_WAIT` at most),
        // the card's step brought up to date meanwhile.
        if let Some(at) = self.quitting {
            let done = self.daemon.as_ref().is_none_or(embedded::Embedded::finished);
            if done || at.elapsed() > QUIT_WAIT {
                target.exit();
                return;
            }
            if let Some(w) = self.window.as_mut()
                && w.shell.update(&mut w.ui, &mut w.input)
            {
                w.window.request_redraw();
            }
            target.set_control_flow(ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(100)));
            return;
        }
        // The streams' events of this turn, shown at once.
        if let Some(w) = self.window.as_mut()
            && w.shell.take_streamed_since()
            && w.shell.update(&mut w.ui, &mut w.input)
        {
            w.window.request_redraw();
        }
        // What screens asked of the app during these events.
        let asked: Vec<_> = (self.window.iter_mut().chain(&mut self.satellites))
            .flat_map(|w| w.shell.take_app_requests())
            .collect();
        for r in asked {
            self.take_request(target, r);
        }
        let deadline = (self.window.iter().chain(&self.satellites))
            .flat_map(|w| [w.shell.deadline(), w.retry])
            .flatten()
            .min();
        target.set_control_flow(deadline.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }

    fn user_event(&mut self, target: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::Daemon(snap) => {
                let connected = snap.connection == Connection::Connected;
                if connected && !self.connected {
                    startup("engine answered");
                    self.fetch_shortcuts();
                    self.fetch_prefs();
                }
                self.connected = connected;
                // Answered, but not by this app's engine (it could not take
                // the address): another NeuroSkill's.
                let foreign = (connected && self.daemon.as_ref().is_some_and(|d| !d.running())).then(|| {
                    snap.version
                        .as_ref()
                        .map(|v| v.daemon_version.clone())
                        .unwrap_or_default()
                });
                if let Some(w) = self.window.as_mut()
                    && w.shell.app_info.foreign_engine != foreign
                {
                    w.shell.app_info.foreign_engine = foreign;
                }
                if let Some(d) = self.desktop.as_mut() {
                    d.show(&snap, &self.update);
                }
                // The desktop widgets show the session: tell them when it
                // starts, stops or reconnects.
                let session = snap.status.as_ref().map(|s| s.state.clone());
                if session != self.session_state {
                    #[cfg(target_os = "macos")]
                    if self.session_state.is_some() {
                        mac_links::reload_widgets();
                    }
                    self.session_state = session;
                }
                for w in self.window.iter_mut().chain(&mut self.satellites) {
                    if w.shell.apply(&mut w.ui, &mut w.input, (*snap).clone()) {
                        w.window.request_redraw();
                    }
                }
            }
            AppEvent::UpdateChecked(found) => {
                self.update = match &found {
                    Ok(Some(u)) => desktop::UpdateStatus::Available(u.version.to_string()),
                    Ok(None) => desktop::UpdateStatus::UpToDate,
                    Err(e) => {
                        log::warn!("update check: {e}");
                        desktop::UpdateStatus::Failed(e.clone())
                    }
                };
                self.available = found.ok().flatten();
                self.show_update();
            }
            AppEvent::UpdateInstalled(done) => match done {
                Ok(updater::Installed::Swapped) => {
                    self.relaunch = true;
                    target.exit();
                }
                Ok(updater::Installed::Installer(path)) => {
                    self.installer = Some(path);
                    target.exit();
                }
                Err(e) => {
                    log::warn!("update install: {e}");
                    self.update = desktop::UpdateStatus::Failed(e);
                    self.show_update();
                }
            },
            AppEvent::Link(url) => {
                if self.window.is_none() {
                    // Before the window: act on it once there is one.
                    self.link = Some(url);
                } else {
                    self.run(target, Command::Link(url));
                }
            }
            AppEvent::Access(e) => {
                for w in self.window.iter_mut().chain(&mut self.satellites) {
                    if w.window.id() == e.window_id {
                        w.access(&e.window_event);
                    }
                }
            }
            AppEvent::Single(r) => {
                let cmd = match r {
                    single::Request::Show => Command::Show,
                    single::Request::Open(route) => Command::Open(route),
                    single::Request::Link(url) => Command::Link(url),
                };
                self.run(target, cmd);
            }
            AppEvent::DaemonEvent(e) => {
                // What needs doing (the headset slipped, its battery low),
                // said by the system while the window is not in front.
                if e.r#type == "toast"
                    && matches!(e.payload["level"].as_str(), Some("warning" | "error"))
                    && !self.focused
                {
                    let (title, body) = (e.payload["title"].as_str(), e.payload["message"].as_str());
                    skill_daemon::show_notification(title.unwrap_or("NeuroSkill"), body.unwrap_or(""));
                }
                if let Some(w) = self.window.as_mut()
                    && w.shell.event(&mut w.ui, &mut w.input, &e)
                {
                    w.window.request_redraw();
                }
            }
            // (taken in only: the page is updated once for all that came,
            // in about_to_wait, never once per event on the main thread)
            AppEvent::Stream(s) => {
                if let Some(w) = self.window.as_mut() {
                    w.shell.take_streamed(&s);
                }
            }
            AppEvent::Prefs(p) => self.apply_prefs(p),
            AppEvent::EngineFreed(freed) => {
                if let Err(e) = &freed {
                    log::warn!("taking over the engine: {e}");
                }
                match embedded::start() {
                    Ok(d) => self.daemon = Some(d),
                    Err(e) => log::warn!("starting the engine: {e}"),
                }
                if let Some(w) = self.window.as_mut() {
                    w.shell.app_info.taking_over = false;
                    w.window.request_redraw();
                }
            }
            AppEvent::Shortcuts(s) => {
                self.shortcuts = Some(*s);
                self.rebind();
            }
            AppEvent::Os(e) => {
                let cmd = match e {
                    desktop::OsEvent::Menu(id) => desktop::command(&id),
                    desktop::OsEvent::HotKey(id) => self.desktop.as_ref().and_then(|d| d.hotkey(id)),
                };
                if let Some(cmd) = cmd {
                    self.run(target, cmd);
                }
            }
        }
    }

    fn window_event(&mut self, target: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let satellite = self.satellites.iter().position(|w| w.window.id() == id);
        let Some(i) = satellite else {
            self.event_of_window(target, event);
            // ⌘W in the main window: as its close button.
            if std::mem::take(&mut self.close_window) {
                self.close_main(target);
            }
            if std::mem::take(&mut self.quit) {
                self.run(target, Command::Quit);
            }
            return;
        };
        match event {
            WindowEvent::CloseRequested => self.close_satellite(i),
            // Of the main window's: the others follow it.
            WindowEvent::ThemeChanged(_) => {}
            // One window's events at a time, the same way for each.
            event => {
                let mut one = Some(self.satellites.remove(i));
                std::mem::swap(&mut self.window, &mut one);
                self.event_of_window(target, event);
                std::mem::swap(&mut self.window, &mut one);
                self.satellites.extend(one);
                // ⌘W in it: as its close button (it went back in last).
                if std::mem::take(&mut self.close_window) {
                    self.close_satellite(self.satellites.len() - 1);
                }
                if std::mem::take(&mut self.quit) {
                    self.run(target, Command::Quit);
                }
            }
        }
    }
}

impl App {
    /// The main window's close: with a tray icon the app lives on in the
    /// menu bar, as the Tauri app does (Quit is in the tray menu); else it quits.
    fn close_main(&mut self, target: &ActiveEventLoop) {
        if self.desktop.as_ref().is_some_and(Desktop::has_tray) {
            if let Some(w) = self.window.as_ref() {
                w.window.set_visible(false);
            }
        } else {
            target.exit();
        }
    }

    fn event_of_window(&mut self, target: &ActiveEventLoop, event: WindowEvent) {
        // The window's buttons kept in the bar, and the bar round them.
        if let Some(w) = self.window.as_mut()
            && w.frame.on_window_event(&w.window, &event)
        {
            w.fit_title_bar();
        }
        // The OS switched between light and dark: a `system` theme follows.
        // (Of a theme set on the window it says so too: that is not the OS.)
        if let WindowEvent::ThemeChanged(_) = event {
            if let Some(w) = self.window.as_mut() {
                w.system = target.system_theme().or(w.system);
            }
            self.apply_prefs(shell::Prefs::default());
            return;
        }
        // Hidden, nothing to draw on; shown again, draw what it missed.
        if let WindowEvent::Occluded(hidden) = event {
            log::debug!("occluded: {hidden}");
            if let Some(w) = self.window.as_mut() {
                w.occluded = hidden;
                if !hidden {
                    w.retry = None;
                    w.window.request_redraw();
                }
            }
            return;
        }
        if let WindowEvent::Focused(f) = event {
            self.focused = f;
            self.rebind();
            if let (true, Some(w)) = (f, self.window.as_ref()) {
                w.shell.refocused();
            }
            return;
        }
        let Some(w) = self.window.as_mut() else { return };
        w.access.process_event(&w.window, &event);
        let scale = w.scale();
        let ui_event = match event {
            WindowEvent::CloseRequested => {
                self.close_main(target);
                return;
            }
            WindowEvent::Resized(size) => {
                w.renderer.resize(size.width, size.height);
                // Drawn before the new size shows, not a frame after.
                w.redraw();
                None
            }
            WindowEvent::DroppedFile(path) => {
                if w.shell.dropped(&mut w.ui, &mut w.input, &path) {
                    w.window.request_redraw();
                }
                return;
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                w.window.request_redraw();
                None
            }
            WindowEvent::RedrawRequested => {
                w.redraw();
                return;
            }
            WindowEvent::ModifiersChanged(m) => {
                w.modifiers = m.state();
                // (a press carries them: Shift-click extends a selection)
                let held = m.state();
                w.input.set_modifiers(threers::ui::KeyModifiers {
                    shift: held.shift_key(),
                    control: held.control_key(),
                    alt: held.alt_key(),
                    meta: held.super_key(),
                });
                None
            }
            WindowEvent::CursorMoved { position, .. } => {
                w.cursor = (position.x as f32 / scale, position.y as f32 / scale);
                Some(UiEvent::PointerMove {
                    x: w.cursor.0,
                    y: w.cursor.1,
                })
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => PointerButton::Primary,
                    MouseButton::Right => PointerButton::Secondary,
                    MouseButton::Middle => PointerButton::Middle,
                    _ => return,
                };
                let (x, y) = w.cursor;
                w.pressed = state == ElementState::Pressed;
                if state == ElementState::Pressed
                    && button == PointerButton::Primary
                    && w.frame.press_at(&w.window, &w.ui, w.shell.title_bar, x, y)
                {
                    return;
                }
                Some(match state {
                    ElementState::Pressed => UiEvent::PointerDown { x, y, button },
                    ElementState::Released => UiEvent::PointerUp { x, y, button },
                })
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (-x * 40.0, -y * 40.0),
                    MouseScrollDelta::PixelDelta(p) => (-p.x as f32 / scale, -p.y as f32 / scale),
                };
                let (x, y) = w.cursor;
                Some(UiEvent::Wheel { x, y, dx, dy })
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                // Recording a shortcut: the chord is the shortcut, not a command.
                if crate::pages::settings::state_mut(&mut w.shell)
                    .shortcuts
                    .recording
                    .is_some()
                {
                    use pages::settings::{Msg as S, shortcuts};
                    let name = key_name(&event.logical_key);
                    let m = &w.modifiers;
                    let msg = match name.as_deref() {
                        Some("Escape") => Some(shortcuts::Msg::Cancel),
                        Some("Backspace" | "Delete") => Some(shortcuts::Msg::Pressed(String::new())),
                        Some(k) => {
                            shortcuts::accelerator(k, m.shift_key(), m.control_key(), m.alt_key(), m.super_key())
                                .map(shortcuts::Msg::Pressed)
                        }
                        // A modifier alone: wait for the rest of the chord.
                        None => None,
                    };
                    if let Some(msg) = msg {
                        w.shell.msg(S::Shortcuts(msg));
                        w.shell.update(&mut w.ui, &mut w.input);
                        w.window.request_redraw();
                    }
                    return;
                }
                // The reaction-time task: any key answers; Esc stops it.
                if w.shell.route == Route::Settings
                    && crate::pages::settings::state_mut(&mut w.shell).validation.pvt_running()
                {
                    use pages::settings::{Msg as S, validation::Msg as V};
                    let msg = match key_name(&event.logical_key).as_deref() {
                        Some("Escape") => Some(V::PvtClose),
                        Some(_) if !event.repeat => Some(V::PvtRespond),
                        _ => None,
                    };
                    if let Some(msg) = msg {
                        w.shell.msg(S::Validation(msg));
                        w.shell.update(&mut w.ui, &mut w.input);
                        w.window.request_redraw();
                    }
                    return;
                }
                let command = w.modifiers.super_key() || w.modifiers.control_key();
                // ⌘W / Ctrl+W: this window closes, as with its button.
                if closes_window(&event.logical_key, event.physical_key, w.modifiers) && !event.repeat {
                    self.close_window = true;
                    return;
                }
                // ⌘Q / Ctrl+Q: quit (the ⋯ menu says so).
                if command_chord(&event.logical_key, event.physical_key, w.modifiers, "q", KeyCode::KeyQ)
                    && !event.repeat
                {
                    self.quit = true;
                    return;
                }
                if opens_find(&event.logical_key, event.physical_key, w.modifiers)
                    && w.shell.focus_search(&mut w.ui, &mut w.input)
                {
                    w.shell.update(&mut w.ui, &mut w.input);
                    w.window.request_redraw();
                    return;
                }
                if opens_palette(&event.logical_key, event.physical_key, w.modifiers) {
                    w.shell.toggle_palette();
                    w.shell.update(&mut w.ui, &mut w.input);
                    w.window.request_redraw();
                    return;
                }
                // In Settings, as the web app's: ⌘1…⌘0 (⌃⌘1… past ten) its tabs.
                if let (true, Route::Settings, Key::Character(c)) = (command, w.shell.route, event.logical_key.as_ref())
                    && let Some(d) = c.chars().next().and_then(|c| c.to_digit(10))
                {
                    let m = &w.modifiers;
                    let extended = if cfg!(target_os = "macos") {
                        m.control_key() && m.super_key()
                    } else {
                        m.control_key() && m.alt_key()
                    };
                    if let Some(tab) = pages::settings::tab_for_digit(
                        crate::pages::settings::state_mut(&mut w.shell).advanced,
                        d,
                        extended,
                    ) {
                        w.shell.msg(pages::settings::Msg::Tab(tab));
                        w.shell.update(&mut w.ui, &mut w.input);
                        w.window.request_redraw();
                    }
                    return;
                }
                // ⌘/Ctrl + 1…9 jumps to the first nine screens, the title bar's first.
                if let (true, Key::Character(c)) = (command, event.logical_key.as_ref())
                    && let Some(r) = c
                        .parse::<usize>()
                        .ok()
                        .and_then(|n| Route::numbered().get(n.wrapping_sub(1)).copied())
                {
                    w.shell.navigate(r);
                    w.shell.update(&mut w.ui, &mut w.input);
                    w.window.request_redraw();
                    return;
                }
                key_name(&event.logical_key).map(|key| UiEvent::Key {
                    key,
                    modifiers: KeyModifiers {
                        shift: w.modifiers.shift_key(),
                        control: w.modifiers.control_key(),
                        alt: w.modifiers.alt_key(),
                        meta: w.modifiers.super_key(),
                    },
                })
            }
            _ => None,
        };
        if let Some(e) = ui_event {
            // The pointer passing over and the wheel change how things look,
            // not what the page says: it is not gone through for each.
            let only_looks =
                matches!(e, UiEvent::Wheel { .. }) || matches!(e, UiEvent::PointerMove { .. }) && !w.pressed;
            w.input.dispatch(&mut w.ui, &mut w.shell, e);
            if !only_looks {
                w.shell.update(&mut w.ui, &mut w.input);
            }
            w.window.request_redraw();
        }
    }
}

/// Whether a key pressed is the command palette's: ⌘K on a Mac (⌃K there
/// deletes to the line's end), Ctrl+K elsewhere, alone with its modifier. By
/// its letter or, where the keyboard types another script, by its place.
fn opens_palette(logical: &Key, physical: PhysicalKey, m: ModifiersState) -> bool {
    command_chord(logical, physical, m, "k", KeyCode::KeyK)
}

/// Whether a key pressed is Find's: ⌘F on a Mac (⌃F there moves the caret
/// forward), Ctrl+F elsewhere — the page's search box takes the focus.
fn opens_find(logical: &Key, physical: PhysicalKey, m: ModifiersState) -> bool {
    command_chord(logical, physical, m, "f", KeyCode::KeyF)
}

/// Whether a key pressed closes the window: ⌘W on a Mac, Ctrl+W elsewhere.
fn closes_window(logical: &Key, physical: PhysicalKey, m: ModifiersState) -> bool {
    command_chord(logical, physical, m, "w", KeyCode::KeyW)
}

/// `letter` with the platform's command modifier alone: by the letter or,
/// where the keyboard types another script, by its place (`code`).
fn command_chord(logical: &Key, physical: PhysicalKey, m: ModifiersState, letter: &str, code: KeyCode) -> bool {
    let command = if cfg!(target_os = "macos") {
        ModifiersState::SUPER
    } else {
        ModifiersState::CONTROL
    };
    let k = match logical {
        Key::Character(c) if c.is_ascii() => c.eq_ignore_ascii_case(letter),
        _ => physical == PhysicalKey::Code(code),
    };
    k && m == command
}

/// A winit key as the DOM's `KeyboardEvent.key` names it, which is what
/// threers-ui's keymap and focus handling read.
fn key_name(key: &Key) -> Option<String> {
    Some(match key {
        Key::Character(c) => c.to_string(),
        Key::Named(n) => match n {
            NamedKey::Tab => "Tab",
            NamedKey::Enter => "Enter",
            NamedKey::Space => " ",
            NamedKey::Escape => "Escape",
            NamedKey::Backspace => "Backspace",
            NamedKey::Delete => "Delete",
            NamedKey::ArrowUp => "ArrowUp",
            NamedKey::ArrowDown => "ArrowDown",
            NamedKey::ArrowLeft => "ArrowLeft",
            NamedKey::ArrowRight => "ArrowRight",
            NamedKey::Home => "Home",
            NamedKey::End => "End",
            NamedKey::PageUp => "PageUp",
            NamedKey::PageDown => "PageDown",
            _ => return None,
        }
        .to_string(),
        _ => return None,
    })
}

impl MainWindow {
    /// What a screen reader asks.
    fn access(&mut self, e: &accesskit_winit::WindowEvent) {
        use threers::ui::a11y_accesskit::{AccessRequest, request};
        match e {
            accesskit_winit::WindowEvent::InitialTreeRequested => {}
            accesskit_winit::WindowEvent::ActionRequested(asked) => {
                let Some(asked) = request(&self.ui, asked) else { return };
                let mut key = |node, key: &str| {
                    self.input.set_focus(&mut self.ui, &mut self.shell, Some(node));
                    if !key.is_empty() {
                        self.input.press(&mut self.ui, &mut self.shell, key);
                    }
                };
                match asked {
                    AccessRequest::Focus(n) => key(n, ""),
                    AccessRequest::Increment(n) => key(n, "arrowup"),
                    AccessRequest::Decrement(n) => key(n, "arrowdown"),
                    AccessRequest::Activate(n) => {
                        self.ui.scroll_into_view(n);
                        let r = self.ui.rect(n);
                        let (x, y) = (r.x + r.width / 2.0, r.y + r.height / 2.0);
                        self.input.click(&mut self.ui, &mut self.shell, x, y);
                    }
                }
                self.shell.update(&mut self.ui, &mut self.input);
            }
            accesskit_winit::WindowEvent::AccessibilityDeactivated => return,
        }
        self.window.request_redraw();
    }

    fn redraw(&mut self) {
        crash::set_where(self.shell.route.label());
        static FIRST: std::sync::Once = std::sync::Once::new();
        FIRST.call_once(|| startup("first frame"));
        let scale = self.scale();
        let size = self.window.inner_size();
        let (w, h) = (size.width as f32 / scale, size.height as f32 / scale);
        self.input
            .tick(&mut self.ui, &mut self.shell, self.start.elapsed().as_secs_f64());
        // A flickering stimulus (SSVEP) is set for this very frame.
        let wall_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        let animating = self.shell.animate(&mut self.ui, wall_ms);
        let (ui, slot, window) = (&mut self.ui, &mut self.pass, &self.window);
        let drawn = self.renderer.present_with(|device, queue, view, size, format| {
            let pass = slot.get_or_insert_with(|| UiPass::new(device));
            // (see-through, a part drawn again would be drawn over what was there)
            if widgets::color::is_glass() {
                pass.invalidate();
            }
            ui.layout(w, h, &mut pass.text_measure(scale));
            let scene = ui.scene();
            pass.draw_retained(device, queue, &scene, scale, view, size, format, clear());
            window.pre_present_notify();
        });
        // As it is now, if a screen reader listens.
        let (ui, focus) = (&self.ui, self.input.focused());
        self.access
            .update_if_active(|| threers::ui::a11y_accesskit::tree_update(ui, focus));
        log::debug!("frame {w}×{h} at {scale}: drawn {drawn}, occluded {}", self.occluded);
        // A frame skipped (no drawable yet, a resize under way): again in a
        // moment, not at once; while hidden, not until it shows.
        if self.occluded {
            return;
        }
        if !drawn {
            self.retry = Some(Instant::now() + Duration::from_millis(150));
        } else if animating || self.input.needs_frame() {
            self.window.request_redraw();
        } else if self.ui.needs_frame() {
            // The tree animating (a spinner turning, a result sliding in):
            // about 60 frames a second, not a fast display's every one.
            self.retry = Some(Instant::now() + Duration::from_millis(16));
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::app_shell::ShellApp;

    /// The theme: light or dark as chosen, `system` as the OS is.
    #[test]
    fn the_palette_opens_by_its_chord_only() {
        use super::{Key, KeyCode, ModifiersState, PhysicalKey, opens_palette};
        let (cmd, other) = if cfg!(target_os = "macos") {
            (ModifiersState::SUPER, ModifiersState::CONTROL)
        } else {
            (ModifiersState::CONTROL, ModifiersState::SUPER)
        };
        let key = |c: &str| Key::Character(c.into());
        let code = |k| PhysicalKey::Code(k);
        assert!(opens_palette(&key("k"), code(KeyCode::KeyK), cmd));
        // Caps lock; a Hebrew keyboard; Dvorak, whose K is elsewhere.
        assert!(opens_palette(&key("K"), code(KeyCode::KeyK), cmd));
        assert!(opens_palette(&key("ל"), code(KeyCode::KeyK), cmd));
        assert!(opens_palette(&key("k"), code(KeyCode::KeyV), cmd));
        assert!(!opens_palette(&key("t"), code(KeyCode::KeyK), cmd));
        assert!(!opens_palette(&key("k"), code(KeyCode::KeyK), ModifiersState::empty()));
        assert!(!opens_palette(&key("k"), code(KeyCode::KeyK), other));
        assert!(!opens_palette(
            &key("k"),
            code(KeyCode::KeyK),
            cmd | ModifiersState::SHIFT
        ));
    }

    #[test]
    fn find_opens_by_its_chord_only() {
        use super::{Key, KeyCode, ModifiersState, PhysicalKey, opens_find, opens_palette};
        let (cmd, other) = if cfg!(target_os = "macos") {
            (ModifiersState::SUPER, ModifiersState::CONTROL)
        } else {
            (ModifiersState::CONTROL, ModifiersState::SUPER)
        };
        let key = |c: &str| Key::Character(c.into());
        let code = |k| PhysicalKey::Code(k);
        assert!(opens_find(&key("f"), code(KeyCode::KeyF), cmd));
        assert!(opens_find(&key("F"), code(KeyCode::KeyF), cmd));
        // A Hebrew keyboard: by the key's place.
        assert!(opens_find(&key("כ"), code(KeyCode::KeyF), cmd));
        assert!(!opens_find(&key("f"), code(KeyCode::KeyF), ModifiersState::empty()));
        assert!(!opens_find(&key("f"), code(KeyCode::KeyF), other));
        assert!(!opens_find(&key("f"), code(KeyCode::KeyF), cmd | ModifiersState::SHIFT));
        assert!(!opens_palette(&key("f"), code(KeyCode::KeyF), cmd));
        // ⌘W / Ctrl+W closes; not with Shift, not the other modifier.
        assert!(super::closes_window(&key("w"), code(KeyCode::KeyW), cmd));
        assert!(super::closes_window(&key("ц"), code(KeyCode::KeyW), cmd));
        assert!(!super::closes_window(&key("w"), code(KeyCode::KeyW), other));
        assert!(!super::closes_window(
            &key("w"),
            code(KeyCode::KeyW),
            cmd | ModifiersState::SHIFT
        ));
        assert!(!opens_find(&key("w"), code(KeyCode::KeyW), cmd));
    }

    #[test]
    fn the_theme_follows_the_choice_or_the_system() {
        use winit::window::Theme;
        assert!(super::wants_light("light", Some(Theme::Dark)));
        assert!(!super::wants_light("dark", Some(Theme::Light)));
        assert!(super::wants_light("system", Some(Theme::Light)));
        assert!(!super::wants_light("system", Some(Theme::Dark)));
        assert!(!super::wants_light("", None), "dark until the OS says");
    }

    /// Help's References, Electrodes (a Muse connected, one channel fair)
    /// and Voice tabs, painted as `--snapshot` paints (into
    /// `$SKILL_I18N_SNAPSHOTS`, in `$SKILL_I18N_LANGS`, default `en`).
    #[test]
    #[ignore = "writes pictures to look at"]
    fn help_pictures() {
        // `$SKILL_I18N_THEME=light` paints the light theme.
        crate::widgets::color::set_light(std::env::var("SKILL_I18N_THEME").as_deref() == Ok("light"));
        crate::widgets::color::set_accent(&std::env::var("SKILL_I18N_ACCENT").unwrap_or_else(|_| "violet".into()));
        crate::widgets::color::set_high_contrast(std::env::var("SKILL_I18N_CONTRAST").is_ok());
        crate::widgets::use_app_font();
        use crate::pages::help::{Msg, Tab};
        let dir = std::env::var("SKILL_I18N_SNAPSHOTS").map_or_else(|_| std::env::temp_dir(), Into::into);
        let langs = std::env::var("SKILL_I18N_LANGS").unwrap_or_else(|_| "en".into());
        let (w, h) = (1100u32, 900u32);
        for lang in langs.split(',') {
            assert!(crate::i18n::set_language(lang), "{lang}");
            for (tab, name) in [
                (Tab::References, "references"),
                (Tab::Electrodes, "electrodes"),
                (Tab::Tts, "voice"),
            ] {
                let mut ui = threers::ui::Ui::new();
                let mut input = threers::ui::input::Input::new();
                let mut shell = crate::shell::Shell::build(&mut ui, &mut input, crate::pages::Route::Help, None);
                crate::pages::help::state_mut(&mut shell).update(Msg::Go(tab));
                shell.apply(&mut ui, &mut input, crate::pages::test_support::connected());
                shell.update(&mut ui, &mut input);
                let mut overlay = threers::overlay::Overlay::new(w, h);
                ui.layout(w as f32, h as f32, &mut threers::ui::OverlayPainter::new(&mut overlay));
                let path = dir.join(format!("skill-help-{name}-{lang}.png"));
                std::fs::write(&path, threers::encode_png(w, h, &crate::widgets::picture(&ui, w, h))).unwrap();
                eprintln!("wrote {}", path.display());
            }
        }
        crate::i18n::set_language("en");
    }

    /// Chat with a conversation open and the archive shown (made up),
    /// painted into `$SKILL_I18N_SNAPSHOTS` in `$SKILL_I18N_LANGS` (`en`).
    #[test]
    #[ignore = "writes pictures to look at"]
    fn chat_pictures() {
        use crate::pages::chat::Message;
        let dir = std::env::var("SKILL_I18N_SNAPSHOTS").map_or_else(|_| std::env::temp_dir(), Into::into);
        let langs = std::env::var("SKILL_I18N_LANGS").unwrap_or_else(|_| "en".into());
        let (w, h) = (1100u32, 1000u32);
        crate::widgets::use_app_font();
        for lang in langs.split(',') {
            assert!(crate::i18n::set_language(lang), "{lang}");
            let mut ui = threers::ui::Ui::new();
            let mut input = threers::ui::input::Input::new();
            let mut shell = crate::shell::Shell::build(&mut ui, &mut input, crate::pages::Route::Chat, None);
            let turn = |role: &str, content: &str| Message {
                role: role.into(),
                content: content.into(),
                ..Message::default()
            };
            crate::pages::chat::state_mut(&mut shell).session = Some(1);
            crate::pages::chat::state_mut(&mut shell).sessions = Some(vec![
                serde_json::json!({ "id": 1, "title": "Alpha and focus" }),
                serde_json::json!({ "id": 2, "title": "Sleep stages" }),
            ]);
            crate::pages::chat::state_mut(&mut shell).archived =
                Some(vec![serde_json::json!({ "id": 9, "title": "Calibration notes" })]);
            crate::pages::chat::state_mut(&mut shell).show_archived = true;
            crate::pages::chat::state_mut(&mut shell).messages = vec![
                turn("user", "What does a high alpha share mean?"),
                turn(
                    "assistant",
                    "Usually a **relaxed, eyes-closed** state: alpha (8–12 Hz) rises when the visual cortex idles.",
                ),
            ];
            crate::pages::chat::state_mut(&mut shell).attachments = vec![("brain.png".into(), "".into())];
            crate::pages::chat::state_mut(&mut shell).confirm_delete = Some(2);
            use crate::pages::chat::Panel;
            for (panel, name) in [
                (Panel::None, "chat"),
                (Panel::Settings, "chat-settings"),
                (Panel::Templates, "chat-templates"),
            ] {
                crate::pages::chat::state_mut(&mut shell).panel = panel;
                shell.update(&mut ui, &mut input);
                let mut overlay = threers::overlay::Overlay::new(w, h);
                ui.layout(w as f32, h as f32, &mut threers::ui::OverlayPainter::new(&mut overlay));
                let path = dir.join(format!("skill-{name}-{lang}.png"));
                std::fs::write(&path, threers::encode_png(w, h, &crate::widgets::picture(&ui, w, h))).unwrap();
                eprintln!("wrote {}", path.display());
            }
        }
        crate::i18n::set_language("en");
    }

    /// The Live screen with a device streaming (readings made up, fed as
    /// polls would), painted in each language of `$SKILL_I18N_LANGS`
    /// (default `en`) into `$SKILL_I18N_SNAPSHOTS`:
    /// `cargo test -p skill-app live_pictures -- --ignored`.
    #[test]
    #[ignore = "writes pictures to look at"]
    fn live_pictures() {
        // `$SKILL_I18N_THEME=light` paints the light theme.
        crate::widgets::color::set_light(std::env::var("SKILL_I18N_THEME").as_deref() == Ok("light"));
        crate::widgets::color::set_accent(&std::env::var("SKILL_I18N_ACCENT").unwrap_or_else(|_| "violet".into()));
        crate::widgets::color::set_high_contrast(std::env::var("SKILL_I18N_CONTRAST").is_ok());
        crate::widgets::use_app_font();
        use crate::daemon::polled;
        let dir = std::env::var("SKILL_I18N_SNAPSHOTS").map_or_else(|_| std::env::temp_dir(), Into::into);
        let langs = std::env::var("SKILL_I18N_LANGS").unwrap_or_else(|_| "en".into());
        // Tall, to show every card.
        let (w, h) = (1100u32, 1100u32);
        for lang in langs.split(',') {
            assert!(crate::i18n::set_language(lang), "{lang}");
            let mut ui = threers::ui::Ui::new();
            let mut input = threers::ui::input::Input::new();
            let mut shell = crate::shell::Shell::build(&mut ui, &mut input, crate::pages::Route::Dashboard, None);
            for i in 0..60 {
                let x = i as f64;
                let mut snap = crate::pages::test_support::connected();
                let ch = |a: f64| serde_json::json!({ "rel_delta": 0.25, "rel_theta": 0.18, "rel_alpha": a, "rel_beta": 0.17, "rel_gamma": 0.4 - a });
                snap.reads.insert(
                    polled::LATEST_BANDS,
                    serde_json::json!({
                        "timestamp": x,
                        "focus": 55.0 + 15.0 * (x / 9.0).sin(), "relaxation": 48.0 + 10.0 * (x / 7.0).cos(),
                        "engagement": 61.0, "meditation": 37.0, "mood": 58.0, "cognitive_load": 42.0, "drowsiness": 12.0,
                        "channels": [ch(0.3), ch(0.28), ch(0.32), ch(0.27)], "excluded_channels": [],
                        "hr": 62.0, "rmssd": 41.3, "stress_index": 88.0,
                    }),
                );
                shell.apply(&mut ui, &mut input, snap);
            }
            let mut overlay = threers::overlay::Overlay::new(w, h);
            ui.layout(w as f32, h as f32, &mut threers::ui::OverlayPainter::new(&mut overlay));
            let rgba = crate::widgets::picture(&ui, w, h);
            let path = dir.join(format!("skill-live-{lang}.png"));
            std::fs::write(&path, threers::encode_png(w, h, &rgba)).unwrap();
            eprintln!("wrote {}", path.display());
        }
        crate::i18n::set_language("en");
    }

    /// Every screen and Settings tab, and a UI laid out on it (no daemon:
    /// the screen as when it is not running).
    fn i18n_screens() -> Vec<(crate::pages::Route, Option<crate::pages::settings::Tab>)> {
        use crate::pages::{Route, settings};
        Route::ALL
            .into_iter()
            .filter(|r| *r != Route::Settings)
            .map(|r| (r, None))
            .chain(
                settings::GROUPS
                    .iter()
                    .flat_map(|(_, tabs, _)| tabs.iter().map(|t| (Route::Settings, Some(*t)))),
            )
            .collect()
    }

    fn i18n_screen(
        route: crate::pages::Route,
        tab: Option<crate::pages::settings::Tab>,
        (w, h): (u32, u32),
    ) -> threers::ui::Ui {
        let mut ui = threers::ui::Ui::new();
        let mut input = threers::ui::input::Input::new();
        let mut shell = crate::shell::Shell::build(&mut ui, &mut input, route, None);
        shell.app_info.accent = crate::widgets::color::accent().to_string();
        if let Some(tab) = tab {
            crate::pages::settings::state_mut(&mut shell).update(crate::pages::settings::Msg::Tab(tab));
        }
        shell.update(&mut ui, &mut input);
        let mut overlay = threers::overlay::Overlay::new(w, h);
        ui.layout(w as f32, h as f32, &mut threers::ui::OverlayPainter::new(&mut overlay));
        ui
    }

    /// Labels cut short (narrower than their text, ending in `…`), on every
    /// screen in every language (`$SKILL_I18N_LANGS`, default all): what a
    /// long translation loses.
    /// Listed, not failed (widths depend on the fonts installed):
    /// `cargo test -p skill-app i18n_overflows -- --ignored --nocapture`.
    #[test]
    #[ignore = "lists what to look at"]
    fn i18n_overflows() {
        use threers::ui::NodeKind;
        // Each one-line text narrower than itself (cut short, `…`): how
        // much is cut.
        let cut = |ui: &threers::ui::Ui| -> Vec<(f32, String)> {
            use threers::ui::TextMeasure;
            let mut overlay = threers::overlay::Overlay::new(8, 8);
            let mut measure = threers::ui::OverlayPainter::new(&mut overlay);
            let mut out = vec![];
            let mut stack = vec![ui.root()];
            while let Some(id) = stack.pop() {
                stack.extend_from_slice(ui.children(id));
                let NodeKind::Text(text) = ui.kind(id) else { continue };
                let r = ui.rect(id);
                let (w, h) = measure.measure(text, ui.style(id));
                let one_line = r.height < h * 1.5;
                if r.width > 0.0 && one_line && w - r.width > 2.0 {
                    out.push((w - r.width, text.clone()));
                }
            }
            out
        };
        // It sees one: a long line in a narrow box.
        {
            let mut ui = threers::ui::Ui::new();
            let root = ui.root();
            let b = ui.add_box(root, threers::style! { width: 40px; });
            ui.add_text(b, "a line much wider than forty pixels");
            let mut overlay = threers::overlay::Overlay::new(200, 50);
            ui.layout(200.0, 50.0, &mut threers::ui::OverlayPainter::new(&mut overlay));
            assert!(!cut(&ui).is_empty(), "the check sees nothing");
        }
        let langs = std::env::var("SKILL_I18N_LANGS").unwrap_or_else(|_| crate::i18n::languages().join(","));
        let mut found = 0;
        for lang in langs.split(',') {
            assert!(crate::i18n::set_language(lang), "{lang}");
            // The default window, and the smallest it can be.
            for size in [(1100, 720), (640, 420)] {
                for (route, tab) in i18n_screens() {
                    let ui = i18n_screen(route, tab, size);
                    for (over, text) in cut(&ui) {
                        found += 1;
                        let screen = tab.map_or(format!("{route:?}"), |t| format!("{t:?}"));
                        eprintln!("{lang} {}x{} {screen}: -{over:.0}px {text:?}", size.0, size.1);
                    }
                }
            }
        }
        crate::i18n::set_language("en");
        eprintln!("{found} cut short");
    }

    /// Pictures of every screen and Settings tab, two side by side per
    /// image, in each language of `$SKILL_I18N_LANGS` (default `uk`), at
    /// `$SKILL_I18N_SIZE` (default 1100x720),
    /// painted on the CPU as `--snapshot` paints them (no daemon: the
    /// screens as when it is not running), into `$SKILL_I18N_SNAPSHOTS`
    /// (default the temp folder):
    /// `cargo test -p skill-app i18n_pictures -- --ignored`.
    #[test]
    #[ignore = "writes pictures to look at"]
    fn i18n_pictures() {
        // `$SKILL_I18N_THEME=light` paints the light theme.
        crate::widgets::color::set_light(std::env::var("SKILL_I18N_THEME").as_deref() == Ok("light"));
        crate::widgets::color::set_accent(&std::env::var("SKILL_I18N_ACCENT").unwrap_or_else(|_| "violet".into()));
        crate::widgets::color::set_high_contrast(std::env::var("SKILL_I18N_CONTRAST").is_ok());
        let dir = std::env::var("SKILL_I18N_SNAPSHOTS").map_or_else(|_| std::env::temp_dir(), Into::into);
        let langs = std::env::var("SKILL_I18N_LANGS").unwrap_or_else(|_| "uk".into());
        crate::widgets::use_app_font();
        let screens = i18n_screens();
        // `$SKILL_I18N_SIZE` (`640x420`), else the window's default size.
        let (w, h) = std::env::var("SKILL_I18N_SIZE")
            .ok()
            .and_then(|v| {
                let (w, h) = v.split_once('x')?;
                Some((w.parse().ok()?, h.parse().ok()?))
            })
            .unwrap_or((1100u32, 720u32));
        let paint = |route, tab| crate::widgets::picture(&i18n_screen(route, tab, (w, h)), w, h);
        for lang in langs.split(',') {
            assert!(crate::i18n::set_language(lang), "{lang}");
            for (n, pair) in screens.chunks(2).enumerate() {
                // Two pictures side by side: row by row, the left one's
                // pixels then the right one's (or black).
                let pics: Vec<Vec<u8>> = pair.iter().map(|(r, t)| paint(*r, *t)).collect();
                let row = (w * 4) as usize;
                let mut out = Vec::with_capacity(row * 2 * h as usize);
                for y in 0..h as usize {
                    for i in 0..2 {
                        match pics.get(i) {
                            Some(p) => out.extend_from_slice(&p[y * row..(y + 1) * row]),
                            None => out.extend(std::iter::repeat_n(0, row)),
                        }
                    }
                }
                let names: Vec<String> = pair
                    .iter()
                    .map(|(r, t)| t.map_or(format!("{r:?}"), |t| format!("{t:?}")))
                    .collect();
                let path = dir.join(format!("skill-i18n-{lang}-{n:02}-{}.png", names.join("-")));
                std::fs::write(&path, threers::encode_png(w * 2, h, &out)).unwrap();
                eprintln!("wrote {}", path.display());
            }
        }
        crate::i18n::set_language("en");
    }

    #[test]
    fn a_bundles_resources_are_found_from_its_executable() {
        let d = std::env::temp_dir().join(format!("skill-app-res-{}", std::process::id()));
        let macos = d.join("A.app/Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        assert_eq!(super::bundled_resources(&macos.join("A")), None);
        std::fs::create_dir_all(d.join("A.app/Contents/Resources")).unwrap();
        let found = super::bundled_resources(&macos.join("A")).unwrap();
        assert!(found.ends_with("A.app/Contents/Resources"), "{}", found.display());
        let _ = std::fs::remove_dir_all(&d);
    }
}
