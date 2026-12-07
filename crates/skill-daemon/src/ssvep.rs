// SPDX-License-Identifier: GPL-3.0-only
//! SSVEP and cVEP runs: brain–computer interface selection by gaze.
//!
//! The app shows a layout's targets; the session's detector (fed in
//! `session::pipeline`) tells which one the user looks at. Two paradigms:
//!
//! * **SSVEP** (`skill_eeg::ssvep`): each target flickers at its own
//!   frequency. A run starts with a **baseline** — `baseline_s` seconds with
//!   the stimulus off, so every target's resting score is known (resting
//!   alpha would otherwise pass for a 10 Hz look).
//! * **cVEP** (`skill_eeg::cvep`): every target flashes one binary code,
//!   shifted by its own lag. The answer to the code is personal: the first run
//!   on a device and montage starts with a **calibration** — `calibration_s`
//!   seconds looking at one target — and the template it learns is saved
//!   (`cvep_templates.json` in the data directory) for later runs. The page
//!   reports when it starts drawing the code (`POST /ssvep/stimulus`); the
//!   detector lines that up with the EEG timestamps.
//!
//! Then **running** — each selection runs its target's action (type,
//! backspace, send to chat, …) and may turn the page — **paused** (stimulus
//! off, nothing selected) and stopped.
//!
//! Events: `SsvepState` (the run, or `null`, on every change), `SsvepScores`
//! (every 0.25 s while EEG flows) and `SsvepSelect` (each selection). Each
//! carries `device_kind` / `device_id` of the session the EEG came from.
//!
//! Markers (source `ssvep`) go into the recording: run start and end,
//! stimulus on/off, every cVEP code start (at the time the page drew it),
//! calibrations, every selection and every text sent. Run start/end,
//! calibrations and sent text also become labels.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::json;
use skill_daemon_state::ssvep::{SsvepPhase, SsvepRun};
use skill_eeg::cvep::{CvepConfig, CvepTemplate};
use skill_eeg::ssvep::{SsvepConfig, SsvepUpdate};
use skill_settings::ssvep::{Paradigm, SsvepAction, SsvepLayout, Waveform};

use crate::routes::settings_io::load_user_settings;
use crate::state::AppState;

/// Baseline length limits (seconds). The detector needs at least one full
/// window plus a few updates to average.
const MAX_BASELINE_S: f64 = 60.0;
/// Longest cVEP calibration (seconds).
const MAX_CALIBRATION_S: f64 = 180.0;
/// Where cVEP templates are kept, in the data directory.
const TEMPLATES_FILE: &str = "cvep_templates.json";
/// Below this, a calibration's response is too unrepeatable to trust much.
const WEAK_RELIABILITY: f64 = 0.3;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StartRequest {
    /// A layout by id (built-in or the user's) ...
    #[serde(default)]
    pub layout_id: Option<String>,
    /// ... or given in full, for this run only.
    #[serde(default)]
    pub layout: Option<SsvepLayout>,
    /// SSVEP: override the settings' baseline length.
    #[serde(default)]
    pub baseline_s: Option<f64>,
    /// cVEP: override the settings' calibration length.
    #[serde(default)]
    pub calibration_s: Option<f64>,
    /// cVEP: calibrate even when a saved template fits.
    #[serde(default)]
    pub recalibrate: bool,
    /// How the targets are drawn; the paradigm's own when none is given.
    #[serde(default)]
    pub waveform: Option<Waveform>,
}

/// What a selection did, for the `SsvepSelect` event.
#[derive(Debug, Serialize)]
struct Selection {
    run_id: u64,
    position: usize,
    label: String,
    /// SSVEP: the target's frequency (Hz).
    #[serde(skip_serializing_if = "Option::is_none")]
    frequency: Option<f64>,
    /// cVEP: the target's lag (bits).
    #[serde(skip_serializing_if = "Option::is_none")]
    lag: Option<usize>,
    action: SsvepAction,
    page_before: usize,
    page: usize,
    /// The run's text after the action.
    text: String,
    /// Text to hand to the chat as a draft (`send` / `chat` actions).
    #[serde(skip_serializing_if = "Option::is_none")]
    chat: Option<String>,
    /// Leader's lead over the runner-up (SSVEP: score ratio; cVEP:
    /// correlation difference).
    margin: f64,
    #[serde(skip)]
    stop: bool,
}

