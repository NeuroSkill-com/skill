// SPDX-License-Identifier: GPL-3.0-only
//! Drives the app without a window: `--snapshot OUT.png --do STEP…`.
//!
//! The steps go through the same input dispatch, shell and daemon worker as
//! the window's events, painted on the GPU as the window is (`--scale` device
//! pixels to a point; on the CPU where there is none); nothing of the OS's is asked for
//! (no focus, no Accessibility permission). Unlike a plain `--snapshot`, what
//! a step presses is really done: point it at a daemon made for trying out.
//! Only speech is not: what would be spoken is printed.

use crate::app_shell::ShellApp;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use threers::ui::input::{Event, Input, PointerButton};
use threers::ui::{KeyModifiers, NodeId, OverlayPainter, Rect, Ui};

use crate::daemon::{self, Connection, DaemonClient, Request, Snapshot, Streamed};
use crate::shell::{Prefs, Shell};

/// How long `until:` and the first connection wait, unless said.
const PATIENCE: Duration = Duration::from_secs(60);
const FRAME: Duration = Duration::from_millis(30);

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Press what has this name (its accessible name, else its text); the
    /// n-th of them, from 1.
    /// The pointer moved to (x, y), no button down.
    Hover(f32, f32),
    Click(String, usize),
    /// Press at a point.
    At(f32, f32),
    Type(String),
    Key(String),
    /// Turn the wheel over a point.
    Scroll(f32, f32, f32),
    Wait(Duration),
    /// Wait until this text shows.
    Until(String, Duration),
    /// Wait until the page is there: nothing loading, nothing moving (text
    /// but for its numbers, which a live page changes).
    Settle(Duration),
    /// The window, as it is drawn.
    Shot(PathBuf),
    /// The same on the CPU (as the tests paint).
    Cpu(PathBuf),
    /// The whole page, as if the window were tall enough for it.
    Full(PathBuf),
    /// Only what has this name (the n-th), and where to.
    Crop(String, usize, PathBuf),
    /// Every screen and Settings tab in full, what looks wrong in each, and
    /// all of them on sheets (`sheet-1.png`, …), into this directory.
    Sweep(PathBuf),
    /// The window's size from here on.
    Size(u32, u32),
    /// The colours and the language from here on (nothing is saved).
    Looks(Prefs),
    /// Print what can be pressed or read.
    List,
    /// Print what has the keyboard's focus.
    Focus,
    /// Pressed at a place, moved by so much, and let go.
    Drag(f32, f32, f32, f32),
    /// The light theme (first of the steps: the window opens in it).
    Light,
    /// Frames for this long as the window draws them, keeping the last one's
    /// picture: prints where one is not what a fresh drawing of it is
    /// (stale), or is neither the one before nor after (a flicker).
    Steady(Duration),
    /// Go to a screen, or a Settings tab.
    Open(crate::pages::Route, Option<crate::pages::settings::Tab>),
    /// Print what looks wrong: text cut short, over other text or past the
    /// edge, and what would trouble assistive technology.
    Check,
}

pub const USAGE: &str = "--do click:NAME[#N] | at:X,Y | hover:X,Y | type:TEXT | key:NAME | scroll:X,Y,DY | \
                         wait:SECS | steady:SECS | drag:X,Y,DX,DY | settle[:SECS] | until:TEXT[@SECS] | open:ROUTE[/TAB] | size:WxH | theme:light|dark | accent:ID | contrast:on|off | lang:CODE | shot:OUT.png | \
                         full:OUT.png | crop:NAME[#N]@OUT.png | cpu:OUT.png | sweep:DIR | list | focus | check | light";

/// How long `settle` waits, unless said.
const SETTLE: Duration = Duration::from_secs(10);

