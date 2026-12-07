// SPDX-License-Identifier: GPL-3.0-only
//! Auto Do Not Disturb: the decision engine of `skill_devices::dnd_tick` run
//! on the live band events, and what it decides done to the OS.

use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use skill_devices::{dnd_tick, DndConfig, DndState};
use tracing::{info, warn};

use crate::background::{notice, notice_language};
use crate::routes::settings_io::load_user_settings;
use crate::state::AppState;

/// The engine counts four ticks a second; a second device's bands between
/// them are passed over.
const TICK: Duration = Duration::from_millis(200);
/// With no bands for this long the focus mode it set is taken off, as after
/// a minute of too little signal.
const SILENT: Duration = Duration::from_secs(60);
/// After the OS refuses, how long until it is asked again.
const RETRY: Duration = Duration::from_secs(30);
/// How often the settings are read again.
const CONFIG: Duration = Duration::from_secs(2);

/// What to ask of the OS.
#[derive(Debug, Clone, PartialEq)]
struct Change {
    enable: bool,
    mode: String,
    grayscale: bool,
    /// The i18n key of the notification to send once it is off.
    notify: Option<&'static str>,
}

#[derive(Default)]
struct Engine {
    state: DndState,
    avg: f64,
    below_ticks: u32,
    exit_held: bool,
    /// The focus mode was set with grayscale.
    grayscale: bool,
    last_tick: Option<Instant>,
    refused: Option<Instant>,
    last_error: Option<String>,
}

impl Engine {
    /// One score in; what to ask of the OS, if anything.
    fn tick(&mut self, cfg: &DndConfig, score: f64, snr: f32, now: Instant) -> Option<Change> {
        if self.last_tick.is_some_and(|t| now.duration_since(t) < TICK) {
            return None;
        }
        self.last_tick = Some(now);
        let d = dnd_tick(cfg, &mut self.state, score, snr);
        (self.avg, self.below_ticks, self.exit_held) = (d.avg_score, d.below_ticks, d.exit_held);
        let (enable, mode, grayscale) = d.set_dnd_to?;
        if self.refused.is_some_and(|t| now.duration_since(t) < RETRY) {
            return None;
        }
        // A focus mode the user set is theirs: not taken over, so never
        // taken off.
        if enable && self.state.os_active == Some(true) {
            return None;
        }
        Some(Change {
            enable,
            mode,
            grayscale: if enable { grayscale } else { self.grayscale },
            notify: d.send_exit_notification.then_some(d.exit_body),
        })
    }

    /// The change that ends what the engine set, if it set anything.
    fn off(&self, notify: Option<&'static str>) -> Option<Change> {
        self.state.active.then(|| Change {
            enable: false,
            mode: String::new(),
            grayscale: self.grayscale,
            notify,
        })
    }

    /// Off when the bands have stopped.
    fn silent(&self, cfg: &DndConfig, now: Instant) -> Option<Change> {
        let quiet = self.last_tick.is_some_and(|t| now.duration_since(t) >= SILENT);
        let held_back = self.refused.is_some_and(|t| now.duration_since(t) < RETRY);
        if quiet && !held_back {
            self.off(cfg.exit_notification.then_some("app.notify.dndSignal"))
        } else {
            None
        }
    }

    fn done(&mut self, c: &Change, ok: bool, now: Instant) {
        if ok {
            skill_devices::dnd_apply_os_result(&mut self.state, c.enable);
            self.state.os_active = Some(c.enable);
            self.grayscale = c.enable && c.grayscale;
            self.refused = None;
            self.last_error = None;
            if !c.enable {
                self.forget();
            }
        } else {
            self.refused = Some(now);
        }
    }

    /// What the OS says: a focus mode taken off elsewhere is not set again
    /// until focus has been sustained anew.
    fn observe(&mut self, os: Option<bool>) {
        self.state.os_active = os;
        if os == Some(false) && self.state.active {
            skill_devices::dnd_apply_os_result(&mut self.state, false);
            self.forget();
        }
    }

    fn forget(&mut self) {
        self.state.focus_samples.clear();
        self.state.score_history.clear();
        (self.avg, self.below_ticks, self.exit_held) = (0.0, 0, false);
    }