impl Selection {
    fn describe(&self) -> String {
        match (self.frequency, self.lag) {
            (Some(f), _) => format!("SSVEP select: {} ({f} Hz)", self.label),
            (None, Some(lag)) => format!("cVEP select: {} (lag {lag})", self.label),
            (None, None) => format!("select: {}", self.label),
        }
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn tag(paradigm: Paradigm) -> &'static str {
    match paradigm {
        Paradigm::Ssvep => "SSVEP",
        Paradigm::Cvep => "cVEP",
    }
}

fn broadcast_state(state: &AppState, reason: Option<&str>, error: Option<&str>) {
    let run = state.ssvep.snapshot();
    state.broadcast(
        "SsvepState",
        json!({ "running": run.is_some(), "run": run, "reason": reason, "error": error }),
    );
}

/// The run's status, as `/v1/ssvep/status` returns it.
pub(crate) fn status(state: &AppState) -> serde_json::Value {
    let run = state.ssvep.snapshot();
    json!({ "running": run.is_some(), "run": run })
}

// ── cVEP templates on disk ────────────────────────────────────────────────────

#[derive(Debug, Default, Serialize, Deserialize)]
struct TemplateStore {
    templates: Vec<StoredTemplate>,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredTemplate {
    key: String,
    device_kind: String,
    device_id: Option<String>,
    saved_unix_ms: u64,
    template: CvepTemplate,
}

/// Fastest a sine-shaped code runs (bits/s): four frames a bit on a 60 Hz
/// screen, so each bit's ease is really drawn, not caught at one point.
pub const SINE_MAX_BIT_RATE_HZ: f64 = 15.0;

/// The cVEP configuration a run uses: the settings', with a sine-shaped
/// code slowed to [`SINE_MAX_BIT_RATE_HZ`].
fn cvep_for(settings: &CvepConfig, waveform: Waveform) -> CvepConfig {
    let mut cvep = settings.clone();
    if waveform == Waveform::Sine {
        cvep.bit_rate_hz = cvep.bit_rate_hz.min(SINE_MAX_BIT_RATE_HZ);
    }
    cvep
}

/// A template is for one headset, montage, sample rate, code and waveform
/// (the response to a sine-shaped code is not the square one's). Square
/// keys have no suffix, so templates saved before there was a choice still
/// fit.
fn template_key(
    device_kind: &str,
    device_id: Option<&str>,
    channels: &[String],
    sr: f64,
    cvep: &CvepConfig,
    waveform: Waveform,
) -> String {
    let code: String = cvep.code.iter().map(|b| if *b == 1 { '1' } else { '0' }).collect();
    let shape = match waveform {
        Waveform::Square => "",
        Waveform::Sine => "|sine",
    };
    format!(
        "{device_kind}|{}|{}|{sr}|{}|{code}|{}-{}{shape}",
        device_id.unwrap_or(""),
        channels.join(","),
        cvep.bit_rate_hz,
        cvep.low_hz,
        cvep.high_hz
    )
}

fn templates_path(state: &AppState) -> PathBuf {
    let dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    dir.join(TEMPLATES_FILE)
}

fn load_templates(path: &Path) -> TemplateStore {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn saved_template(state: &AppState, key: &str) -> Option<CvepTemplate> {
    load_templates(&templates_path(state))
        .templates
        .into_iter()
        .find(|t| t.key == key)
        .map(|t| t.template)
}

fn save_template(state: &AppState, run: &SsvepRun, template: &CvepTemplate) -> std::io::Result<()> {
    let path = templates_path(state);
    let mut store = load_templates(&path);
    store.templates.retain(|t| t.key != run.template_key);
    store.templates.push(StoredTemplate {
        key: run.template_key.clone(),
        device_kind: run.device_kind.clone().unwrap_or_default(),
        device_id: run.device_id.clone(),
        saved_unix_ms: unix_ms(),
        template: template.clone(),
    });
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&store).map_err(std::io::Error::other)?)?;
    std::fs::rename(tmp, path)
}

// ── Run control ───────────────────────────────────────────────────────────────

/// Start a run (ending any run already going).
pub(crate) fn start(state: &AppState, req: StartRequest) -> Result<SsvepRun, String> {
    let (connected, sample_rate, device_kind, device_id, channel_names) = {
        let s = state.status.lock().map_err(|_| "status unavailable")?;
        (
            s.state == "connected",
            s.eeg_sample_rate_hz,
            s.device_kind.clone(),
            s.device_id.clone(),
            s.channel_names.clone(),
        )
    };
    if !connected || sample_rate <= 0.0 {
        return Err("no EEG device is streaming: connect one first".into());
    }

    let settings = load_user_settings(state).ssvep;
    let layout = match (req.layout, req.layout_id) {
        (Some(layout), _) => layout,
        (None, Some(id)) => settings
            .layout(&id)
            .ok_or_else(|| format!("no SSVEP layout \"{id}\""))?,
        (None, None) => return Err("give a layoutId or a layout".into()),
    };

    let mut run = SsvepRun {
        run_id: 0,
        paradigm: layout.paradigm,
        waveform: req.waveform.unwrap_or(Waveform::default_for(layout.paradigm)),
        layout,
        frequencies: Vec::new(),
        lags: Vec::new(),
        code: None,
        bit_rate_hz: None,
        stimulus_t0_unix_ms: None,
        calibration_s: 0.0,
        calibration_started_unix_ms: None,
        template_reliability: None,
        page: 0,
        text: String::new(),
        phase: SsvepPhase::Running,
        started_unix_ms: unix_ms(),
        baseline_s: 0.0,
        selections: 0,
        channels: Vec::new(),
        coverage: None,
        normalized: false,
        device_kind: Some(device_kind.clone()),
        device_id: device_id.clone(),
        config: settings.detector.clone(),
        cvep: settings.cvep.clone(),
        template: None,
        template_key: String::new(),
        reset_seq: 0,
    };

    let start_marker = match run.paradigm {
        Paradigm::Ssvep => {
            let frequencies = run.layout.frequencies_or(&settings.detector)?;
            let config = SsvepConfig {
                frequencies: frequencies.clone(),
                ..settings.detector.clone()
            };
            config.validate(sample_rate)?;
            let min_baseline = config.window_s + 4.0 * config.step_s;
            let baseline_s = req.baseline_s.unwrap_or(settings.baseline_s);
            if !(baseline_s.is_finite() && (min_baseline..=MAX_BASELINE_S).contains(&baseline_s)) {
                return Err(format!(
                    "baselineS must be {min_baseline:.1}–{MAX_BASELINE_S:.0} s for a {:.1} s window",
                    config.window_s
                ));
            }
            run.frequencies = frequencies;
            run.config = config;
            run.baseline_s = baseline_s;
            run.phase = SsvepPhase::Baseline;
            format!("SSVEP run start: {} (baseline {baseline_s:.0} s)", run.layout.name)
        }
        Paradigm::Cvep => {
            run.cvep = cvep_for(&settings.cvep, run.waveform);
            let cvep = &run.cvep.clone();
            let lags = run.layout.lags_or(cvep)?;
            cvep.validate(sample_rate, &lags)?;
            run.lags = lags;
            run.code = Some(cvep.code.clone());
            run.bit_rate_hz = Some(cvep.bit_rate_hz);
            run.template_key = template_key(
                &device_kind,
                device_id.as_deref(),
                &channel_names,
                sample_rate,
                cvep,
                run.waveform,
            );
            run.template = if req.recalibrate {
                None
            } else {
                saved_template(state, &run.template_key)
            };
            match &run.template {
                Some(t) => {
                    run.template_reliability = Some(t.reliability);
                    format!("cVEP run start: {} (saved calibration)", run.layout.name)
                }
                None => {
                    let min = cvep.cycle_s() * cvep.min_calibration_cycles as f64 + 1.0;
                    // The settings' length stretches to a slower code's minimum;
                    // a length asked for is checked as it is.
                    let calibration_s = req.calibration_s.unwrap_or(settings.calibration_s.max(min));
                    if !(calibration_s.is_finite() && (min..=MAX_CALIBRATION_S).contains(&calibration_s)) {
                        return Err(format!("calibrationS must be {min:.0}–{MAX_CALIBRATION_S:.0} s"));
                    }
                    run.calibration_s = calibration_s;
                    run.phase = SsvepPhase::Calibration;
                    format!("cVEP run start: {} (calibration {calibration_s:.0} s)", run.layout.name)
                }
            }
        }
    };

    if state.ssvep.snapshot().is_some() {
        stop(state, "replaced");
    }
    run.run_id = state.ssvep.next_run_id();
    state.ssvep.update(|r| *r = Some(run.clone()));
    state.ssvep.queue_marker(start_marker, true);
    tracing::info!(run = run.run_id, layout = %run.layout.id, paradigm = ?run.paradigm, phase = ?run.phase, "SSVEP run started");
    broadcast_state(state, Some("started"), None);

    if run.phase == SsvepPhase::Baseline {
        // End the baseline after `baseline_s`, if this run is still in it.
        let (state2, run_id, secs) = (state.clone(), run.run_id, run.baseline_s);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs_f64(secs)).await;
            let moved = state2.ssvep.update(|r| match r {
                Some(run) if run.run_id == run_id && run.phase == SsvepPhase::Baseline => {
                    run.phase = SsvepPhase::Running;
                    true
                }
                _ => false,
            });
            if moved {
                state2.ssvep.queue_marker("SSVEP stimulus on", false);
                broadcast_state(&state2, Some("baseline_done"), None);
            }
        });
    }
    Ok(run)
}

