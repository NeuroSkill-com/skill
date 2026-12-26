// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, version 3 only.
//! SSVEP detection — which flickering target the user is looking at.
//!
//! A target flickering at `f` Hz drives a steady-state visual evoked
//! potential at `f` and its harmonics over the visual cortex. The detector
//! uses filter-bank canonical correlation analysis (FBCCA, Chen et al. 2015),
//! which needs no calibration:
//!
//! 1. keep the last `window_s` seconds of the occipital/parietal channels;
//! 2. every `step_s` seconds, band-pass the window into `sub_bands` bands;
//! 3. in each band, take the largest canonical correlation between the
//!    channels and sin/cos references at each target's harmonics;
//! 4. score each target as `Σ_k (k^-1.25 + 0.25) · ρ_k²`.
//!
//! The sin/cos pair covers any phase, so the stimulus does not have to be
//! synchronised with the recording.
//!
//! Raw scores are biased: resting alpha alone lifts the targets near 10 Hz,
//! and each head and montage favours some frequencies. A few seconds of rest
//! with the stimulus off ([`SsvepDetector::begin_baseline`] /
//! [`SsvepDetector::end_baseline`]) give each target's resting score, and
//! from then on every score is divided by it. This is not calibration in the
//! TRCA sense: nothing is trained, the user just looks at the screen.
//!
//! A target is *selected* once it has led by `min_margin` for `dwell`
//! updates in a row; a refractory period follows so one look does not
//! select twice.
//!
//! Electrodes are resolved by name (10-20 system). Without any occipital or
//! parietal electrode every channel is used and [`SsvepDetector::coverage`]
//! says so: SSVEP is weak away from the visual cortex (e.g. on a Muse).

use std::collections::VecDeque;

pub use crate::vep::Coverage;
use crate::vep::{pick_channels, BandPass, SelectionGate};

// ── Configuration ─────────────────────────────────────────────────────────────

/// Default target frequencies (Hz): the 8–15 Hz range evokes the strongest
/// response.
pub const DEFAULT_FREQUENCIES: [f64; 8] = [8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 15.0];

/// Upper edge of the filter bank (Hz), also capped at 0.45 × sample rate.
const FILTER_BANK_TOP_HZ: f64 = 88.0;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SsvepConfig {
    /// Target frequencies (Hz), one per target.
    pub frequencies: Vec<f64>,
    /// Harmonics per reference (fundamental included).
    pub harmonics: usize,
    /// Analysis window (seconds).
    pub window_s: f64,
    /// Time between updates (seconds).
    pub step_s: f64,
    /// Filter-bank sub-bands.
    pub sub_bands: usize,
    /// Consecutive leading updates needed to select a target.
    pub dwell: usize,
    /// Leader's score must be at least this multiple of the runner-up's.
    pub min_margin: f64,
    /// Seconds after a selection during which nothing is selected.
    pub refractory_s: f64,
}

impl Default for SsvepConfig {
    fn default() -> Self {
        Self {
            frequencies: DEFAULT_FREQUENCIES.to_vec(),
            harmonics: 3,
            window_s: 2.0,
            step_s: 0.25,
            sub_bands: 5,
            dwell: 3,
            // Tuned with `threshold_sweep` on synthetic EEG with alpha: about
            // one false selection per 6 min of rest, no wrong selections.
            min_margin: 1.6,
            refractory_s: 1.0,
        }
    }
}