impl Step {
    pub fn parse(s: &str) -> Result<Step, String> {
        let (verb, rest) = s.split_once(':').unwrap_or((s, ""));
        let bad = || format!("bad step {s:?}: {USAGE}");
        let numbers = || -> Result<Vec<f32>, String> {
            rest.split(',')
                .map(|n| n.trim().parse::<f32>().ok().filter(|n| n.is_finite()).ok_or_else(bad))
                .collect()
        };
        let seconds = |n: &str| n.parse().ok().and_then(|n| Duration::try_from_secs_f64(n).ok());
        match verb {
            "list" if rest.is_empty() => return Ok(Step::List),
            "focus" if rest.is_empty() => return Ok(Step::Focus),
            "check" if rest.is_empty() => return Ok(Step::Check),
            "light" if rest.is_empty() => return Ok(Step::Light),
            "settle" if rest.is_empty() => return Ok(Step::Settle(SETTLE)),
            _ if rest.is_empty() => return Err(bad()),
            _ => {}
        }
        // `NAME#N`, or the first called `NAME`.
        let nth = |s: &str| match s.rsplit_once('#').and_then(|(name, n)| Some((name, n.parse().ok()?))) {
            Some((name, n)) if n > 0 && !name.is_empty() => (name.to_string(), n),
            _ => (s.to_string(), 1),
        };
        Ok(match verb {
            "click" => {
                let (name, n) = nth(rest);
                Step::Click(name, n)
            }
            "crop" => {
                let (what, to) = rest
                    .rsplit_once('@')
                    .filter(|(a, b)| !a.is_empty() && !b.is_empty())
                    .ok_or_else(bad)?;
                let (name, n) = nth(what);
                Step::Crop(name, n, to.into())
            }
            "settle" => Step::Settle(seconds(rest).ok_or_else(bad)?),
            "theme" if matches!(rest, "light" | "dark") => Step::Looks(Prefs {
                theme: Some(rest.into()),
                ..Prefs::default()
            }),
            "accent" if crate::widgets::color::ACCENTS.iter().any(|(id, _, _)| *id == rest) => Step::Looks(Prefs {
                accent: Some(rest.into()),
                ..Prefs::default()
            }),
            "contrast" if matches!(rest, "on" | "off") => Step::Looks(Prefs {
                high_contrast: Some(rest == "on"),
                ..Prefs::default()
            }),
            "lang" => Step::Looks(Prefs {
                language: Some(rest.into()),
                ..Prefs::default()
            }),
            "size" => match rest.split_once('x').map(|(w, h)| (w.parse(), h.parse())) {
                Some((Ok(w), Ok(h))) if w > 0 && h > 0 => Step::Size(w, h),
                _ => return Err(bad()),
            },
            "full" => Step::Full(rest.into()),
            "cpu" => Step::Cpu(rest.into()),
            "sweep" => Step::Sweep(rest.into()),
            "at" => match numbers()?[..] {
                [x, y] => Step::At(x, y),
                _ => return Err(bad()),
            },
            "hover" => match numbers()?[..] {
                [x, y] => Step::Hover(x, y),
                _ => return Err(bad()),
            },
            "drag" => match numbers()?[..] {
                [x, y, dx, dy] => Step::Drag(x, y, dx, dy),
                _ => return Err(bad()),
            },
            "type" => Step::Type(rest.into()),
            "key" => Step::Key(rest.into()),
            "scroll" => match numbers()?[..] {
                [x, y, dy] => Step::Scroll(x, y, dy),
                _ => return Err(bad()),
            },
            "steady" => Step::Steady(seconds(rest).ok_or_else(bad)?),
            "wait" => Step::Wait(seconds(rest).ok_or_else(bad)?),
            "until" => match rest.rsplit_once('@').and_then(|(text, n)| Some((text, seconds(n)?))) {
                Some((text, wait)) if !text.is_empty() => Step::Until(text.into(), wait),
                _ => Step::Until(rest.into(), PATIENCE),
            },
            "shot" | "gpu" => Step::Shot(rest.into()),
            "open" => {
                use crate::pages::{Route, settings::Tab};
                let (route, tab) = rest.split_once('/').map_or((rest, None), |(a, b)| (a, Some(b)));
                let tab = tab.map(|t| Tab::parse(t).ok_or_else(bad)).transpose()?;
                Step::Open(Route::parse(route).ok_or_else(bad)?, tab)
            }
            _ => return Err(bad()),
        })
    }
}

/// A queue to `worker` that keeps what would be spoken from it.
fn muted(worker: Sender<Request>) -> Sender<Request> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for r in rx {
            match &r {
                Request::Call { path, body, .. } if path == "/v1/tts/speak" => {
                    println!("spoken, not here: {}", body["text"]);
                }
                _ => {
                    if worker.send(r).is_err() {
                        break;
                    }
                }
            }
        }
    });
    tx
}

enum Arrived {
    Polled(Box<Snapshot>),
    Streamed(Streamed),
    Event(Box<skill_daemon_common::EventEnvelope>),
}

struct Driver {
    ui: Ui,
    input: Input<Shell>,
    shell: Shell,
    arrived: Receiver<Arrived>,
    start: Instant,
    size: (u32, u32),
    scale: f32,
    /// What draws the pictures; `None` where there is no GPU (once asked).
    gpu: Option<Option<Gpu>>,
    overlay: threers::overlay::Overlay,
}