/// cVEP: the page started drawing the code at `t0_unix_ms` (also after a
/// pause, or whenever it restarts the code). The first one of a calibration
/// starts its clock.
pub(crate) fn set_stimulus(state: &AppState, run_id: u64, t0_unix_ms: f64) -> Result<(), String> {
    if !(t0_unix_ms.is_finite() && t0_unix_ms > 0.0) {
        return Err("t0UnixMs must be a Unix time in milliseconds".into());
    }
    let calibration = state.ssvep.update(|r| {
        let run = r
            .as_mut()
            .filter(|run| run.run_id == run_id)
            .ok_or("no such SSVEP run")?;
        if run.paradigm != Paradigm::Cvep {
            return Err("only cVEP runs take a stimulus time");
        }
        run.stimulus_t0_unix_ms = Some(t0_unix_ms);
        if run.phase == SsvepPhase::Calibration && run.calibration_started_unix_ms.is_none() {
            run.calibration_started_unix_ms = Some(t0_unix_ms);
            return Ok(Some(run.calibration_s));
        }
        Ok(None)
    })?;
    state
        .ssvep
        .queue_marker_at(t0_unix_ms / 1000.0, "cVEP code start", false);

    if let Some(secs) = calibration {
        broadcast_state(state, Some("calibrating"), None);
        // The calibration ends `calibration_s` after the code first started;
        // the session's detector learns the template on the phase change.
        let state2 = state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs_f64(secs)).await;
            state2.ssvep.update(|r| {
                if let Some(run) = r
                    .as_mut()
                    .filter(|run| run.run_id == run_id && run.phase == SsvepPhase::Calibration)
                {
                    run.phase = SsvepPhase::Running;
                }
            });
        });
    }
    Ok(())
}