impl SsvepConfig {
    /// Check the configuration against a sample rate.
    pub fn validate(&self, sample_rate: f64) -> Result<(), String> {
        if !(sample_rate.is_finite() && sample_rate > 0.0) {
            return Err(format!("invalid sample rate {sample_rate}"));
        }
        if self.frequencies.len() < 2 {
            return Err("SSVEP needs at least 2 target frequencies".into());
        }
        let nyquist = sample_rate / 2.0;
        for &f in &self.frequencies {
            if !(f.is_finite() && f > 0.0) {
                return Err(format!("invalid target frequency {f}"));
            }
            if f >= 0.45 * sample_rate {
                return Err(format!("{f} Hz is too close to the {nyquist} Hz Nyquist limit"));
            }
        }
        for (i, &a) in self.frequencies.iter().enumerate() {
            for &b in &self.frequencies[i + 1..] {
                if (a - b).abs() < 0.2 {
                    return Err(format!("target frequencies {a} and {b} Hz are too close to tell apart"));
                }
            }
        }
        if self.harmonics == 0 || self.harmonics > 6 {
            return Err("harmonics must be 1–6".into());
        }
        if self.sub_bands == 0 || self.sub_bands > 10 {
            return Err("sub_bands must be 1–10".into());
        }
        if !(0.5..=10.0).contains(&self.window_s) {
            return Err("window_s must be 0.5–10 s".into());
        }
        if !(self.step_s > 0.0 && self.step_s <= self.window_s) {
            return Err("step_s must be > 0 and ≤ window_s".into());
        }
        if self.dwell == 0 {
            return Err("dwell must be at least 1".into());
        }
        if !(self.min_margin.is_finite() && self.min_margin >= 1.0) {
            return Err("min_margin must be ≥ 1".into());
        }
        if !(self.refractory_s.is_finite() && self.refractory_s >= 0.0) {
            return Err("refractory_s must be ≥ 0".into());
        }
        Ok(())
    }
}

// ── Outputs ───────────────────────────────────────────────────────────────────

/// One detector update, every `step_s` seconds once the window is full.
#[derive(Clone, Debug, serde::Serialize)]
pub struct SsvepUpdate {
    /// FBCCA score per target, in configuration order: relative to the
    /// resting baseline (1 = resting level) once there is one, raw before.
    pub scores: Vec<f64>,
    /// Whether `scores` are relative to a resting baseline.
    pub normalized: bool,
    /// The update fell in a baseline recording: nothing is selected.
    pub baseline: bool,
    /// Target with the highest score.
    pub leader: usize,
    /// Leader's score over the runner-up's (≥ 1).
    pub margin: f64,
    /// Consecutive updates the current leader has led by `min_margin`.
    pub dwell: usize,
    /// Set when this update selects a target.
    pub selected: Option<usize>,
}

// ── Detector ──────────────────────────────────────────────────────────────────

pub struct SsvepDetector {
    config: SsvepConfig,
    sr: f64,
    /// Window length in samples.
    window: usize,
    /// Update every this many samples.
    step: usize,
    /// Device channel indices the detector reads, best electrode first.
    candidates: Vec<usize>,
    coverage: Coverage,
    /// Per-candidate quality exclusion (true = bad contact, skip).
    excluded: Vec<bool>,
    /// Per-candidate sample ring buffers.
    buffers: Vec<VecDeque<f64>>,
    /// Filter bank: one band-pass per sub-band.
    bank: Vec<BandPass>,
    /// Orthonormal reference basis per target, `window` rows each.
    references: Vec<Vec<Vec<f64>>>,
    since_update: usize,
    gate: SelectionGate,
    /// Resting score per target, once recorded.
    resting: Option<Vec<f64>>,
    /// Baseline being recorded: running score sums and update count.
    collecting: Option<(Vec<f64>, usize)>,
}

