//! Raw Signal's recordings looked back at: one, or two side by side.

use super::*;

/// A recording looked back at: which, its name, from when to when (unix
/// seconds), where the window starts, its channels once read.
#[derive(Debug, Clone, PartialEq)]
pub struct Replay {
    pub path: String,
    pub name: String,
    pub start: f64,
    pub end: f64,
    pub at: f64,
    pub channels: Vec<String>,
    /// The labels in the window read: when (unix seconds), what.
    pub labels: Vec<(f64, String)>,
    /// All the recording's labels: to go to.
    pub all_labels: Vec<(f64, String)>,
    /// They came (asked for with the first windows read only, not with
    /// every one).
    pub labels_read: bool,
    /// A second recording drawn under it (side by side, from Compare): as
    /// far into it as this one is into its own.
    pub beside: Option<Box<Replay>>,
    /// Side by side, lined up: how many seconds further into the second
    /// its window is than this one's into its own (0: from their starts).
    pub offset: f64,
    /// The labels chosen to line up by (this one's, the second's).
    pub line_up: (Option<usize>, Option<usize>),
    /// How many samples a second came by the clock, and its stated rate (as
    /// its last window read showed).
    pub clock: Option<(f64, f64)>,
    /// Said to be off its rate (see [`off_rate_now`]).
    pub off_rate: bool,
}

impl Replay {
    pub(super) fn new(path: String, name: String, start: f64, end: f64) -> Replay {
        Replay {
            path,
            name,
            start,
            end,
            at: start,
            channels: vec![],
            labels: vec![],
            all_labels: vec![],
            labels_read: false,
            beside: None,
            offset: 0.0,
            line_up: (None, None),
            clock: None,
            off_rate: false,
        }
    }

    /// The first window's start: side by side, lined up so that the second
    /// began first, as far before this one's start (blank till it begins).
    pub(super) fn first(&self) -> f64 {
        self.start
            - if self.beside.is_some() {
                self.offset.max(0.0)
            } else {
                0.0
            }
    }

    /// The last window's start (`window` seconds wide): side by side, of
    /// whichever ends later, lined up.
    pub(super) fn last(&self, window: f64) -> f64 {
        let end =
            (self.beside.as_deref()).map_or(self.end, |b| self.end.max(self.start + (b.end - b.start) - self.offset));
        (end - window).max(self.first())
    }

    /// The second recording's window start, for this one's at `at`: as
    /// far into it (lined up: `offset` further). Before it began or past
    /// its end, as this one is past its own: blank.
    pub(super) fn beside_at(&self, at: f64) -> Option<(String, f64)> {
        let b = self.beside.as_deref()?;
        Some((b.path.clone(), b.start + (at - self.start) + self.offset))
    }
}

/// A window of a recording's samples, read.
pub(super) const T_RAW: &str = "signal.raw";
/// The same, of the recording drawn beside it.
pub(super) const T_RAW_BESIDE: &str = "signal.raw.beside";

/// The window at `at` of the recording looked back at, asked for (and
/// where it is left, kept).
pub(super) fn read_window(s: &crate::shell::Shell, path: &str, at: f64) {
    if let Ok(mut p) = feed().positions.lock() {
        p.insert(path.to_string(), at);
    }
    let seconds = options().seconds;
    // (all a recording's labels asked for until they came)
    let unread = |beside: bool| {
        (feed().replay.lock().ok()).is_none_or(|r| {
            r.as_ref()
                .and_then(|r| if beside { r.beside.as_deref() } else { Some(r) })
                .is_none_or(|r| !r.labels_read)
        })
    };
    let ask = |path: &str, at: f64, tag, all_labels: bool| {
        s.send(
            crate::daemon::Request::post(
                "/v1/history/raw",
                serde_json::json!({ "csvPath": path, "fromUtc": at, "seconds": seconds, "allLabels": all_labels }),
            )
            .tagged(tag),
        );
    };
    ask(path, at, T_RAW, unread(false));
    // (and the one beside it, as far in)
    let beside =
        (feed().replay.lock().ok()).and_then(|r| r.as_ref().filter(|r| r.path == path).and_then(|r| r.beside_at(at)));
    if let Some((path, at)) = beside {
        if let Ok(mut r) = feed().replay.lock()
            && let Some(b) = r.as_mut().and_then(|r| r.beside.as_deref_mut())
        {
            b.at = at;
        }
        ask(&path, at, T_RAW_BESIDE, unread(true));
    }
}