/// cVEP: the session's detector finished the calibration.
pub(crate) fn on_calibrated(state: &AppState, run_id: u64, result: Result<CvepTemplate, String>) {
    let Some(run) = state.ssvep.snapshot().filter(|r| r.run_id == run_id) else {
        return;
    };
    match result {
        Ok(template) => {
            if let Err(e) = save_template(state, &run, &template) {
                tracing::error!(%e, "cVEP template not saved");
            }
            state.ssvep.queue_marker(
                format!(
                    "cVEP calibration done: {} cycles, reliability {:.2}",
                    template.cycles, template.reliability
                ),
                true,
            );
            tracing::info!(
                run = run_id,
                cycles = template.cycles,
                reliability = template.reliability,
                "cVEP calibrated"
            );
            let reason = if template.reliability < WEAK_RELIABILITY {
                "calibrated_weak"
            } else {
                "calibrated"
            };
            broadcast_state(state, Some(reason), None);
        }
        Err(e) => {
            tracing::warn!(run = run_id, "cVEP calibration failed: {e}");
            state.ssvep.queue_marker(format!("cVEP calibration failed: {e}"), true);
            stop_with(state, "calibration_failed", Some(&e));
        }
    }
}

/// End the run, if one is going.
pub(crate) fn stop(state: &AppState, reason: &str) -> bool {
    stop_with(state, reason, None)
}