impl SsvepDetector {
    /// Build a detector for a device with `channel_names` at `sample_rate`.
    pub fn new(sample_rate: f64, channel_names: &[&str], config: SsvepConfig) -> Result<Self, String> {
        config.validate(sample_rate)?;
        if channel_names.is_empty() {
            return Err("the device has no EEG channels".into());
        }

        let (candidates, coverage) = pick_channels(channel_names);
        let window = (config.window_s * sample_rate).round() as usize;
        let step = ((config.step_s * sample_rate).round() as usize).max(1);

        let top = FILTER_BANK_TOP_HZ.min(0.45 * sample_rate);
        let bank: Vec<BandPass> = (1..=config.sub_bands)
            .map(|k| 8.0 * k as f64 - 2.0)
            .take_while(|&low| low < top - 4.0)
            .map(|low| BandPass::new(low, top, sample_rate))
            .collect();

        // Harmonics at or above 0.45 × sample rate add nothing but aliasing.
        let references = config
            .frequencies
            .iter()
            .map(|&f| {
                let mut cols = Vec::new();
                for h in 1..=config.harmonics {
                    let fh = f * h as f64;
                    if h > 1 && fh >= top {
                        break;
                    }
                    let w = 2.0 * std::f64::consts::PI * fh / sample_rate;
                    cols.push((0..window).map(|i| (w * i as f64).sin()).collect::<Vec<_>>());
                    cols.push((0..window).map(|i| (w * i as f64).cos()).collect::<Vec<_>>());
                }
                orthonormal_basis(cols)
            })
            .collect();

        Ok(Self {
            buffers: vec![VecDeque::with_capacity(window + 1); candidates.len()],
            excluded: vec![false; candidates.len()],
            candidates,
            coverage,
            config,
            sr: sample_rate,
            window,
            step,
            bank,
            references,
            since_update: 0,
            gate: SelectionGate::default(),
            resting: None,
            collecting: None,
        })
    }

    pub fn config(&self) -> &SsvepConfig {
        &self.config
    }

    pub fn coverage(&self) -> Coverage {
        self.coverage
    }

    /// Device channel indices the detector reads.
    pub fn channels(&self) -> &[usize] {
        &self.candidates
    }

    /// Exclude channels with bad contact. `mask` is per *device* channel
    /// (true = bad). If every candidate is bad they are all used anyway:
    /// a noisy answer beats none.
    pub fn set_excluded(&mut self, mask: &[bool]) {
        for (i, &ch) in self.candidates.iter().enumerate() {
            self.excluded[i] = mask.get(ch).copied().unwrap_or(false);
        }
    }

    /// Start recording the resting baseline (stimulus off). Updates keep
    /// coming but select nothing until [`Self::end_baseline`].
    pub fn begin_baseline(&mut self) {
        self.collecting = Some((vec![0.0; self.references.len()], 0));
        self.gate.reset();
    }

    /// Finish the baseline. Returns false (and keeps the previous baseline,
    /// if any) when no update fell inside it, i.e. it was shorter than the
    /// window.
    pub fn end_baseline(&mut self) -> bool {
        match self.collecting.take() {
            Some((sums, n)) if n > 0 => {
                // A target that scored zero at rest would divide by zero.
                let floor = sums.iter().copied().fold(0.0, f64::max) / n as f64 * 1e-3;
                self.resting = Some(sums.iter().map(|s| (s / n as f64).max(floor).max(1e-12)).collect());
                true
            }
            _ => false,
        }
    }

    /// Whether scores are relative to a resting baseline.
    pub fn has_baseline(&self) -> bool {
        self.resting.is_some()
    }

    /// Forget everything buffered (e.g. when the stimulus layout changes).
    pub fn reset(&mut self) {
        for b in &mut self.buffers {
            b.clear();
        }
        self.since_update = 0;
        self.gate = SelectionGate::default();
    }

    /// Push one frame (one sample per device channel). Returns an update
    /// every `step_s` seconds once a full window is buffered.
    pub fn push_frame(&mut self, frame: &[f64]) -> Option<SsvepUpdate> {
        for (i, &ch) in self.candidates.iter().enumerate() {
            let buf = &mut self.buffers[i];
            // A dropped sample (NaN) holds the previous value.
            let v = frame.get(ch).copied().filter(|v| v.is_finite());
            let v = v.unwrap_or_else(|| buf.back().copied().unwrap_or(0.0));
            if buf.len() == self.window {
                buf.pop_front();
            }
            buf.push_back(v);
        }
        self.gate.tick();
        self.since_update += 1;
        if self.since_update < self.step || self.buffers.first().is_none_or(|b| b.len() < self.window) {
            return None;
        }
        self.since_update = 0;
        Some(self.update())
    }