    /// The fields of the status the app shows.
    fn status(&self, cfg: &DndConfig, now: Instant) -> Value {
        let live = self
            .last_tick
            .is_some_and(|t| now.duration_since(t) < Duration::from_secs(5));
        let exit_window = (cfg.exit_duration_secs as usize * 4).max(4);
        let leaving = self.state.active && self.avg < cfg.focus_threshold && !self.exit_held && self.below_ticks > 0;
        let remaining = exit_window.saturating_sub(self.below_ticks as usize);
        json!({
            "streaming": live,
            "avg_score": if live { self.avg } else { 0.0 },
            "sample_count": if live { self.state.focus_samples.len() } else { 0 },
            "below_ticks": self.below_ticks,
            "exit_secs_remaining": if leaving { remaining as f64 / 4.0 } else { 0.0 },
            "exit_held_by_lookback": self.exit_held,
            "last_error": self.last_error,
            "set_by_app": self.state.active,
        })
    }
}

static ENGINE: LazyLock<Mutex<Engine>> = LazyLock::new(Mutex::default);

fn engine() -> MutexGuard<'static, Engine> {
    ENGINE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn config(state: &AppState) -> DndConfig {
    let c = load_user_settings(state).do_not_disturb;
    DndConfig {
        enabled: c.enabled,
        focus_threshold: f64::from(c.focus_threshold),
        duration_secs: c.duration_secs,
        exit_duration_secs: c.exit_duration_secs,
        focus_lookback_secs: c.focus_lookback_secs,
        exit_notification: c.exit_notification,
        focus_mode_identifier: c.focus_mode_identifier,
        snr_exit_db: c.snr_exit_db,
        grayscale: c.grayscale,
    }
}

/// Ask the OS to set a focus mode, or take it off (tests leave this
/// machine's alone).
pub(crate) fn set_os(enable: bool, mode: &str, grayscale: bool) -> bool {
    if cfg!(test) {
        return true;
    }
    skill_data::dnd::set_dnd(enable, mode, grayscale)
}

/// The live part of `/v1/settings/dnd/status`.
pub(crate) fn status(state: &AppState) -> Value {
    let cfg = config(state);
    engine().status(&cfg, Instant::now())
}

/// Turned off by hand: not set again until focus has been sustained anew.
pub(crate) fn turned_off() {
    engine().observe(Some(false));
}

/// At shutdown, a focus mode the engine set is not left on.
pub(crate) fn shutdown() {
    let change = engine().off(None);
    if let Some(c) = change {
        let ok = set_os(false, "", c.grayscale);
        engine().done(&c, ok, Instant::now());
    }
}

async fn apply(state: &AppState, c: Change) {
    let (enable, mode, grayscale) = (c.enable, c.mode.clone(), c.grayscale);
    let ok = tokio::task::spawn_blocking(move || set_os(enable, &mode, grayscale))
        .await
        .unwrap_or(false);
    engine().done(&c, ok, Instant::now());
    let lang = notice_language(state);
    if !ok {
        warn!(
            "[dnd] the OS refused to turn the focus mode {}",
            if enable { "on" } else { "off" }
        );
        let key = if enable {
            "app.notify.dndRefusedOn"
        } else {
            "app.notify.dndRefusedOff"
        };
        engine().last_error = Some(notice(key, &[], &lang));
        return;
    }
    info!("[dnd] focus mode {}", if enable { "on" } else { "off" });
    state.broadcast("dnd-state-changed", enable);
    if let Some(key) = c.notify {
        let (title, body) = (notice("app.notify.dndTitle", &[], &lang), notice(key, &[], &lang));
        let _ = tokio::task::spawn_blocking(move || skill_data::dnd::send_notification(&title, &body)).await;
    }
}