/// Opens `route`, takes `steps` in order, and paints the last frame to `out`.
pub fn run(
    out: &Path,
    route: crate::pages::Route,
    settings_tab: Option<crate::pages::settings::Tab>,
    size: (u32, u32),
    scale: f32,
    steps: &[Step],
) -> Result<(), String> {
    // (a mistake stops the run: found here, not in someone's window)
    threers::ui::mistake::set_panics(Some(true));
    crate::widgets::use_app_font();
    crate::widgets::color::set_light(steps.first() == Some(&Step::Light));
    let (tx, arrived) = channel();
    let (polls, streams, events) = (tx.clone(), tx.clone(), tx);
    let client = DaemonClient::from_env();
    crate::events::spawn(client.base_url().to_string(), move |e| {
        events.send(Arrived::Event(Box::new(e))).is_ok()
    });
    let worker = daemon::spawn_worker(
        client,
        crate::POLL_INTERVAL,
        move |s| polls.send(Arrived::Polled(Box::new(s))).is_ok(),
        move |s| {
            let _ = streams.send(Arrived::Streamed(s));
        },
    );
    let (mut ui, mut input) = (Ui::new(), Input::new());
    let mut shell = Shell::build(&mut ui, &mut input, route, Some(muted(worker)));
    if let Some(tab) = settings_tab {
        shell.msg(crate::pages::settings::Msg::Tab(tab));
    }
    let mut d = Driver {
        ui,
        input,
        shell,
        arrived,
        start: Instant::now(),
        size,
        scale,
        gpu: None,
        overlay: threers::overlay::Overlay::new(size.0, size.1),
    };
    let connected = d.frames_until(PATIENCE, |d| d.shell.snapshot().connection == Connection::Connected);
    if !connected {
        return Err(format!("no daemon: {:?}", d.shell.snapshot().connection));
    }
    for step in steps {
        if let Err(e) = d.take(step) {
            // What it looked like when it went wrong.
            d.shot(out)?;
            return Err(format!("{step:?}: {e} (see {})", out.display()));
        }
    }
    d.shot(out)
}

impl Driver {
    /// One turn of the window's loop: what arrived, what is due, a layout.
    fn frame(&mut self) {
        while let Ok(a) = self.arrived.try_recv() {
            match a {
                Arrived::Polled(s) => self.shell.apply(&mut self.ui, &mut self.input, *s),
                Arrived::Streamed(s) => {
                    self.shell.take_streamed(&s);
                    false
                }
                Arrived::Event(e) => self.shell.event(&mut self.ui, &mut self.input, &e),
            };
        }
        self.input
            .tick(&mut self.ui, &mut self.shell, self.start.elapsed().as_secs_f64());
        self.shell.update(&mut self.ui, &mut self.input);
        let wall_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        self.shell.animate(&mut self.ui, wall_ms);
        for r in self.shell.take_app_requests() {
            match r {
                crate::shell::AppRequest::Prefs(p) => {
                    if let Err(e) = self.look(p) {
                        println!("{e}");
                    }
                }
                r => println!("asked of the app, not done here: {r:?}"),
            }
        }
        let (w, h) = self.size;
        self.ui
            .layout(w as f32, h as f32, &mut OverlayPainter::new(&mut self.overlay));
    }

    /// As the window takes them: what is drawn in them is drawn anew.
    fn look(&mut self, p: Prefs) -> Result<(), String> {
        use crate::widgets::color;
        if let Some(t) = &p.theme {
            color::set_light(t == "light");
        }
        if let Some(a) = p.accent {
            color::set_accent(&a);
        }
        if let Some(on) = p.high_contrast {
            color::set_high_contrast(on);
        }
        if let Some(l) = p.language.filter(|l| !crate::i18n::set_language(l)) {
            return Err(format!("no translation for {l:?}"));
        }
        // What the app knows goes on, with the new theme in it (the bar's
        // theme button reads it, as the window's does).
        let mut info = self.shell.app_info.clone();
        if let Some(t) = &p.theme {
            info.theme = t.clone();
        }
        let (route, tab, worker) = (
            self.shell.route,
            crate::pages::settings::state_mut(&mut self.shell).tab,
            self.shell.worker(),
        );
        let snapshot = self.shell.snapshot().clone();
        // (as the window: the focus and the scroll where they were)
        let focus = self.shell.focus_place(&self.ui, &self.input);
        let scrolled = crate::app_shell::scroll_places(&self.ui);
        (self.ui, self.input) = (Ui::new(), Input::new());
        self.shell = Shell::build(&mut self.ui, &mut self.input, route, worker);
        self.shell.msg(crate::pages::settings::Msg::Tab(tab));
        self.shell.set_info(&mut self.ui, &mut self.input, info);
        self.shell.apply(&mut self.ui, &mut self.input, snapshot);
        if let Some(f) = focus {
            self.shell.restore_focus(&mut self.ui, &mut self.input, f);
        }
        self.shell.pending_scroll = scrolled;
        // Faces for the language's letters are the painters' own.
        self.gpu = None;
        self.overlay = threers::overlay::Overlay::new(self.size.0, self.size.1);
        self.frame();
        Ok(())
    }

    fn frames_until(&mut self, limit: Duration, done: impl Fn(&Driver) -> bool) -> bool {
        let since = Instant::now();
        loop {
            self.frame();
            if done(self) {
                return true;
            }
            if since.elapsed() >= limit {
                return false;
            }
            std::thread::sleep(FRAME);
        }
    }

    fn dispatch(&mut self, e: Event) {
        self.input.dispatch(&mut self.ui, &mut self.shell, e);
        self.frame();
    }