    fn update(&mut self) -> SsvepUpdate {
        let mut scores = self.scores();
        if let Some((sums, n)) = &mut self.collecting {
            sums.iter_mut().zip(&scores).for_each(|(sum, s)| *sum += s);
            *n += 1;
        } else if let Some(resting) = &self.resting {
            scores.iter_mut().zip(resting).for_each(|(s, r)| *s /= r);
        }

        let (leader, margin) = leader_by_ratio(&scores);
        let baseline = self.collecting.is_some();
        let (dwell, selected) = self.gate.decide(
            leader,
            margin >= self.config.min_margin && !baseline,
            self.config.dwell,
            (self.config.refractory_s * self.sr).round() as usize,
        );

        SsvepUpdate {
            scores,
            normalized: self.resting.is_some() && !baseline,
            baseline,
            leader,
            margin,
            dwell,
            selected,
        }
    }

    /// FBCCA score per target over the current window.
    fn scores(&self) -> Vec<f64> {
        let mut used: Vec<&VecDeque<f64>> = self
            .buffers
            .iter()
            .zip(&self.excluded)
            .filter(|(_, &bad)| !bad)
            .map(|(b, _)| b)
            .collect();
        if used.is_empty() {
            used = self.buffers.iter().collect();
        }

        let mut scores = vec![0.0; self.references.len()];
        for (k, band) in self.bank.iter().enumerate() {
            let weight = ((k + 1) as f64).powf(-1.25) + 0.25;
            let x = orthonormal_basis(used.iter().map(|b| band.filtfilt(b.iter().copied())).collect());
            for (score, refs) in scores.iter_mut().zip(&self.references) {
                let rho = max_canonical_correlation(&x, refs);
                *score += weight * rho * rho;
            }
        }
        scores
    }
}

/// Leader and its score over the runner-up's (≥ 1; ∞ when only it scores).
fn leader_by_ratio(scores: &[f64]) -> (usize, f64) {
    let mut order: Vec<usize> = (0..scores.len()).collect();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    let (leader, runner_up) = (order[0], order[1]);
    let margin = if scores[runner_up] > 0.0 {
        scores[leader] / scores[runner_up]
    } else if scores[leader] > 0.0 {
        f64::INFINITY
    } else {
        1.0
    };
    (leader, margin)
}

// ── CCA ───────────────────────────────────────────────────────────────────────

/// Orthonormal basis of the centred columns' span (modified Gram–Schmidt,
/// two passes). Columns that are flat or a combination of earlier ones are
/// dropped, so a dead or duplicated electrode cannot produce NaN.
fn orthonormal_basis(cols: Vec<Vec<f64>>) -> Vec<Vec<f64>> {
    let mut basis: Vec<Vec<f64>> = Vec::with_capacity(cols.len());
    for mut c in cols {
        let n = c.len().max(1) as f64;
        let mean = c.iter().sum::<f64>() / n;
        c.iter_mut().for_each(|v| *v -= mean);
        let norm0 = dot(&c, &c).sqrt();
        if norm0 < 1e-12 {
            continue;
        }
        for _ in 0..2 {
            for q in &basis {
                let p = dot(&c, q);
                c.iter_mut().zip(q).for_each(|(v, qv)| *v -= p * qv);
            }
        }
        let norm = dot(&c, &c).sqrt();
        if norm < 1e-8 * norm0 {
            continue;
        }
        c.iter_mut().for_each(|v| *v /= norm);
        basis.push(c);
    }
    basis
}

/// Largest canonical correlation between two subspaces given orthonormal
/// bases: the largest singular value of `Qxᵀ Qy`.
fn max_canonical_correlation(qx: &[Vec<f64>], qy: &[Vec<f64>]) -> f64 {
    if qx.is_empty() || qy.is_empty() {
        return 0.0;
    }
    // M = Qxᵀ Qy (p × q); σ_max² = λ_max(Mᵀ M), a q × q symmetric matrix.
    let m: Vec<Vec<f64>> = qx.iter().map(|x| qy.iter().map(|y| dot(x, y)).collect()).collect();
    let q = qy.len();
    let mut g = vec![vec![0.0; q]; q];
    for i in 0..q {
        for j in i..q {
            let v: f64 = m.iter().map(|row| row[i] * row[j]).sum();
            g[i][j] = v;
            g[j][i] = v;
        }
    }
    largest_eigenvalue(g).max(0.0).sqrt().min(1.0)
}