fn stop_with(state: &AppState, reason: &str, error: Option<&str>) -> bool {
    let Some(run) = state.ssvep.update(Option::take) else {
        return false;
    };
    state.ssvep.queue_marker(
        format!(
            "{} run end: {} ({} selections, {reason})",
            tag(run.paradigm),
            run.layout.name,
            run.selections
        ),
        true,
    );
    tracing::info!(run = run.run_id, selections = run.selections, reason, "SSVEP run ended");
    broadcast_state(state, Some(reason), error);
    true
}

/// Pause (stimulus off, nothing selected) or resume a running run.
pub(crate) fn set_paused(state: &AppState, paused: bool) -> Result<(), String> {
    let changed = state.ssvep.update(|r| {
        let run = r.as_mut().ok_or("no SSVEP run is going")?;
        let (from, to) = if paused {
            (SsvepPhase::Running, SsvepPhase::Paused)
        } else {
            (SsvepPhase::Paused, SsvepPhase::Running)
        };
        match run.phase {
            SsvepPhase::Baseline => return Err("the baseline is still being recorded"),
            SsvepPhase::Calibration => return Err("the calibration is still running"),
            _ => {}
        }
        if run.phase != from {
            return Ok(None);
        }
        run.phase = to;
        Ok(Some(run.paradigm))
    })?;
    if let Some(paradigm) = changed {
        let what = if paused { "stimulus off" } else { "stimulus on" };
        state.ssvep.queue_marker(format!("{} {what}", tag(paradigm)), false);
        broadcast_state(state, Some(if paused { "paused" } else { "resumed" }), None);
    }
    Ok(())
}

/// Apply the selection of target `position` on the current page.
fn select(run: &mut SsvepRun, position: usize, margin: f64) -> Selection {
    let target = run.layout.pages[run.page].targets[position].clone();
    let page_before = run.page;
    let mut chat = None;
    let mut stop = false;
    match &target.action {
        SsvepAction::None => {}
        SsvepAction::Type { text } => run.text.push_str(text),
        SsvepAction::Backspace => {
            run.text.pop();
        }
        SsvepAction::Clear => run.text.clear(),
        SsvepAction::Send => {
            let text = std::mem::take(&mut run.text);
            if !text.trim().is_empty() {
                chat = Some(text);
            }
        }
        SsvepAction::Chat { text } => chat = Some(text.clone()),
        SsvepAction::Stop => stop = true,
    }
    if let Some(page) = target.goto.filter(|&p| p < run.layout.pages.len()) {
        run.page = page;
    }
    // A new page means new targets: what was in the window was for the old ones.
    if run.page != page_before {
        run.reset_seq += 1;
    }
    run.selections += 1;
    Selection {
        run_id: run.run_id,
        position,
        label: target.label,
        frequency: run.frequencies.get(position).copied(),
        lag: run.lags.get(position).copied(),
        action: target.action,
        page_before,
        page: run.page,
        text: run.text.clone(),
        chat,
        margin,
        stop,
    }
}