    fn press(&mut self, x: f32, y: f32) {
        let button = PointerButton::Primary;
        self.dispatch(Event::PointerMove { x, y });
        self.dispatch(Event::PointerDown { x, y, button });
        self.dispatch(Event::PointerUp { x, y, button });
    }

    fn take(&mut self, step: &Step) -> Result<(), String> {
        match step {
            Step::Click(name, n) => {
                let id = named(&self.ui, name, *n)?;
                self.ui.scroll_into_view(id);
                // A press needs the pointer really over it, as a person's does.
                let over = |d: &Driver| {
                    let (x, y) = middle(d.ui.rect(id));
                    d.ui.hit_test(x, y).is_some_and(|hit| {
                        hit == id || d.ui.ancestors(hit).any(|a| a == id) || d.ui.ancestors(id).any(|a| a == hit)
                    })
                };
                if !self.frames_until(Duration::from_secs(2), over) {
                    return Err("it is covered or off the screen".into());
                }
                let (x, y) = middle(self.ui.rect(id));
                self.press(x, y);
            }
            Step::At(x, y) => self.press(*x, *y),
            // (the pointer moved there, nothing pressed)
            Step::Hover(x, y) => {
                self.dispatch(Event::PointerMove { x: *x, y: *y });
            }
            Step::Drag(x, y, dx, dy) => {
                let button = PointerButton::Primary;
                self.dispatch(Event::PointerMove { x: *x, y: *y });
                self.dispatch(Event::PointerDown { x: *x, y: *y, button });
                for i in 1..=8 {
                    let k = i as f32 / 8.0;
                    self.dispatch(Event::PointerMove {
                        x: x + dx * k,
                        y: y + dy * k,
                    });
                    self.frame();
                }
                self.dispatch(Event::PointerUp {
                    x: x + dx,
                    y: y + dy,
                    button,
                });
                self.frame();
            }
            Step::Type(text) => {
                if self.input.focused().is_none() {
                    return Err("nothing has the focus".into());
                }
                self.input.type_text(&mut self.ui, &mut self.shell, text);
                self.frame();
            }
            // The window's own chords, as `main` has them.
            Step::Key(key) if key == "cmd+k" => {
                self.shell.toggle_palette();
                self.frame();
            }
            Step::Key(key) => self.dispatch(Event::Key {
                key: key.clone(),
                modifiers: KeyModifiers::default(),
            }),
            Step::Scroll(x, y, dy) => self.dispatch(Event::Wheel {
                x: *x,
                y: *y,
                dx: 0.0,
                dy: *dy,
            }),
            Step::Steady(span) => self.steady(*span)?,
            Step::Wait(d) => {
                self.frames_until(*d, |_| false);
            }
            Step::Until(text, limit) => {
                if !self.frames_until(*limit, |d| {
                    d.ui.accessibility_tree().iter().any(|n| n.name.contains(text))
                }) {
                    return Err("it never showed".into());
                }
            }
            Step::Settle(limit) => {
                self.settle(*limit);
            }
            Step::Size(w, h) => {
                self.size = (*w, *h);
                self.frame();
            }
            Step::Looks(p) => self.look(p.clone())?,
            Step::Shot(path) => self.shot(path)?,
            Step::Cpu(path) => {
                self.frame();
                let (w, h) = self.size;
                write(path, w, h, &crate::widgets::picture(&self.ui, w, h))?;
            }
            Step::Full(path) => {
                let (w, h, rgba) = self.full()?;
                write(path, w, h, &rgba)?;
            }
            Step::Crop(name, n, path) => {
                let id = named(&self.ui, name, *n)?;
                self.ui.scroll_into_view(id);
                self.frame();
                let (w, h, rgba) = self.picture()?;
                let (k, r, room) = (self.scale, self.ui.rect(id), 12.0);
                let edge = |v: f32, most: u32| ((v * k).max(0.0) as u32).min(most);
                let (x0, x1) = (edge(r.x - room, w), edge(r.x + r.width + room, w));
                let (y0, y1) = (edge(r.y - room, h), edge(r.y + r.height + room, h));
                if x1 <= x0 || y1 <= y0 {
                    return Err("it is off the screen".into());
                }
                let part: Vec<u8> = (y0..y1)
                    .flat_map(|y| {
                        let at = |x: u32| ((y * w + x) * 4) as usize;
                        rgba[at(x0)..at(x1)].iter().copied()
                    })
                    .collect();
                write(path, x1 - x0, y1 - y0, &part)?;
            }
            Step::Sweep(dir) => self.sweep(dir)?,
            Step::Open(route, tab) => {
                self.shell.navigate(*route);
                if let Some(tab) = tab {
                    self.shell.msg(crate::pages::settings::Msg::Tab(*tab));
                }
                self.frame();
            }
            Step::Light => {}
            Step::Check => {
                println!("{:?}:", self.shell.route);
                self.check();
            }
            Step::Focus => {
                let f = self.input.focused();
                let said = f
                    .and_then(|id| {
                        self.ui
                            .semantics(id)
                            .map(|s| (s.role, s.label.clone().unwrap_or_default()))
                    })
                    .map_or_else(|| "nothing".to_string(), |(r, l)| format!("{r:?} {l:?}"));
                let at = f
                    .map(|id| self.ui.rect(id))
                    .map_or(String::new(), |r| format!(" at {:.0},{:.0}", r.x, r.y));
                println!("focus: {said}{at}");
            }
            Step::List => {
                for n in self.ui.accessibility_tree().iter().filter(|n| !n.name.is_empty()) {
                    let r = self.ui.rect(n.id);
                    let off = if n.disabled { " (disabled)" } else { "" };
                    println!("{:?} {:?} at {:.0},{:.0}{off}", n.role, n.name, r.x, r.y);
                }
            }
        }
        Ok(())
    }