/// Raw Signal on a recording (from History): its first seconds, a slider
/// to move through it.
pub fn open_recording(s: &mut crate::shell::Shell, path: String, name: String, start: f64, end: f64) {
    // (where it was left, if it was looked at before)
    let at = feed()
        .positions
        .lock()
        .ok()
        .and_then(|p| p.get(&path).copied())
        .unwrap_or(start)
        .clamp(start, end.max(start));
    if let Ok(mut r) = feed().replay.lock() {
        *r = Some(Replay {
            at,
            ..Replay::new(path.clone(), name, start, end)
        });
    }
    // (no rows of what was shown before, its channels not these)
    feed().clear_rings();
    read_window(s, &path, at);
    s.perform(crate::pages::Action::Navigate(crate::pages::Route::Signal));
}

/// A recording, in a table of what was recorded: its path, name, start and
/// end (unix seconds).
pub type Recording = (String, String, f64, f64);

/// Raw Signal on two recordings (from Compare), the second under the
/// first: both from their starts, moved through together.
pub fn open_side_by_side(s: &mut crate::shell::Shell, a: Recording, b: Recording) {
    let (path, name, start, end) = a;
    if let Ok(mut r) = feed().replay.lock() {
        *r = Some(Replay {
            beside: Some(Box::new(Replay::new(b.0, b.1, b.2, b.3))),
            ..Replay::new(path.clone(), name, start, end)
        });
    }
    feed().clear_rings();
    feed().playing.store(false, Ordering::Relaxed);
    read_window(s, &path, start);
    s.perform(crate::pages::Action::Navigate(crate::pages::Route::Signal));
}

/// A recording looked back at, ten times a second: its window read once the
/// slider has rested; played on, a second each second (to its end).
pub(super) fn tick_replay(s: &crate::shell::Shell) {
    let f = feed();
    let Some(r) = f.replay.lock().ok().and_then(|r| r.clone()) else {
        return;
    };
    let now = std::time::Instant::now();
    let rested = f
        .moved
        .lock()
        .ok()
        .and_then(|mut m| m.take_if(|at| now.duration_since(*at) >= std::time::Duration::from_millis(150)));
    if rested.is_some() {
        read_window(s, &r.path, r.at);
    }
    if !f.playing.load(Ordering::Relaxed) {
        return;
    }
    let due = f.stepped.lock().is_ok_and(|mut st| {
        let due = st.is_none_or(|at| now.duration_since(at) >= std::time::Duration::from_secs(1));
        if due {
            *st = Some(now);
        }
        due
    });
    if !due {
        return;
    }
    let last = r.last(f64::from(options().seconds));
    let at = (r.at + 1.0).min(last);
    if at >= last {
        f.playing.store(false, Ordering::Relaxed);
    }
    if let Ok(mut rp) = f.replay.lock()
        && let Some(rp) = rp.as_mut()
    {
        rp.at = at;
    }
    read_window(s, &r.path, at);
}

/// Whether what has the focus uses `key` itself, so it is not the
/// recording's to move by: Space presses a button or switch and is typed in
/// a box; the arrows, Home and End move in a box, slider, choice, menu or
/// tabs, but a button or switch has no use for them.
pub(super) fn focus_takes(key: &str, focus: Option<Role>) -> bool {
    let typed_in = matches!(focus, Some(Role::TextBox | Role::TextArea | Role::SearchBox));
    let moved_in = matches!(focus, Some(Role::Slider | Role::Radio | Role::MenuItem | Role::Tab));
    let pressed = matches!(
        focus,
        Some(Role::Button | Role::Switch | Role::MenuItem | Role::Tab | Role::Radio)
    );
    match key {
        " " | "Space" => typed_in || pressed,
        "ArrowRight" | "ArrowLeft" | "Home" | "End" => typed_in || moved_in,
        _ => typed_in,
    }
}

/// A key while a recording is shown (wherever the focus is, but in a box
/// typed in or a control that takes the key itself): Space plays or pauses,
/// ← and → step a second (with Shift, a window). Returns whether it took it.
pub fn replay_key(s: &crate::shell::Shell, key: &str, shift: bool, focus_role: Option<Role>) -> bool {
    let f = feed();
    let Some(r) = f.replay.lock().ok().and_then(|r| r.clone()) else {
        return false;
    };
    let takes_it = focus_takes(key, focus_role);
    if takes_it {
        return false;
    }
    let window = f64::from(options().seconds);
    let step = if shift { window } else { 1.0 };
    let to = match key {
        " " | "Space" => {
            f.playing.fetch_xor(true, Ordering::Relaxed);
            if let Ok(mut st) = f.stepped.lock() {
                *st = Some(std::time::Instant::now());
            }
            return true;
        }
        "ArrowRight" => r.at + step,
        "ArrowLeft" => r.at - step,
        "Home" => r.first(),
        "End" => r.last(window),
        _ => return false,
    };
    let to = to.clamp(r.first(), r.last(window));
    if let Ok(mut rp) = f.replay.lock()
        && let Some(rp) = rp.as_mut()
    {
        rp.at = to;
    }
    read_window(s, &r.path, to);
    true
}