/// Largest eigenvalue of a small symmetric matrix (cyclic Jacobi).
fn largest_eigenvalue(mut a: Vec<Vec<f64>>) -> f64 {
    let n = a.len();
    for _ in 0..50 {
        let off: f64 = (0..n)
            .flat_map(|i| (0..n).filter(move |&j| j != i).map(move |j| (i, j)))
            .map(|(i, j)| a[i][j] * a[i][j])
            .sum();
        if off < 1e-22 {
            break;
        }
        for p in 0..n {
            for r in p + 1..n {
                if a[p][r].abs() < 1e-300 {
                    continue;
                }
                let theta = (a[r][r] - a[p][p]) / (2.0 * a[p][r]);
                let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
                let t = if theta == 0.0 { 1.0 } else { t };
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                for row in a.iter_mut() {
                    let (x, y) = (row[p], row[r]);
                    row[p] = c * x - s * y;
                    row[r] = s * x + c * y;
                }
                let (lo, hi) = a.split_at_mut(r);
                for (apk, ark) in lo[p].iter_mut().zip(hi[0].iter_mut()) {
                    let (x, y) = (*apk, *ark);
                    *apk = c * x - s * y;
                    *ark = s * x + c * y;
                }
            }
        }
    }
    (0..n).map(|i| a[i][i]).fold(f64::NEG_INFINITY, f64::max)
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic Gaussian noise (xorshift + Box–Muller).
    struct Noise(u64);

    impl Noise {
        fn uniform(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            ((self.0 >> 11) as f64 + 0.5) / (1u64 << 53) as f64
        }
        fn gauss(&mut self) -> f64 {
            let (u, v) = (self.uniform(), self.uniform());
            (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
        }
    }

    const OCCIPITAL: [&str; 8] = ["Fz", "Cz", "Pz", "PO3", "POz", "PO4", "O1", "O2"];
    const SR: f64 = 256.0;
    /// White-noise level of every synthetic recording (µV).
    const NOISE_UV: f64 = 8.0;

    /// Synthetic recording: a DC offset, mains hum, resting alpha and white
    /// noise on every channel, plus an SSVEP at `freq` (fundamental and two
    /// weaker harmonics, per-channel phase) on the occipital ones.
    fn recording(names: &[&str], sr: f64, secs: f64, freq: Option<f64>, amp_uv: f64, seed: u64) -> Vec<Vec<f64>> {
        let mut rng = Noise(seed.max(1));
        let tau = 2.0 * std::f64::consts::PI;
        // Alpha: a noise-driven resonator at 10 Hz, ~2 Hz wide, per channel.
        let r = (-std::f64::consts::PI * 2.0 / sr).exp();
        let (a1, a2) = (2.0 * r * (tau * 10.0 / sr).cos(), -r * r);
        let drive = 8.0 * (1.0 - r * r).sqrt() * (1.0 - r).sqrt();
        let mut alpha = vec![(0.0f64, 0.0f64); names.len()];
        (0..(secs * sr) as usize)
            .map(|i| {
                let t = i as f64 / sr;
                names
                    .iter()
                    .enumerate()
                    .map(|(c, name)| {
                        let (y1, y2) = alpha[c];
                        let y = a1 * y1 + a2 * y2 + drive * rng.gauss();
                        alpha[c] = (y, y1);
                        let mut v = 4200.0 + y + 3.0 * (tau * 50.0 * t).sin() + NOISE_UV * rng.gauss();
                        if let (Some(f), true) = (freq, name.starts_with('O') || name.starts_with("PO")) {
                            for h in 1..=3 {
                                let phase = 0.4 * c as f64 + h as f64;
                                v += amp_uv / h as f64 * (tau * f * h as f64 * t + phase).sin();
                            }
                        }
                        v
                    })
                    .collect()
            })
            .collect()
    }

    fn run(det: &mut SsvepDetector, frames: &[Vec<f64>]) -> Vec<SsvepUpdate> {
        frames.iter().filter_map(|f| det.push_frame(f)).collect()
    }

    /// A detector with a 6 s resting baseline (the device's noise, no SSVEP).
    fn baselined_with(names: &[&str], sr: f64, config: SsvepConfig, seed: u64) -> SsvepDetector {
        let mut det = SsvepDetector::new(sr, names, config).unwrap();
        det.begin_baseline();
        let ups = run(&mut det, &recording(names, sr, 6.0, None, 0.0, seed));
        assert!(!ups.is_empty() && ups.iter().all(|u| u.baseline && u.selected.is_none()));
        assert!(det.end_baseline());
        det
    }

    fn baselined(names: &[&str], seed: u64) -> SsvepDetector {
        baselined_with(names, SR, SsvepConfig::default(), seed)
    }

    #[test]
    fn identifies_every_default_frequency() {
        for (i, &f) in DEFAULT_FREQUENCIES.iter().enumerate() {
            let mut det = baselined(&OCCIPITAL, 40 + i as u64);
            let ups = run(&mut det, &recording(&OCCIPITAL, SR, 8.0, Some(f), 3.0, 7 + i as u64));
            assert!(ups.iter().all(|u| u.normalized));
            let picks: Vec<usize> = ups.iter().filter_map(|u| u.selected).collect();
            assert!(!picks.is_empty(), "{f} Hz never selected");
            assert!(picks.iter().all(|&s| s == i), "{f} Hz: selected {picks:?}");
        }
    }

    #[test]
    fn works_at_low_sample_rate() {
        let names = ["O1", "Oz", "O2"];
        let mut det = baselined_with(&names, 128.0, SsvepConfig::default(), 2);
        let ups = run(&mut det, &recording(&names, 128.0, 8.0, Some(12.0), 3.0, 3));
        let picks: Vec<usize> = ups.iter().filter_map(|u| u.selected).collect();
        assert!(!picks.is_empty() && picks.iter().all(|&s| s == 4), "{picks:?}");
    }

    #[test]
    fn rest_rarely_selects() {
        let mut det = baselined(&OCCIPITAL, 1);
        let ups = run(&mut det, &recording(&OCCIPITAL, SR, 120.0, None, 0.0, 11));
        let selections = ups.iter().filter(|u| u.selected.is_some()).count();
        // Two minutes of rest with alpha: the odd stray selection is
        // tolerable, a stream of them is not.
        assert!(selections <= 2, "{selections} false selections in 120 s of rest");
    }

    #[test]
    fn baseline_removes_the_alpha_bias() {
        // Without a baseline, resting alpha alone puts 10 Hz in the lead.
        let mut raw = SsvepDetector::new(SR, &OCCIPITAL, SsvepConfig::default()).unwrap();
        let rest = recording(&OCCIPITAL, SR, 30.0, None, 0.0, 21);
        let ups = run(&mut raw, &rest);
        let near_alpha = ups.iter().filter(|u| (1..=3).contains(&u.leader)).count();
        assert!(near_alpha * 2 > ups.len(), "alpha led {near_alpha}/{}", ups.len());
        assert!(ups.iter().all(|u| !u.normalized));

        // With one, rest scores sit around 1 for every target.
        let mut det = baselined(&OCCIPITAL, 22);
        let ups = run(&mut det, &rest);
        let n = ups.len() as f64;
        for t in 0..DEFAULT_FREQUENCIES.len() {
            let mean = ups.iter().map(|u| u.scores[t]).sum::<f64>() / n;
            assert!((0.6..1.6).contains(&mean), "target {t} rests at {mean:.2}");
        }
    }

    #[test]
    fn baseline_shorter_than_the_window_is_refused() {
        let mut det = SsvepDetector::new(SR, &OCCIPITAL, SsvepConfig::default()).unwrap();
        det.begin_baseline();
        run(&mut det, &recording(&OCCIPITAL, SR, 1.0, None, 0.0, 5));
        assert!(!det.end_baseline());
        assert!(!det.has_baseline());
    }

    #[test]
    fn selection_waits_for_dwell_then_refractory() {
        let config = SsvepConfig {
            dwell: 4,
            refractory_s: 2.0,
            ..SsvepConfig::default()
        };
        let mut det = baselined_with(&OCCIPITAL, SR, config, 6);
        let ups = run(&mut det, &recording(&OCCIPITAL, SR, 12.0, Some(13.0), 6.0, 5));
        let picks: Vec<usize> = ups
            .iter()
            .enumerate()
            .filter(|(_, u)| u.selected.is_some())
            .map(|(i, _)| i)
            .collect();
        assert!(picks.len() >= 2, "{picks:?}");
        for &p in &picks {
            assert!(ups[p].dwell >= 4, "update {p}: dwell {}", ups[p].dwell);
            assert!(ups[..p].iter().rev().take(3).all(|u| u.leader == 5), "update {p}");
        }
        // 2 s refractory = 8 updates at 0.25 s.
        for w in picks.windows(2) {
            assert!(w[1] - w[0] >= 8, "selections {} and {} too close", w[0], w[1]);
        }
    }

    #[test]
    fn picks_visual_electrodes() {
        let det = SsvepDetector::new(SR, &OCCIPITAL, SsvepConfig::default()).unwrap();
        assert_eq!(det.coverage(), Coverage::Occipital);
        // O1, O2, POz, PO3, PO4, Pz, in VISUAL_ELECTRODES order.
        assert_eq!(det.channels(), &[6, 7, 4, 3, 5, 2]);

        let det = SsvepDetector::new(SR, &["Fz", "P3", "P4"], SsvepConfig::default()).unwrap();
        assert_eq!(det.coverage(), Coverage::Parietal);
        assert_eq!(det.channels(), &[1, 2]);
    }

    #[test]
    fn muse_falls_back_to_all_channels() {
        let det = SsvepDetector::new(SR, &["TP9", "AF7", "AF8", "TP10"], SsvepConfig::default()).unwrap();
        assert_eq!(det.coverage(), Coverage::None);
        assert_eq!(det.channels(), &[0, 1, 2, 3]);
    }

    #[test]
    fn excluded_channels_are_ignored() {
        let names = ["O1", "Oz", "O2", "PO3"];
        let mut det = baselined(&names, 8);
        // Oz goes bad after the baseline; excluded, it changes nothing.
        det.set_excluded(&[false, true, false, false]);
        let mut frames = recording(&names, SR, 8.0, Some(9.0), 3.0, 9);
        let mut rng = Noise(99);
        for f in &mut frames {
            f[1] = 500.0 * rng.gauss();
        }
        let picks: Vec<usize> = run(&mut det, &frames).iter().filter_map(|u| u.selected).collect();
        assert!(!picks.is_empty() && picks.iter().all(|&s| s == 1), "{picks:?}");
    }

    #[test]
    fn dead_bridged_and_nan_channels_do_not_poison_scores() {
        let names = ["O1", "Oz", "O2", "PO3"];
        let mut det = SsvepDetector::new(SR, &names, SsvepConfig::default()).unwrap();
        let mut frames = recording(&names, SR, 4.0, Some(13.0), 6.0, 4);
        for (i, f) in frames.iter_mut().enumerate() {
            f[1] = 0.0; // dead electrode
            f[2] = f[0]; // bridged to O1
            if i % 50 == 0 {
                f[3] = f64::NAN; // dropped sample
            }
        }
        let ups = run(&mut det, &frames);
        let last = ups.last().unwrap();
        assert!(last.scores.iter().all(|s| s.is_finite()), "{:?}", last.scores);
        assert_eq!(last.leader, 5);
    }

    #[test]
    fn reset_waits_for_a_new_window_and_keeps_the_baseline() {
        let mut det = baselined(&OCCIPITAL, 12);
        let frames = recording(&OCCIPITAL, SR, 3.0, Some(8.0), 3.0, 2);
        assert!(!run(&mut det, &frames).is_empty());
        det.reset();
        assert!(run(&mut det, &frames[..500]).is_empty());
        assert!(det.has_baseline());
    }

    #[test]
    fn rejects_bad_configs() {
        let bad = |c: SsvepConfig| SsvepDetector::new(SR, &OCCIPITAL, c).is_err();
        assert!(bad(SsvepConfig {
            frequencies: vec![10.0],
            ..Default::default()
        }));
        assert!(bad(SsvepConfig {
            frequencies: vec![10.0, 10.1],
            ..Default::default()
        }));
        assert!(bad(SsvepConfig {
            frequencies: vec![10.0, 120.0],
            ..Default::default()
        }));
        assert!(bad(SsvepConfig {
            min_margin: 0.5,
            ..Default::default()
        }));
        assert!(SsvepDetector::new(SR, &[], SsvepConfig::default()).is_err());
    }

    #[test]
    fn cca_of_identical_and_orthogonal_subspaces() {
        let tau = 2.0 * std::f64::consts::PI;
        let wave = |f: f64, cos: bool| -> Vec<f64> {
            (0..512)
                .map(|i| {
                    let x = tau * f * i as f64 / SR;
                    if cos {
                        x.cos()
                    } else {
                        x.sin()
                    }
                })
                .collect()
        };
        let mixed: Vec<f64> = wave(10.0, false)
            .iter()
            .zip(wave(10.0, true))
            .map(|(a, b)| 0.3 * a - 2.0 * b)
            .collect();
        let refs = orthonormal_basis(vec![wave(10.0, false), wave(10.0, true)]);
        assert!((max_canonical_correlation(&orthonormal_basis(vec![mixed]), &refs) - 1.0).abs() < 1e-9);
        assert!(max_canonical_correlation(&orthonormal_basis(vec![wave(20.0, false)]), &refs) < 1e-6);
    }

    /// Not a check: how `min_margin` × `dwell` trade false selections at rest
    /// against accuracy and speed (`--release -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn threshold_sweep() {
        for margin in [1.3, 1.4, 1.5, 1.6, 1.8] {
            for dwell in [2, 3, 4] {
                let config = SsvepConfig {
                    min_margin: margin,
                    dwell,
                    ..SsvepConfig::default()
                };
                let make = |seed| baselined_with(&OCCIPITAL, SR, config.clone(), seed);
                let mut false_pos = 0;
                for seed in 0..3 {
                    let ups = run(
                        &mut make(500 + seed),
                        &recording(&OCCIPITAL, SR, 120.0, None, 0.0, 900 + seed),
                    );
                    false_pos += ups.iter().filter(|u| u.selected.is_some()).count();
                }
                for amp in [2.0, 3.0] {
                    let (mut right, mut wrong, mut first_s, mut found) = (0, 0, 0.0, 0);
                    for (i, &f) in DEFAULT_FREQUENCIES.iter().enumerate() {
                        for rep in 0..3u64 {
                            let mut det = make(40 + i as u64 * 7 + rep);
                            let frames = recording(&OCCIPITAL, SR, 10.0, Some(f), amp, 3 + i as u64 * 13 + rep);
                            let ups = run(&mut det, &frames);
                            for s in ups.iter().filter_map(|u| u.selected) {
                                if s == i {
                                    right += 1;
                                } else {
                                    wrong += 1;
                                }
                            }
                            if let Some(k) = ups.iter().position(|u| u.selected == Some(i)) {
                                first_s += det.config.window_s + det.config.step_s * k as f64;
                                found += 1;
                            }
                        }
                    }
                    println!(
                        "margin {margin} dwell {dwell} amp {amp}: rest {:.2} false/min | accuracy {:.2} | first selection {:.1} s, {found}/24 runs",
                        false_pos as f64 / 6.0,
                        right as f64 / (right + wrong).max(1) as f64,
                        first_s / found.max(1) as f64,
                    );
                }
            }
        }
    }
}