    fn check(&mut self) {
        use threers::ui::{NodeKind, TextMeasure};
        let wide = self.size.0 as f32;
        let mut texts: Vec<(String, Rect, NodeId)> = vec![];
        // What is in front (a palette, a dialog) is over the rest on purpose.
        let front = self.input.modal().filter(|&m| self.ui.contains(m));
        let mut stack = vec![front.unwrap_or(self.ui.root())];
        while let Some(id) = stack.pop() {
            stack.extend_from_slice(self.ui.children(id));
            let NodeKind::Text(text) = self.ui.kind(id) else {
                continue;
            };
            let r = self.ui.rect(id);
            if text.trim().is_empty() || r.width <= 0.0 || r.height <= 0.0 {
                continue;
            }
            let (w, h) = OverlayPainter::new(&mut self.overlay).measure(text, self.ui.style(id));
            if r.height < h * 1.5 && w - r.width > 2.0 {
                println!("  cut by {:.0}: {text:?}", w - r.width);
            }
            if r.width < 40.0 && r.height > h * 3.5 {
                println!("  squeezed to {:.0}x{:.0}: {text:?}", r.width, r.height);
            }
            if r.x < -1.0 || r.x + r.width > wide + 1.0 {
                println!("  past the edge ({:.0}..{:.0}): {text:?}", r.x, r.x + r.width);
            }
            texts.push((text.clone(), r, id));
        }
        for (i, (a, ra, ia)) in texts.iter().enumerate() {
            for (b, rb, ib) in &texts[i + 1..] {
                let w = (ra.x + ra.width).min(rb.x + rb.width) - ra.x.max(rb.x);
                let h = (ra.y + ra.height).min(rb.y + rb.height) - ra.y.max(rb.y);
                // Only what both show of themselves: a scrolled page runs on
                // under the footer, unseen.
                let seen = |id: NodeId| {
                    let (x, y) = (ra.x.max(rb.x) + w / 2.0, ra.y.max(rb.y) + h / 2.0);
                    self.ui.ancestors(id).all(|p| {
                        let c = self.ui.rect(p);
                        !self.ui.style(p).scroll || (c.y <= y && y <= c.y + c.height && c.x <= x && x <= c.x + c.width)
                    })
                };
                if w > 3.0 && h > 4.0 && seen(*ia) && seen(*ib) {
                    println!("  over each other by {w:.0}x{h:.0}: {a:?} / {b:?}");
                }
            }
        }
        for issue in self.ui.accessibility_audit() {
            let r = self.ui.rect(issue.id);
            println!("  {:?} at {:.0},{:.0}: {}", issue.kind, r.x, r.y, issue.detail);
        }
    }

    fn shot(&mut self, path: &Path) -> Result<(), String> {
        self.frame();
        let (w, h, rgba) = self.picture()?;
        write(path, w, h, &rgba)
    }

    /// What is on the page, but for its numbers, and where: the same while
    /// nothing but them changes.
    fn looks(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for n in self.ui.accessibility_tree() {
            n.name
                .chars()
                .filter(|c| !c.is_ascii_digit())
                .for_each(|c| c.hash(&mut h));
            let r = self.ui.rect(n.id);
            [r.x, r.y, r.height].map(|v| v.round() as i32).hash(&mut h);
        }
        h.finish()
    }

    /// Whether the page came to rest.
    fn settle(&mut self, limit: Duration) -> bool {
        // (a page's answers come one after another)
        const STILL: Duration = Duration::from_millis(1200);
        let (start, loading) = (Instant::now(), crate::i18n::t("common.loading"));
        let (mut seen, mut since) = (self.looks(), Instant::now());
        while start.elapsed() < limit {
            self.frames_until(FRAME * 3, |_| false);
            let now = self.looks();
            let busy = self.ui.accessibility_tree().iter().any(|n| n.name == loading);
            if now != seen || busy {
                (seen, since) = (now, Instant::now());
            } else if since.elapsed() >= STILL {
                return true;
            }
        }
        false
    }