/// Back to the live stream.
pub(super) fn close_recording() {
    feed().playing.store(false, Ordering::Relaxed);
    if let Ok(mut r) = feed().replay.lock() {
        *r = None;
    }
    feed().clear_rings();
}

/// Side by side: with labels in both, a label of each to line them up by
/// (the same moment in both: a blink, a task begun); the second moved a
/// little by hand; or back to lining them up by their starts.
pub(super) fn line_up(r: &Replay, clock: &dyn Fn(f64) -> String) -> Option<El> {
    type Sh = crate::shell::Shell;
    let b = r.beside.as_deref()?;
    let names = |labels: &[(f64, String)]| -> Vec<String> {
        labels
            .iter()
            .map(|(at, words)| format!("{words} · {}", clock(*at)))
            .collect()
    };
    // (a label chosen on one side; with the other's, lined up and gone to)
    let choose = |second: bool| {
        move |s: &mut Sh, i: usize| {
            let window = f64::from(options().seconds);
            change_replay(s, |r| {
                if second {
                    r.line_up.1 = Some(i);
                } else {
                    r.line_up.0 = Some(i);
                }
                if let (Some(a), Some(k)) = r.line_up
                    && let Some(&(at_a, _)) = r.all_labels.get(a)
                    && let Some(b) = r.beside.as_deref()
                    && let Some(&(at_b, _)) = b.all_labels.get(k)
                {
                    r.offset = (at_b - b.start) - (at_a - r.start);
                    r.at = (at_a - 1.0).clamp(r.first(), r.last(window));
                }
            });
        }
    };
    let pick = |label: String, labels: &[(f64, String)], at: Option<usize>, second: bool| {
        threers::ui::view::picker_menu(label, names(labels), at, choose(second))
    };
    let labelled = !r.all_labels.is_empty() && !b.all_labels.is_empty();
    // (one with labels, the other none: which has none, rather than nothing)
    let unlabelled = match (r.all_labels.is_empty(), b.all_labels.is_empty()) {
        (true, false) => Some("A"),
        (false, true) => Some("B"),
        _ => None,
    };
    let unlabelled = unlabelled
        .map(|side| text(tf("app.signal.noLabelsToLineUp", &[("side", side)])).foreground(Token::SecondaryText));
    let pickers = labelled.then(|| {
        [
            pick(t("app.signal.lineUpA"), &r.all_labels, r.line_up.0, false),
            pick(t("app.signal.lineUpB"), &b.all_labels, r.line_up.1, true),
        ]
    });
    // B moved by hand, a little each press (where no label lines them up).
    let nudges = NUDGES.map(|by| {
        button(signed_seconds(by), move |s: &mut Sh| {
            let window = f64::from(options().seconds);
            change_replay(s, |r| nudge(r, by, window));
        })
        .button_style(threers::ui::components::ButtonKind::Plain)
        .semantics(Semantics::new(Role::Button).label(tf("app.signal.nudge", &[("s", &signed_seconds(by))])))
    });
    let from_starts = (r.offset != 0.0).then(|| {
        button(t("app.signal.fromStarts"), |s: &mut Sh| {
            change_replay(s, |r| {
                (r.offset, r.line_up) = (0.0, (None, None));
                r.at = r.at.max(r.start);
            });
        })
        .button_style(threers::ui::components::ButtonKind::Plain)
    });
    Some(
        hstack(
            widgets::Space::S,
            std::iter::once(text(t("app.signal.lineUp")).foreground(Token::SecondaryText))
                .chain(pickers.into_iter().flatten())
                .chain(unlabelled)
                .chain(nudges)
                .chain(from_starts),
        )
        .vertical_alignment(threers::ui::view::VerticalAlignment::Center)
        .css("flex-wrap: wrap"),
    )
}

/// How far B is moved at a press, in seconds.
pub(super) const NUDGES: [f64; 4] = [-1.0, -0.1, 0.1, 1.0];

