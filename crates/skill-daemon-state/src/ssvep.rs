// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! Shared state of an SSVEP run, between the routes that start and steer it
//! and the session that runs the detector on its EEG.
//!
//! The session checks [`SsvepHub::generation`] on every EEG frame — one
//! atomic load — and only takes the lock when it moved, i.e. when a run
//! started or stopped, its phase changed or its page turned. Markers the run
//! wants recorded are queued here and written by the session, through the
//! same path as a device's markers.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use serde::Serialize;
use skill_eeg::cvep::{CvepConfig, CvepTemplate};
use skill_eeg::ssvep::{Coverage, SsvepConfig};
use skill_settings::ssvep::{Paradigm, SsvepLayout, Waveform};

/// Marker `source` of everything an SSVEP run records.
pub const SSVEP_MARKER_SOURCE: &str = "ssvep";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SsvepPhase {
    /// SSVEP, stimulus off: the resting baseline is being recorded.
    Baseline,
    /// cVEP: the user looks at the calibration target; the template is
    /// being learned.
    Calibration,
    /// Stimulus on: targets are detected and selected.
    Running,
    /// Stimulus off: nothing is selected until resumed.
    Paused,
}

/// One SSVEP run. Serialised as the run's status (`/v1/ssvep/status` and the
/// `SsvepState` event).
#[derive(Clone, Debug, Serialize)]
pub struct SsvepRun {
    pub run_id: u64,
    pub layout: SsvepLayout,
    pub paradigm: Paradigm,
    /// How the page draws the targets' brightness.
    pub waveform: Waveform,
    /// SSVEP: frequency (Hz) of target position `i` on every page.
    pub frequencies: Vec<f64>,
    /// cVEP: lag (bits) of target position `i` on every page.
    pub lags: Vec<usize>,
    /// cVEP: the code and its rate, for the page to draw.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<Vec<u8>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bit_rate_hz: Option<f64>,
    /// cVEP: when the page started drawing the code (Unix ms).
    pub stimulus_t0_unix_ms: Option<f64>,
    /// cVEP: calibration length (seconds; 0 when a saved template is used).
    pub calibration_s: f64,
    /// cVEP: when the calibration's clock started — the first stimulus start
    /// the page reported in the calibration phase (Unix ms).
    pub calibration_started_unix_ms: Option<f64>,
    /// cVEP: how repeatable the template's response is (0–1).
    pub template_reliability: Option<f64>,
    /// Page shown now (index into `layout.pages`).
    pub page: usize,
    /// What the run has typed so far.
    pub text: String,
    pub phase: SsvepPhase,
    pub started_unix_ms: u64,
    /// Length of the resting baseline (seconds).
    pub baseline_s: f64,
    pub selections: u64,
    // ── Filled in by the session running the detector ──
    /// Electrodes the detector reads.
    pub channels: Vec<String>,
    pub coverage: Option<Coverage>,
    /// Scores are relative to a resting baseline (false: it was too short,
    /// or there was no EEG while it was recorded).
    pub normalized: bool,
    pub device_kind: Option<String>,
    pub device_id: Option<String>,
    /// SSVEP detector configuration (frequencies = `frequencies`).
    #[serde(skip)]
    pub config: SsvepConfig,
    /// cVEP detector configuration.
    #[serde(skip)]
    pub cvep: CvepConfig,
    /// cVEP template to run with (saved, or just learned).
    #[serde(skip)]
    pub template: Option<CvepTemplate>,
    /// cVEP: what a template for this run's device, montage and code is
    /// saved under.
    #[serde(skip)]
    pub template_key: String,
    /// Bumped when the detector must drop its window (page turned, resumed).
    #[serde(skip)]
    pub reset_seq: u64,
}

impl SsvepRun {
    pub fn targets_on_page(&self) -> usize {
        self.layout.pages.get(self.page).map_or(0, |p| p.targets.len())
    }
}

/// A marker an SSVEP run wants recorded.
#[derive(Clone, Debug)]
pub struct SsvepMarker {
    pub timestamp_s: f64,
    pub text: String,
    /// Also make it a label. Run start/end and sent text are worth one;
    /// each speller selection is not (a sentence would be dozens).
    pub label: bool,
}

#[derive(Default)]
pub struct SsvepHub {
    generation: AtomicU64,
    run: Mutex<Option<SsvepRun>>,
    markers: Mutex<Vec<SsvepMarker>>,
    has_markers: AtomicBool,
    last_run_id: AtomicU64,
}

impl SsvepHub {
    /// Changes whenever the session's detector has to follow the run.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Change the run; the session's detector follows.
    pub fn update<R>(&self, f: impl FnOnce(&mut Option<SsvepRun>) -> R) -> R {
        let mut run = self.run.lock().unwrap_or_else(|e| e.into_inner());
        let out = f(&mut run);
        self.generation.fetch_add(1, Ordering::AcqRel);
        out
    }

    /// Look at or annotate the run without making the detector re-sync
    /// (the session filling in its channels, a status read).
    pub fn peek<R>(&self, f: impl FnOnce(&mut Option<SsvepRun>) -> R) -> R {
        let mut run = self.run.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut run)
    }

    pub fn snapshot(&self) -> Option<SsvepRun> {
        self.peek(|r| r.clone())
    }

    pub fn next_run_id(&self) -> u64 {
        self.last_run_id.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Queue a marker for the recording, stamped now.
    pub fn queue_marker(&self, text: impl Into<String>, label: bool) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();
        self.queue_marker_at(now, text, label);
    }

    /// Queue a marker for the recording, stamped `timestamp_s` (Unix seconds).
    pub fn queue_marker_at(&self, now: f64, text: impl Into<String>, label: bool) {
        let mut markers = self.markers.lock().unwrap_or_else(|e| e.into_inner());
        markers.push(SsvepMarker {
            timestamp_s: now,
            text: text.into(),
            label,
        });
        self.has_markers.store(true, Ordering::Release);
    }

    /// Markers queued since the last call, oldest first. Lock-free when
    /// there are none, so it can run on every frame.
    pub fn take_markers(&self) -> Vec<SsvepMarker> {
        if !self.has_markers.swap(false, Ordering::AcqRel) {
            return Vec::new();
        }
        std::mem::take(&mut *self.markers.lock().unwrap_or_else(|e| e.into_inner()))
    }
}