    /// The page in a window tall enough for all of it.
    fn full(&mut self) -> Result<(u32, u32, Vec<u8>), String> {
        const TALLEST: u32 = 6000;
        let before = self.size;
        self.frame();
        for _ in 0..4 {
            // What scrolls out of sight, at most.
            let mut hidden = 0.0f32;
            let mut stack = vec![self.ui.root()];
            while let Some(n) = stack.pop() {
                stack.extend_from_slice(self.ui.children(n));
                if self.ui.style(n).scroll {
                    let (content, view, _) = self.ui.scroll_extent(n);
                    hidden = hidden.max(content - view);
                }
            }
            if hidden < 1.0 || self.size.1 >= TALLEST {
                break;
            }
            self.size.1 = (self.size.1 + hidden.ceil() as u32).min(TALLEST);
            self.frame();
        }
        let made = self.picture();
        self.size = before;
        self.frame();
        made
    }

    fn sweep(&mut self, dir: &Path) -> Result<(), String> {
        use crate::pages::{Route, settings};
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let screens = Route::ALL
            .into_iter()
            .chain([Route::Onboarding, Route::Label, Route::Montage])
            .filter(|r| *r != Route::Settings)
            .map(|r| (format!("{r:?}").to_lowercase(), r, None))
            .chain(settings::all_tabs().map(|t| (format!("settings-{}", t.id()), Route::Settings, Some(t))));
        let mut thumbs = vec![];
        for (name, route, tab) in screens.collect::<Vec<_>>() {
            self.take(&Step::Open(route, tab))?;
            let rest = if self.settle(SETTLE) { "" } else { " (still moving)" };
            println!("{name}:{rest}");
            self.check();
            let (w, h, rgba) = self.full()?;
            write(&dir.join(format!("{name}.png")), w, h, &rgba)?;
            thumbs.push((name, thumbnail(w, h, &rgba)));
        }
        let mut thumbs = thumbs.into_iter();
        for n in 1.. {
            let some: Vec<_> = thumbs.by_ref().take(PER_SHEET).collect();
            if some.is_empty() {
                break;
            }
            let (w, h, rgba) = self.sheet(some)?;
            write(&dir.join(format!("sheet-{n}.png")), w, h, &rgba)?;
        }
        Ok(())
    }