/// `r`'s second recording moved `by` seconds later (shown `by` further
/// into it), the window kept within both.
pub(super) fn nudge(r: &mut Replay, by: f64, window: f64) {
    r.offset += by;
    // (back where it began: exactly, not a float's hair off)
    if r.offset.abs() < 1e-6 {
        r.offset = 0.0;
    }
    r.at = r.at.clamp(r.first(), r.last(window));
}

/// `x` seconds with its sign, in the language's unit (`+0.1s`, `−1,0 s`).
pub(super) fn signed_seconds(x: f64) -> String {
    let sign = if x < 0.0 { "−" } else { "+" };
    tf(
        "app.unit.seconds",
        &[("n", &format!("{sign}{}", crate::format::decimal(x.abs(), 1)))],
    )
}

/// The recording looked back at changed, and its window (moved) read.
pub(super) fn change_replay(s: &crate::shell::Shell, change: impl FnOnce(&mut Replay)) {
    let mut go = None;
    if let Ok(mut rp) = feed().replay.lock()
        && let Some(r) = rp.as_mut()
    {
        change(r);
        go = Some((r.path.clone(), r.at));
    }
    if let Some((path, at)) = go {
        read_window(s, &path, at);
    }
}

/// The names of the rows drawn for `r`, its own channels' as its windows
/// said (side by side, the first's marked A, then the second's marked B):
/// as many as there are rows, whatever each recording has.
pub(super) fn row_names(r: &Replay) -> Vec<String> {
    match r.beside.as_deref() {
        None => r.channels.clone(),
        Some(b) => (r.channels.iter().map(|n| format!("A {n}")))
            .chain(b.channels.iter().map(|n| format!("B {n}")))
            .collect(),
    }
}

/// How far off its stated rate a window's samples must have come to say
/// so: well past the ±1% a window's measure is off by (a device stamps a
/// packet of samples at once), and a source that ran slow is 3-5% off.
const OFF_RATE: f64 = 0.03;
/// Said so, how near its rate a window must come for it to stop being said
/// (not on and off from window to window about [`OFF_RATE`]).
const OFF_RATE_CLEARS: f64 = 0.02;

/// Whether a recording is said to be off its rate, with its last window's
/// `clock` (samples a second, stated rate) in, and `was` it before.
pub(super) fn off_rate_now(was: bool, clock: Option<(f64, f64)>) -> bool {
    let Some((pace, rate)) = clock else { return was };
    let off = (pace / rate - 1.0).abs();
    off > if was { OFF_RATE_CLEARS } else { OFF_RATE }
}

/// What of `r` (side by side, of either, marked A or B) came, in the window
/// shown, at another rate than it says, by more than [`OFF_RATE`] (a source
/// that ran slow): empty if none, or not yet known.
pub(super) fn off_rate(r: &Replay) -> String {
    let side = |mark: &str| {
        if r.beside.is_some() {
            format!("{mark} · ")
        } else {
            String::new()
        }
    };
    let line = |mark: String, rp: &Replay| {
        let (pace, rate) = rp.clock?;
        rp.off_rate.then(|| {
            let n = crate::format::decimal(pace, 1);
            format!(
                "{mark}{}",
                tf(
                    "app.signal.offRate",
                    &[("n", &n), ("rate", &crate::format::decimal(rate, 0))]
                )
            )
        })
    };
    let first = line(side("A"), r);
    let second = r.beside.as_deref().and_then(|b| line(side("B"), b));
    first.into_iter().chain(second).collect::<Vec<_>>().join(" · ")
}

/// Each recording looked back at, to show in History.
pub(super) fn in_history(r: &Replay) -> El {
    type Sh = crate::shell::Shell;
    let show = |label: String, path: String, start: f64| {
        // (History is another crate's page: the app shows it, in the main
        // window, whichever window asked)
        button(label, move |s: &mut Sh| {
            s.ask_app(crate::shell::AppRequest::ShowInHistory(path.clone(), start));
        })
        .button_style(threers::ui::components::ButtonKind::Plain)
    };
    let Some(b) = r.beside.as_deref() else {
        return show(t("app.signal.showInHistory"), r.path.clone(), r.start);
    };
    let side = |which: &str| tf("app.signal.showSideInHistory", &[("side", which)]);
    hstack(
        widgets::Space::S,
        [
            show(side("A"), r.path.clone(), r.start),
            show(side("B"), b.path.clone(), b.start),
        ],
    )
    .css("flex-wrap: wrap")
}