/// A detector update from the session. Broadcasts the scores and, on a
/// selection, applies it.
pub(crate) fn on_update(state: &AppState, device_kind: &str, device_id: Option<&str>, update: SsvepUpdate) {
    let ids = json!({ "device_kind": device_kind, "device_id": device_id });
    let Some((run_id, phase, targets, first)) = state.ssvep.peek(|r| {
        let run = r.as_mut()?;
        let first = run.device_kind.as_deref() != Some(device_kind) || run.device_id.as_deref() != device_id;
        run.device_kind = Some(device_kind.to_string());
        run.device_id = device_id.map(str::to_string);
        Some((run.run_id, run.phase, run.targets_on_page(), first))
    }) else {
        return;
    };
    if first {
        broadcast_state(state, None, None);
    }

    state.broadcast(
        "SsvepScores",
        json!({
            "run_id": run_id,
            "scores": update.scores,
            "leader": update.leader,
            "margin": update.margin,
            "dwell": update.dwell,
            "normalized": update.normalized,
            "baseline": update.baseline,
            "device_kind": ids["device_kind"],
            "device_id": ids["device_id"],
        }),
    );

    // Selections only count while the stimulus is on, and only for a target
    // the current page shows (a page may have fewer than the layout's most).
    let Some(position) = update.selected.filter(|&p| phase == SsvepPhase::Running && p < targets) else {
        return;
    };
    let Some(selection) = state.ssvep.update(|r| {
        let run = r.as_mut().filter(|run| run.run_id == run_id)?;
        Some(select(run, position, update.margin))
    }) else {
        return;
    };

    state.ssvep.queue_marker(selection.describe(), false);
    if let Some(text) = &selection.chat {
        state.ssvep.queue_marker(format!("SSVEP text: {text}"), true);
    }
    let mut payload = serde_json::to_value(&selection).unwrap_or_default();
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("device_kind".into(), ids["device_kind"].clone());
        obj.insert("device_id".into(), ids["device_id"].clone());
    }
    state.broadcast("SsvepSelect", payload);
    if selection.stop {
        stop(state, "selected");
    } else {
        broadcast_state(state, None, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skill_settings::ssvep::builtin_layouts;

    fn run(layout_id: &str) -> SsvepRun {
        let layout = builtin_layouts().into_iter().find(|l| l.id == layout_id).unwrap();
        let (frequencies, lags) = match layout.paradigm {
            Paradigm::Ssvep => (layout.frequencies_or(&SsvepConfig::default()).unwrap(), Vec::new()),
            Paradigm::Cvep => (Vec::new(), layout.lags_or(&CvepConfig::default()).unwrap()),
        };
        SsvepRun {
            run_id: 1,
            paradigm: layout.paradigm,
            waveform: Waveform::default_for(layout.paradigm),
            layout,
            frequencies,
            lags,
            code: None,
            bit_rate_hz: None,
            stimulus_t0_unix_ms: None,
            calibration_s: 0.0,
            calibration_started_unix_ms: None,
            template_reliability: None,
            page: 0,
            text: String::new(),
            phase: SsvepPhase::Running,
            started_unix_ms: 0,
            baseline_s: 6.0,
            selections: 0,
            channels: Vec::new(),
            coverage: None,
            normalized: true,
            device_kind: None,
            device_id: None,
            config: SsvepConfig::default(),
            cvep: CvepConfig::default(),
            template: None,
            template_key: "k".into(),
            reset_seq: 0,
        }
    }

    #[test]
    fn speller_types_corrects_and_sends() {
        let mut r = run("speller");
        // "HI": group G–L (1) → H (1); group G–L → I (2).
        for (pos, page) in [(1, 2), (1, 0), (1, 2), (2, 0)] {
            let s = select(&mut r, pos, 2.0);
            assert_eq!(s.page, page);
        }
        assert_eq!(r.text, "HI");
        // Space, then backspace it away.
        select(&mut r, 5, 2.0);
        select(&mut r, 0, 2.0);
        assert_eq!(r.text, "HI ");
        select(&mut r, 5, 2.0);
        select(&mut r, 1, 2.0);
        assert_eq!(r.text, "HI");
        // Back from a group page types nothing.
        select(&mut r, 3, 2.0);
        let s = select(&mut r, 6, 2.0);
        assert_eq!((s.page, r.text.as_str()), (0, "HI"));
        // Send hands the text over and empties it.
        let s = select(&mut r, 6, 2.0);
        assert_eq!(s.chat.as_deref(), Some("HI"));
        assert!(r.text.is_empty());
        assert_eq!(r.selections, 11);
    }

    #[test]
    fn page_turns_reset_the_detector_window() {
        let mut r = run("speller");
        select(&mut r, 0, 2.0);
        assert_eq!(r.reset_seq, 1);
        // Back turns the page again; Send stays on the home page: no reset.
        select(&mut r, 6, 2.0);
        assert_eq!(r.reset_seq, 2);
        select(&mut r, 6, 2.0);
        assert_eq!(r.reset_seq, 2);
    }

    #[test]
    fn sending_nothing_hands_nothing_over() {
        let mut r = run("speller");
        assert!(select(&mut r, 6, 2.0).chat.is_none());
    }

    #[test]
    fn plain_layouts_only_report() {
        let mut r = run("yes-no");
        let s = select(&mut r, 1, 2.0);
        assert_eq!((s.label.as_str(), s.frequency, s.page), ("No", Some(13.0), 0));
        assert_eq!(s.describe(), "SSVEP select: No (13 Hz)");
        assert!(s.chat.is_none() && !s.stop && r.text.is_empty());
        assert_eq!(r.reset_seq, 0);
    }

    #[test]
    fn cvep_speller_types_in_one_look_and_reports_lags() {
        let mut r = run("cvep-speller");
        for (pos, lag) in [(7, 14), (8, 16)] {
            let s = select(&mut r, pos, 0.2);
            assert_eq!((s.lag, s.frequency, s.page), (Some(lag), None, 0));
        }
        assert_eq!(r.text, "HI");
        assert_eq!(r.reset_seq, 0, "one page: nothing to reset");
        let s = select(&mut r, 30, 0.2);
        assert_eq!(s.chat.as_deref(), Some("HI"));
        assert_eq!(select(&mut r, 0, 0.2).describe(), "cVEP select: A (lag 0)");
    }

    /// A sine-shaped code runs slow enough to be drawn; a square one at
    /// the settings' rate.
    #[test]
    fn a_sine_code_is_slowed_to_be_drawn() {
        let settings = CvepConfig::default();
        assert_eq!(cvep_for(&settings, Waveform::Square).bit_rate_hz, settings.bit_rate_hz);
        assert_eq!(cvep_for(&settings, Waveform::Sine).bit_rate_hz, SINE_MAX_BIT_RATE_HZ);
        let slow = CvepConfig {
            bit_rate_hz: 10.0,
            ..settings
        };
        assert_eq!(cvep_for(&slow, Waveform::Sine).bit_rate_hz, 10.0, "already slow enough");
    }

    /// A sine-shaped code's template is not a square one's; a square key is
    /// as it was before there was a choice.
    #[test]
    fn the_waveform_is_part_of_a_templates_key() {
        let cvep = CvepConfig::default();
        let key = |w| template_key("muse", Some("a"), &["TP9".into()], 256.0, &cvep, w);
        assert_ne!(key(Waveform::Sine), key(Waveform::Square));
        assert!(!key(Waveform::Square).contains("sine"), "old keys still fit");
        assert_eq!(Waveform::default_for(Paradigm::Ssvep), Waveform::Sine);
        assert_eq!(Waveform::default_for(Paradigm::Cvep), Waveform::Square);
    }

    #[test]
    fn templates_are_saved_per_key_and_replaced() {
        let dir = tempfile::TempDir::new().unwrap();
        let state = AppState::new_for_tests("t".into(), dir.path().to_path_buf());
        let template = |reliability: f64| CvepTemplate {
            sample_rate: 256.0,
            bit_rate_hz: 60.0,
            code: CvepConfig::default().code,
            low_hz: 2.0,
            high_hz: 40.0,
            channels: vec!["O1".into(), "O2".into()],
            spatial_filter: vec![0.6, 0.8],
            response: vec![0.5, -0.5],
            reliability,
            cycles: 38,
        };
        let mut r = run("cvep-speller");
        let cvep = CvepConfig::default();
        let names = vec!["O1".to_string(), "O2".to_string()];
        r.template_key = template_key("openbci", Some("cap-1"), &names, 256.0, &cvep, Waveform::Square);
        save_template(&state, &r, &template(0.5)).unwrap();
        save_template(&state, &r, &template(0.9)).unwrap();
        assert_eq!(saved_template(&state, &r.template_key).unwrap().reliability, 0.9);
        assert_eq!(load_templates(&templates_path(&state)).templates.len(), 1);
        // Another headset, montage, rate or waveform has its own.
        for other in [
            template_key("openbci", Some("cap-2"), &names, 256.0, &cvep, Waveform::Square),
            template_key("openbci", Some("cap-1"), &names[..1], 256.0, &cvep, Waveform::Square),
            template_key("openbci", Some("cap-1"), &names, 250.0, &cvep, Waveform::Square),
            template_key("openbci", Some("cap-1"), &names, 256.0, &cvep, Waveform::Sine),
        ] {
            assert!(saved_template(&state, &other).is_none());
        }
    }
}