    /// `pictures` side by side, each under its name.
    fn sheet(&mut self, pictures: Vec<(String, threers::ui::image::ImageRef)>) -> Result<(u32, u32, Vec<u8>), String> {
        use threers::style;
        let mut ui = Ui::new();
        let root = ui.root();
        let width = SHEET_COLUMNS * (THUMB.0 + 16) + 16;
        ui.set_style(root, style! { display: flex; flex-direction: row; flex-wrap: wrap; align-items: flex-start; gap: 16px; padding: 16px; box-sizing: border-box; background: #3a3a42; });
        for (name, image) in pictures {
            let cell = ui.add_box(root, style! { display: flex; flex-direction: column; gap: 4px; });
            let label = ui.add_box(cell, style! { font-size: 14px; color: #ffffff; });
            ui.add_text(label, name);
            let (w, h) = (image.width as f32, image.height as f32);
            ui.add_image(cell, style! { width: {w}; height: {h}; }, image);
        }
        ui.layout(width as f32, 10.0, &mut OverlayPainter::new(&mut self.overlay));
        let bottom = ui
            .children(root)
            .iter()
            .map(|c| ui.rect(*c))
            .fold(0.0f32, |b, r| b.max(r.y + r.height));
        let height = bottom as u32 + 16;
        ui.layout(width as f32, height as f32, &mut OverlayPainter::new(&mut self.overlay));
        Ok((width, height, crate::widgets::picture(&ui, width, height)))
    }

    /// See [`Step::Steady`].
    fn steady(&mut self, span: Duration) -> Result<(), String> {
        let size = [self.size.0, self.size.1].map(|v| (v as f32 * self.scale).round() as u32);
        let mut kept: Vec<Vec<u8>> = vec![];
        let (mut frames, mut changed, mut stale, mut flickers) = (0, 0, 0, 0);
        let since = Instant::now();
        let mut fresh = Gpu::new()?;
        while since.elapsed() < span {
            let t = Instant::now();
            self.frame();
            let framed = t.elapsed();
            let (_, _, now) = self.picture()?;
            let drawn = t.elapsed() - framed;
            let scale = self.scale;
            fresh.pass.invalidate();
            let whole = fresh.draw(&self.ui, scale, size)?;
            frames += 1;
            let whole_t = t.elapsed() - framed - drawn;
            if std::env::var_os("SKILL_DRIVE_TIMES").is_some() {
                println!("  frame {framed:.0?} drawn {drawn:.0?} whole {whole_t:.0?}");
            }
            if let Some(r) = differ(&now, &whole, size[0]) {
                stale += 1;
                println!("  stale in frame {frames}: {r:?}");
                if stale == 1 {
                    write(Path::new("/tmp/steady-stale.png"), size[0], size[1], &now)?;
                    write(Path::new("/tmp/steady-fresh.png"), size[0], size[1], &whole)?;
                }
            }
            changed += usize::from(kept.last().is_some_and(|k| *k != now));
            kept.push(now);
            if let [.., a, b, c] = &kept[..]
                && let Some(r) = differ(a, b, size[0])
                && differ(a, c, size[0]).is_none()
            {
                flickers += 1;
                println!("  flicker in frame {}: {r:?}", frames - 1);
                write(Path::new("/tmp/steady-flicker.png"), size[0], size[1], b)?;
            }
            if kept.len() > 3 {
                kept.remove(0);
            }
        }
        println!("  {frames} frames, {changed} changed, {stale} stale, {flickers} flickers");
        Ok(())
    }

    /// The window's picture, at `scale`.
    fn picture(&mut self) -> Result<(u32, u32, Vec<u8>), String> {
        let gpu = self.gpu.get_or_insert_with(|| {
            Gpu::new()
                .map_err(|e| println!("drawn on the CPU, with no GPU: {e}"))
                .ok()
        });
        let Some(gpu) = gpu else {
            let (w, h) = self.size;
            return Ok((w, h, crate::widgets::picture(&self.ui, w, h)));
        };
        let k = self.scale;
        // Measured anew, in the letters it is drawn in.
        self.ui.invalidate_layout();
        self.ui
            .layout(self.size.0 as f32, self.size.1 as f32, &mut gpu.pass.text_measure(k));
        let size = [self.size.0, self.size.1].map(|v| (v as f32 * k).round() as u32);
        let rgba = gpu.draw(&self.ui, k, size)?;
        Ok((size[0], size[1], rgba))
    }
}

/// The box `a` and `b` (as wide as `w`) differ in, by more than rounding.
fn differ(a: &[u8], b: &[u8], w: u32) -> Option<[usize; 4]> {
    let row = w as usize * 4;
    let mut out: Option<[usize; 4]> = None;
    for (y, (p, q)) in a.chunks(row).zip(b.chunks(row)).enumerate() {
        // (most rows are the same)
        if p == q {
            continue;
        }
        for (i, (x, z)) in p.iter().zip(q).enumerate() {
            if x.abs_diff(*z) > 6 {
                let x = i / 4;
                out = Some(out.map_or([x, y, x, y], |[l, t, r, b]| [l.min(x), t.min(y), r.max(x), b.max(y)]));
            }
        }
    }
    out
}

fn write(path: &Path, w: u32, h: u32, rgba: &[u8]) -> Result<(), String> {
    std::fs::write(path, threers::encode_png(w, h, rgba)).map_err(|e| format!("{}: {e}", path.display()))?;
    println!("wrote {}", path.display());
    Ok(())
}

/// A sheet's pictures: how wide, and how tall at most.
const THUMB: (u32, u32) = (480, 560);
/// Few enough to read.
const SHEET_COLUMNS: u32 = 4;
const PER_SHEET: usize = 12;

/// A picture made small (each pixel the mean of those it stands for), its
/// top if it is long.
fn thumbnail(w: u32, h: u32, rgba: &[u8]) -> threers::ui::image::ImageRef {
    let k = w as f32 / THUMB.0 as f32;
    let tall = ((h as f32 / k) as u32).clamp(1, THUMB.1);
    let span = |i: u32, most: u32| {
        let a = ((i as f32 * k) as u32).min(most - 1);
        (a, (((i + 1) as f32 * k) as u32).clamp(a + 1, most))
    };
    let mut out = Vec::with_capacity((THUMB.0 * tall * 4) as usize);
    for y in 0..tall {
        let (y0, y1) = span(y, h);
        for x in 0..THUMB.0 {
            let (x0, x1) = span(x, w);
            let n = (x1 - x0) * (y1 - y0);
            for c in 0..4 {
                let sum: u32 = (y0..y1)
                    .flat_map(|yy| (x0..x1).map(move |xx| ((yy * w + xx) * 4 + c) as usize))
                    .map(|i| u32::from(rgba[i]))
                    .sum();
                out.push((sum / n) as u8);
            }
        }
    }
    threers::ui::image::Image::new(THUMB.0, tall, out).expect("as many pixels as said")
}

/// The device and the pass the window's pictures are drawn with.
struct Gpu {
    gpu: threers::gpu::GpuContext,
    pass: threers::renderer::UiPass,
}

impl Gpu {
    fn new() -> Result<Gpu, String> {
        let gpu = threers::gpu::GpuContext::headless_blocking()?;
        let pass = threers::renderer::UiPass::new(&gpu.device);
        Ok(Gpu { gpu, pass })
    }

    fn draw(&mut self, ui: &Ui, scale: f32, [w, h]: [u32; 2]) -> Result<Vec<u8>, String> {
        use threers::wgpu;
        let (device, queue) = (&self.gpu.device, &self.gpu.queue);
        let most = device.limits().max_texture_dimension_2d;
        if w > most || h > most {
            return Err(format!("{w}x{h} is more than this GPU draws ({most})"));
        }
        let size = wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        };
        // A plain view, as `widgets::BLEND` has the window's.
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("drive"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        self.pass
            .draw_retained(device, queue, &ui.scene(), scale, &view, (w, h), format, crate::clear());
        // Rows are read back padded to 256 bytes.
        let row = (w * 4).next_multiple_of(256);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("drive"),
            size: u64::from(row) * u64::from(h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(h),
                },
            },
            size,
        );
        queue.submit([encoder.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| e.to_string())?;
        let bytes = buffer.slice(..).get_mapped_range().map_err(|e| e.to_string())?;
        Ok((0..h)
            .flat_map(|y| {
                let at = (y * row) as usize;
                bytes[at..at + (w * 4) as usize].iter().copied()
            })
            .collect())
    }
}

fn middle(r: Rect) -> (f32, f32) {
    (r.x + r.width / 2.0, r.y + r.height / 2.0)
}

/// The `n`-th (from 1) thing called `name`: controls before plain text.
fn named(ui: &Ui, name: &str, n: usize) -> Result<NodeId, String> {
    let tree = ui.accessibility_tree();
    let (controls, text): (Vec<_>, Vec<_>) = tree
        .iter()
        .filter(|a| a.name == name)
        .partition(|a| a.role != threers::ui::Role::StaticText);
    let found: Vec<_> = controls.into_iter().chain(text).collect();
    let a = found
        .get(n - 1)
        .ok_or_else(|| format!("{} things are called that", found.len()))?;
    if a.disabled {
        return Err("it is disabled".into());
    }
    Ok(a.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_read() {
        let p = |s| Step::parse(s).unwrap();
        assert_eq!(p("click:Send"), Step::Click("Send".into(), 1));
        assert_eq!(p("click:Use#2"), Step::Click("Use".into(), 2));
        assert_eq!(p("click:C#"), Step::Click("C#".into(), 1));
        assert_eq!(p("at:10,20.5"), Step::At(10.0, 20.5));
        assert_eq!(p("drag:10,20,-5,6"), Step::Drag(10.0, 20.0, -5.0, 6.0));
        assert_eq!(p("type:a: b"), Step::Type("a: b".into()));
        assert_eq!(p("until:done@3"), Step::Until("done".into(), Duration::from_secs(3)));
        assert_eq!(p("until:a@b"), Step::Until("a@b".into(), PATIENCE));
        assert_eq!(p("list"), Step::List);
        assert_eq!(p("check"), Step::Check);
        assert!(matches!(p("accent:teal"), Step::Looks(x) if x.accent.as_deref() == Some("teal")));
        assert!(matches!(p("theme:light"), Step::Looks(_)));
        assert_eq!(p("settle"), Step::Settle(SETTLE));
        assert_eq!(p("settle:2"), Step::Settle(Duration::from_secs(2)));
        assert_eq!(p("size:640x480"), Step::Size(640, 480));
        assert_eq!(
            p("crop:Voice#2@/a/b.png"),
            Step::Crop("Voice".into(), 2, "/a/b.png".into())
        );
        assert_eq!(
            p("open:settings/llm"),
            Step::Open(crate::pages::Route::Settings, crate::pages::settings::Tab::parse("llm"))
        );
        assert!(Step::parse("open:nowhere").is_err());
        for bad in [
            "click:",
            "at:1",
            "at:x,y",
            "wait:-1",
            "wait:x",
            "dance:now",
            "size:0x9",
            "theme:plaid",
            "accent:plaid",
            "crop:a",
            "list:x",
            "",
        ] {
            assert!(Step::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_thumbnail_is_the_mean_and_the_top() {
        // Black and white by turns: grey; below the top, red.
        let (w, h) = (THUMB.0 * 2, THUMB.1 * 2 + 50);
        let rgba: Vec<u8> = (0..w * h)
            .flat_map(|i| match (i / w < THUMB.1 * 2, i % 2) {
                (true, 0) => [0, 0, 0, 255],
                (true, _) => [255, 255, 255, 255],
                _ => [255, 0, 0, 255],
            })
            .collect();
        let t = thumbnail(w, h, &rgba);
        assert_eq!((t.width, t.height), THUMB);
        assert!(t.rgba.chunks(4).all(|p| p == [127, 127, 127, 255]));
    }

    #[test]
    fn controls_are_found_by_name() {
        let (mut ui, mut input) = (Ui::new(), Input::new());
        let _shell = Shell::build(&mut ui, &mut input, crate::pages::Route::Chat, None);
        ui.layout(1100.0, 720.0, &mut threers::ui::FixedWidthText(7.0));
        assert!(named(&ui, &crate::i18n::t("chat.sidebar.newConvo"), 1).is_ok());
        assert!(named(&ui, "no such thing", 1).is_err());
    }
}