/// A recording looked back at: which, a slider through it (its time
/// shown), back to live; then its window drawn as the live one is.
pub(super) fn replay_view(m: &Model, r: &Replay) -> Vec<El> {
    type Sh = crate::shell::Shell;
    want(0.0);
    let o = &m.options;
    let window = f64::from(o.seconds);
    let span = (r.last(window) - r.first()) as f32;
    let clock = |unix: f64| {
        chrono::DateTime::from_timestamp(unix as i64, 0)
            .map(|d| d.with_timezone(&chrono::Local).format("%H:%M:%S").to_string())
            .unwrap_or_default()
    };
    let shown = format!("{} – {}", clock(r.at), clock(r.at + window));
    let position = threers::ui::binding::Binding::new(
        |_: &Sh| {
            feed()
                .replay
                .lock()
                .ok()
                .and_then(|r| r.as_ref().map(|r| (r.at - r.first()) as f32))
                .unwrap_or(0.0)
        },
        |_: &mut Sh, v: f32| {
            if let Ok(mut r) = feed().replay.lock()
                && let Some(r) = r.as_mut()
            {
                r.at = r.first() + f64::from(v);
            }
            // (read once the slider rests: not at each step of a drag)
            if let Ok(mut m) = feed().moved.lock() {
                *m = Some(std::time::Instant::now());
            }
        },
    );
    let head = inset_group(
        "",
        [
            hstack(
                widgets::Space::M,
                [
                    vstack(
                        widgets::Space::XS,
                        std::iter::once(text(tf("app.signal.recording", &[("name", &r.name)])).bold())
                            .chain(r.beside.as_deref().map(|b| {
                                // (side by side: which rows are which, and
                                // how far B is moved when lined up)
                                let mut which = tf("app.signal.sideBySide", &[("a", &r.name), ("b", &b.name)]);
                                if r.offset != 0.0 {
                                    which = format!(
                                        "{which} · {}",
                                        tf("app.signal.shifted", &[("s", &signed_seconds(r.offset))])
                                    );
                                }
                                muted_el(which)
                            }))
                            .chain(Some(off_rate(r)).filter(|w| !w.is_empty()).map(muted_el))
                            .chain(std::iter::once(in_history(r))),
                    )
                    .alignment(threers::ui::view::HorizontalAlignment::Leading)
                    .fill_width(),
                    button(
                        t(if m.playing {
                            "app.signal.pause"
                        } else {
                            "app.signal.play"
                        }),
                        |_: &mut Sh| {
                            let f = feed();
                            f.playing.fetch_xor(true, Ordering::Relaxed);
                            if let Ok(mut st) = f.stepped.lock() {
                                *st = Some(std::time::Instant::now());
                            }
                        },
                    ),
                    button(t("app.signal.backToLive"), |_: &mut Sh| close_recording()),
                ],
            )
            .vertical_alignment(threers::ui::view::VerticalAlignment::Center)
            .fill_width(),
            threers::ui::view::slider_showing(t("app.signal.position"), shown, position, 0.0..=span.max(1.0), 1.0),
        ]
        .into_iter()
        .chain(line_up(r, &clock))
        // Its labels, each to go to (a second before it); side by side, the
        // second's too, each marked with which (and the first moved as far
        // into its own).
        .chain({
            let side = |mark: &str| {
                if r.beside.is_some() {
                    format!("{mark} · ")
                } else {
                    String::new()
                }
            };
            let first = (r.all_labels.iter()).map(|(at, words)| (side("A"), *at, words.clone(), at - 1.0));
            let second = (r.beside.iter()).flat_map(|b| {
                let mark = side("B");
                (b.all_labels.iter()).map(move |(at, words)| {
                    (
                        mark.clone(),
                        *at,
                        words.clone(),
                        r.start + (at - 1.0 - b.start) - r.offset,
                    )
                })
            });
            let all: Vec<_> = first.chain(second).collect();
            (!all.is_empty()).then(|| {
                widgets::flow_el(all.into_iter().map(|(mark, at, words, to)| {
                    let to = to.clamp(r.first(), r.last(window));
                    threers::ui::view::button(format!("{mark}{words} · {}", clock(at)), move |s: &mut Sh| {
                        change_replay(s, |rp| rp.at = to);
                    })
                    .button_style(threers::ui::components::ButtonKind::Plain)
                    .help(t("app.signal.goTo"))
                }))
            })
        }),
    );
    let names = row_names(r);
    let mut out = vec![controls(o, true, false), head];
    if names.is_empty() {
        out.push(widgets::loading_el());
    } else {
        out.push(inset_group("", [live(names, *o, true), legend()]));
    }
    out
}