/// Run the engine on the band events, and follow what the OS says.
pub(crate) fn spawn(state: AppState) {
    use tokio::sync::broadcast::error::RecvError;

    let polled = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(3)).await;
        let mut prev = None;
        loop {
            let os = tokio::task::spawn_blocking(skill_data::dnd::query_os_active)
                .await
                .unwrap_or(None);
            engine().observe(os);
            if os != prev {
                prev = os;
                polled.broadcast("dnd-os-changed", json!({ "os_active": os }));
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });

    tokio::spawn(async move {
        let mut rx = state.events_tx.subscribe();
        let mut cfg = config(&state);
        let mut every = tokio::time::interval(CONFIG);
        loop {
            let change = tokio::select! {
                ev = rx.recv() => match ev {
                    Ok(ev) if ev.r#type == "EegBands" => {
                        let score = ev.payload["engagement"].as_f64();
                        let snr = ev.payload["snr"].as_f64().unwrap_or(0.0) as f32;
                        score.and_then(|s| engine().tick(&cfg, s, snr, Instant::now()))
                    }
                    Ok(_) | Err(RecvError::Lagged(_)) => None,
                    Err(RecvError::Closed) => return,
                },
                _ = every.tick() => {
                    cfg = config(&state);
                    engine().silent(&cfg, Instant::now())
                }
            };
            if let Some(c) = change {
                apply(&state, c).await;
            }
        }
    });
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn cfg() -> DndConfig {
        DndConfig {
            enabled: true,
            focus_threshold: 60.0,
            duration_secs: 2,
            exit_duration_secs: 1,
            focus_lookback_secs: 1,
            exit_notification: true,
            focus_mode_identifier: "work".into(),
            snr_exit_db: 0.0,
            grayscale: true,
        }
    }

    /// Scores a quarter of a second apart, until the engine asks something.
    fn run(e: &mut Engine, at: &mut Instant, score: f64, n: usize) -> Option<Change> {
        (0..n).find_map(|_| {
            *at += Duration::from_millis(250);
            e.tick(&cfg(), score, 10.0, *at)
        })
    }

    #[test]
    fn sustained_focus_sets_it_and_lost_focus_takes_it_off() {
        let (mut e, mut at) = (Engine::default(), Instant::now());
        assert!(run(&mut e, &mut at, 80.0, 7).is_none(), "not sustained yet");
        let on = run(&mut e, &mut at, 80.0, 1).unwrap();
        assert_eq!((on.enable, on.mode.as_str(), on.grayscale), (true, "work", true));
        e.done(&on, true, at);
        assert_eq!(e.status(&cfg(), at)["set_by_app"], true);
        let off = run(&mut e, &mut at, 10.0, 40).unwrap();
        assert!(!off.enable && off.grayscale);
        assert_eq!(off.notify, Some("app.notify.dndFocus"));
        e.done(&off, true, at);
        assert!(e.off(None).is_none());
    }

    #[test]
    fn a_refusal_waits_before_it_asks_again() {
        let (mut e, mut at) = (Engine::default(), Instant::now());
        let on = run(&mut e, &mut at, 80.0, 8).unwrap();
        e.done(&on, false, at);
        assert!(run(&mut e, &mut at, 80.0, 100).is_none());
        assert!(run(&mut e, &mut at, 80.0, 40).is_some());
    }

    #[test]
    fn a_focus_mode_of_the_users_own_is_left_alone() {
        let (mut e, mut at) = (Engine::default(), Instant::now());
        e.observe(Some(true));
        assert!(run(&mut e, &mut at, 80.0, 40).is_none());
        assert!(run(&mut e, &mut at, 10.0, 40).is_none());
        assert!(e.off(None).is_none());
    }

    #[test]
    fn taken_off_elsewhere_it_is_not_set_at_once_again() {
        let (mut e, mut at) = (Engine::default(), Instant::now());
        let on = run(&mut e, &mut at, 80.0, 8).unwrap();
        e.done(&on, true, at);
        e.observe(Some(false));
        assert!(run(&mut e, &mut at, 80.0, 7).is_none());
    }

    #[test]
    fn when_the_bands_stop_it_is_taken_off() {
        let (mut e, mut at) = (Engine::default(), Instant::now());
        let on = run(&mut e, &mut at, 80.0, 8).unwrap();
        e.done(&on, true, at);
        assert!(e.silent(&cfg(), at + Duration::from_secs(59)).is_none());
        assert!(!e.silent(&cfg(), at + SILENT).unwrap().enable);
    }

    #[test]
    fn two_devices_bands_count_as_one_stream() {
        let (mut e, at) = (Engine::default(), Instant::now());
        e.tick(&cfg(), 80.0, 10.0, at);
        e.tick(&cfg(), 80.0, 10.0, at + Duration::from_millis(50));
        assert_eq!(e.state.focus_samples.len(), 1);
    }
}
