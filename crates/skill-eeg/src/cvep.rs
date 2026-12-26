// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, version 3 only.
//! cVEP detection — code-modulated visual evoked potentials.
//!
//! Every target flashes the same binary code (a 63-bit m-sequence, one bit
//! per 1/60 s: a 1.05 s cycle), each circularly shifted by its own *lag*.
//! The visual cortex answers every flash, so the EEG carries the code as
//! shifted by the target the user looks at; an m-sequence correlates with its
//! own shifts hardly at all, so the shift says which target it is.
//!
//! The answer to the code is personal, so it is learned once
//! ([`CvepDetector::begin_calibration`] / [`CvepDetector::finish_calibration`]):
//! the user looks at the unshifted code (lag 0) for a few dozen cycles; the
//! average response per point of the cycle is the *template*, and a spatial
//! filter that maximises its signal-to-noise ratio across electrodes is
//! learned with it. After that, every `step_s`:
//!
//! 1. the last `window_cycles` cycles of filtered EEG are projected through
//!    the spatial filter;
//! 2. each target's expected signal is the template shifted by its lag;
//! 3. its score is the correlation of the two.
//!
//! A target is selected once it has led the runner-up by `min_gap` (in
//! correlation) for `dwell` updates in a row, then a refractory period.
//!
//! **Timing.** Unlike SSVEP, phase is the signal: the detector needs the
//! wall-clock time the stimulus code started ([`CvepDetector::set_stimulus`])
//! and EEG timestamps in the same clock. A *constant* delay (display, Bluetooth)
//! is learned into the template; *changes* in it of more than about a third
//! of a lag (~10 ms at the default 2-bit lags) cost accuracy.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

pub use crate::vep::Coverage;
use crate::vep::{pick_channels, SelectionGate, StreamingBandPass};

/// A detector update. Same shape as SSVEP's: `scores` are correlations
/// (−1…1), `margin` is the leader's lead over the runner-up in correlation,
/// `normalized` says a template is in use and `baseline` that the update fell
/// in a calibration (nothing is selected then).
pub type CvepUpdate = crate::ssvep::SsvepUpdate;

// ── Code ──────────────────────────────────────────────────────────────────────

/// Maximal-length sequence of `2^degree − 1` bits (degree 5–8), from a
/// linear-feedback shift register on a primitive polynomial.
pub fn m_sequence(degree: u32) -> Vec<u8> {
    // a[i+n] = XOR of a[i+n-t] over taps t (x^n + Σ x^(n-t) + 1 primitive).
    let taps: &[usize] = match degree {
        5 => &[3],
        6 => &[1],
        7 => &[1],
        8 => &[2, 3, 4],
        _ => panic!("m_sequence: degree {degree} not supported (5–8)"),
    };
    let n = degree as usize;
    let len = (1usize << n) - 1;
    let mut a = vec![0u8; len + n];
    a[0] = 1;
    for i in 0..len {
        let mut bit = a[i];
        for &t in taps {
            bit ^= a[i + n - t];
        }
        a[i + n] = bit;
    }
    a.truncate(len);
    a
}

/// `n` lags spread evenly over a code of `len` bits.
pub fn spread_lags(n: usize, len: usize) -> Vec<usize> {
    (0..n).map(|i| i * len / n.max(1)).collect()
}

// ── Configuration ─────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CvepConfig {
    /// The code, one 0/1 per bit.
    pub code: Vec<u8>,
    /// Bits per second (one per frame on a 60 Hz display).
    pub bit_rate_hz: f64,
    /// Analysis window, in code cycles.
    pub window_cycles: f64,
    /// Time between updates (seconds).
    pub step_s: f64,
    /// Band-pass before anything else (Hz).
    pub low_hz: f64,
    pub high_hz: f64,
    /// Consecutive clear leads needed to select.
    pub dwell: usize,
    /// Leader's correlation must exceed the runner-up's by this much.
    pub min_gap: f64,
    /// Seconds after a selection during which nothing is selected.
    pub refractory_s: f64,
    /// Calibration must cover at least this many code cycles.
    pub min_calibration_cycles: usize,
}

impl Default for CvepConfig {
    fn default() -> Self {
        Self {
            code: m_sequence(6),
            bit_rate_hz: 60.0,
            window_cycles: 2.0,
            step_s: 0.25,
            low_hz: 2.0,
            high_hz: 40.0,
            dwell: 3,
            // Tuned with `threshold_and_timing_sweep`: no false selections in
            // 2 min of rest at either response strength, ~2.7 s per selection.
            min_gap: 0.1,
            refractory_s: 1.0,
            min_calibration_cycles: 10,
        }
    }
}

impl CvepConfig {
    pub fn cycle_s(&self) -> f64 {
        self.code.len() as f64 / self.bit_rate_hz
    }

    pub fn validate(&self, sample_rate: f64, lags: &[usize]) -> Result<(), String> {
        if !(sample_rate.is_finite() && sample_rate > 0.0) {
            return Err(format!("invalid sample rate {sample_rate}"));
        }
        if self.code.len() < 15 || self.code.iter().any(|&b| b > 1) {
            return Err("the code must be at least 15 bits of 0/1".into());
        }
        if !self.code.contains(&0) || !self.code.contains(&1) {
            return Err("the code must contain both 0 and 1".into());
        }
        if !(self.bit_rate_hz.is_finite() && self.bit_rate_hz > 0.0 && self.bit_rate_hz <= 240.0) {
            return Err("bit_rate_hz must be 0–240".into());
        }
        if !(self.low_hz > 0.0 && self.low_hz < self.high_hz && self.high_hz < 0.5 * sample_rate) {
            return Err(format!(
                "band {}–{} Hz does not fit a {sample_rate} Hz signal",
                self.low_hz, self.high_hz
            ));
        }
        if !(0.5..=6.0).contains(&self.window_cycles) {
            return Err("window_cycles must be 0.5–6".into());
        }
        if !(self.step_s > 0.0 && self.step_s <= self.window_cycles * self.cycle_s()) {
            return Err("step_s must be > 0 and within the window".into());
        }
        if self.dwell == 0 {
            return Err("dwell must be at least 1".into());
        }
        if !(self.min_gap.is_finite() && self.min_gap >= 0.0) {
            return Err("min_gap must be ≥ 0".into());
        }
        if !(self.refractory_s.is_finite() && self.refractory_s >= 0.0) {
            return Err("refractory_s must be ≥ 0".into());
        }
        if self.min_calibration_cycles < 2 {
            return Err("min_calibration_cycles must be at least 2".into());
        }
        if lags.len() < 2 {
            return Err("cVEP needs at least 2 targets".into());
        }
        let n = self.code.len();
        for (i, &a) in lags.iter().enumerate() {
            if a >= n {
                return Err(format!("lag {a} is not within the {n}-bit code"));
            }
            if lags[..i].contains(&a) {
                return Err(format!("lag {a} is used twice"));
            }
        }
        Ok(())
    }
}

// ── Template ──────────────────────────────────────────────────────────────────

/// What calibration learned: one user's answer to the code on one montage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CvepTemplate {
    pub sample_rate: f64,
    pub bit_rate_hz: f64,
    pub code: Vec<u8>,
    pub low_hz: f64,
    pub high_hz: f64,
    /// Electrodes, in the order of `spatial_filter`.
    pub channels: Vec<String>,
    /// Weight per electrode.
    pub spatial_filter: Vec<f64>,
    /// Filtered response over one cycle, `bins` points, zero mean, unit norm.
    pub response: Vec<f64>,
    /// Correlation of the responses learned from odd and even cycles, floored
    /// at 0: how repeatable the answer is (< 0.3: poor contact or the user
    /// looked away).
    pub reliability: f64,
    pub cycles: usize,
}

impl CvepTemplate {
    fn fits(&self, sr: f64, config: &CvepConfig, channels: &[String]) -> Result<(), String> {
        if (self.sample_rate - sr).abs() > 1e-6 {
            return Err(format!(
                "template is for {} Hz, the device streams {sr} Hz",
                self.sample_rate
            ));
        }
        if (self.bit_rate_hz - config.bit_rate_hz).abs() > 1e-9 || self.code != config.code {
            return Err("template is for another code".into());
        }
        if (self.low_hz - config.low_hz).abs() > 1e-9 || (self.high_hz - config.high_hz).abs() > 1e-9 {
            return Err("template is for another band".into());
        }
        if self.channels != channels {
            return Err("template is for other electrodes".into());
        }
        if self.spatial_filter.len() != channels.len() || self.response.is_empty() {
            return Err("template is malformed".into());
        }
        Ok(())
    }
}

// ── Detector ──────────────────────────────────────────────────────────────────

/// Samples recorded during a calibration: phase bin, cycle number, values.
#[derive(Default)]
struct Calibration {
    samples: Vec<(usize, i64, Vec<f64>)>,
}

pub struct CvepDetector {
    config: CvepConfig,
    sr: f64,
    lags: Vec<usize>,
    candidates: Vec<usize>,
    names: Vec<String>,
    coverage: Coverage,
    excluded: Vec<bool>,
    filters: Vec<StreamingBandPass>,
    /// Filtered samples (per candidate) and their timestamps, since the
    /// stimulus started, at most one window.
    buffers: Vec<VecDeque<f64>>,
    times: VecDeque<f64>,
    window: usize,
    step: usize,
    bins: usize,
    since_update: usize,
    gate: SelectionGate,
    /// When the stimulus code started (Unix seconds).
    t0: Option<f64>,
    template: Option<CvepTemplate>,
    calibration: Option<Calibration>,
}

impl CvepDetector {
    /// `lags[i]`: target `i`'s shift of the code, in bits.
    pub fn new(sample_rate: f64, channel_names: &[&str], config: CvepConfig, lags: Vec<usize>) -> Result<Self, String> {
        config.validate(sample_rate, &lags)?;
        if channel_names.is_empty() {
            return Err("the device has no EEG channels".into());
        }
        let (candidates, coverage) = pick_channels(channel_names);
        let names = candidates
            .iter()
            .map(|&i| channel_names[i].trim().to_string())
            .collect();
        let window = (config.window_cycles * config.cycle_s() * sample_rate).round() as usize;
        let step = ((config.step_s * sample_rate).round() as usize).max(1);
        let bins = (config.cycle_s() * sample_rate).round().max(2.0) as usize;
        let filter = StreamingBandPass::new(config.low_hz, config.high_hz.min(0.45 * sample_rate), sample_rate);
        Ok(Self {
            filters: vec![filter; candidates.len()],
            buffers: vec![VecDeque::with_capacity(window + 1); candidates.len()],
            excluded: vec![false; candidates.len()],
            times: VecDeque::with_capacity(window + 1),
            candidates,
            names,
            coverage,
            config,
            sr: sample_rate,
            lags,
            window,
            step,
            bins,
            since_update: 0,
            gate: SelectionGate::default(),
            t0: None,
            template: None,
            calibration: None,
        })
    }

    pub fn config(&self) -> &CvepConfig {
        &self.config
    }

    pub fn coverage(&self) -> Coverage {
        self.coverage
    }

    /// Device channel indices the detector reads.
    pub fn channels(&self) -> &[usize] {
        &self.candidates
    }

    /// Names of the electrodes the detector reads (a template's key).
    pub fn channel_names(&self) -> &[String] {
        &self.names
    }

    pub fn template(&self) -> Option<&CvepTemplate> {
        self.template.as_ref()
    }

    /// Use a template learned earlier. Refused when it was learned for
    /// another code, sample rate, band or set of electrodes.
    pub fn set_template(&mut self, template: CvepTemplate) -> Result<(), String> {
        template.fits(self.sr, &self.config, &self.names)?;
        self.template = Some(template);
        Ok(())
    }

    /// Exclude channels with bad contact (`mask` per device channel).
    pub fn set_excluded(&mut self, mask: &[bool]) {
        for (i, &ch) in self.candidates.iter().enumerate() {
            self.excluded[i] = mask.get(ch).copied().unwrap_or(false);
        }
    }

    /// The stimulus code started at `t0` (Unix seconds). The window starts
    /// over: what it held was for the previous stimulus, if any.
    pub fn set_stimulus(&mut self, t0: f64) {
        self.t0 = Some(t0);
        self.clear_window();
    }

    /// Forget the window (e.g. the stimulus stopped).
    pub fn reset(&mut self) {
        self.t0 = None;
        self.clear_window();
    }

    fn clear_window(&mut self) {
        for b in &mut self.buffers {
            b.clear();
        }
        self.times.clear();
        self.since_update = 0;
        self.gate = SelectionGate::default();
    }

    /// Start a calibration: the user looks at the unshifted code (lag 0).
    pub fn begin_calibration(&mut self) {
        self.calibration = Some(Calibration::default());
        self.gate.reset();
    }

    pub fn is_calibrating(&self) -> bool {
        self.calibration.is_some()
    }

    /// Code cycles recorded by the calibration so far.
    pub fn calibration_cycles(&self) -> usize {
        self.calibration.as_ref().map_or(0, |c| {
            let mut cycles: Vec<i64> = c.samples.iter().map(|s| s.1).collect();
            cycles.dedup();
            cycles.len()
        })
    }

    /// Learn the template from the calibration and use it.
    pub fn finish_calibration(&mut self) -> Result<CvepTemplate, String> {
        let cal = self.calibration.take().ok_or("no calibration is running")?;
        let template = learn_template(&cal, self.bins, self.names.len())
            .map_err(|e| format!("calibration failed: {e}"))
            .and_then(|(spatial_filter, response, reliability, cycles)| {
                if cycles < self.config.min_calibration_cycles {
                    return Err(format!(
                        "calibration covered {cycles} code cycles, {} are needed",
                        self.config.min_calibration_cycles
                    ));
                }
                Ok(CvepTemplate {
                    sample_rate: self.sr,
                    bit_rate_hz: self.config.bit_rate_hz,
                    code: self.config.code.clone(),
                    low_hz: self.config.low_hz,
                    high_hz: self.config.high_hz,
                    channels: self.names.clone(),
                    spatial_filter,
                    response,
                    reliability,
                    cycles,
                })
            })?;
        self.template = Some(template.clone());
        self.clear_window();
        Ok(template)
    }

    /// Phase bin of time `t` (seconds), the code delayed by `lag_s`.
    fn bin(&self, t: f64, t0: f64, lag_s: f64) -> usize {
        let cycle = self.config.cycle_s();
        let phase = (t - t0 - lag_s).rem_euclid(cycle) / cycle;
        ((phase * self.bins as f64) as usize).min(self.bins - 1)
    }

    /// Push one frame (one sample per device channel) stamped `ts` (Unix
    /// seconds). Returns an update every `step_s` once a template is in use,
    /// the stimulus has started and a full window is buffered.
    pub fn push_frame(&mut self, frame: &[f64], ts: f64) -> Option<CvepUpdate> {
        self.gate.tick();
        let mut values = Vec::with_capacity(self.candidates.len());
        for (i, &ch) in self.candidates.iter().enumerate() {
            let raw = frame.get(ch).copied().filter(|v| v.is_finite());
            // A dropped sample (NaN) holds the previous value.
            let raw = raw.unwrap_or_else(|| self.buffers[i].back().copied().unwrap_or(0.0));
            values.push(self.filters[i].step(raw));
        }
        let t0 = self.t0?;
        if ts < t0 {
            return None;
        }

        if self.calibration.is_some() {
            let cycle = ((ts - t0) / self.config.cycle_s()).floor() as i64;
            let bin = self.bin(ts, t0, 0.0);
            if let Some(cal) = &mut self.calibration {
                cal.samples.push((bin, cycle, values));
            }
            return None;
        }

        for (b, v) in self.buffers.iter_mut().zip(values) {
            if b.len() == self.window {
                b.pop_front();
            }
            b.push_back(v);
        }
        if self.times.len() == self.window {
            self.times.pop_front();
        }
        self.times.push_back(ts);

        self.since_update += 1;
        if self.since_update < self.step || self.times.len() < self.window {
            return None;
        }
        self.since_update = 0;
        let template = self.template.as_ref()?;
        let scores = self.scores(template, t0);
        let mut order: Vec<usize> = (0..scores.len()).collect();
        order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
        let (leader, margin) = (order[0], scores[order[0]] - scores[order[1]]);
        let (dwell, selected) = self.gate.decide(
            leader,
            margin >= self.config.min_gap,
            self.config.dwell,
            (self.config.refractory_s * self.sr).round() as usize,
        );
        Some(CvepUpdate {
            scores,
            normalized: true,
            baseline: false,
            leader,
            margin,
            dwell,
            selected,
        })
    }

    /// Correlation of the spatially filtered window with each target's
    /// shifted template.
    fn scores(&self, template: &CvepTemplate, t0: f64) -> Vec<f64> {
        let n = self.times.len();
        let mut y = vec![0.0; n];
        for (c, buf) in self.buffers.iter().enumerate() {
            if self.excluded[c] {
                continue;
            }
            let w = template.spatial_filter[c];
            for (yi, v) in y.iter_mut().zip(buf) {
                *yi += w * v;
            }
        }
        center(&mut y);
        let yy = dot(&y, &y).sqrt().max(1e-12);
        let bit_s = 1.0 / self.config.bit_rate_hz;
        self.lags
            .iter()
            .map(|&lag| {
                let mut z: Vec<f64> = self
                    .times
                    .iter()
                    .map(|&t| template.response[self.bin(t, t0, lag as f64 * bit_s)])
                    .collect();
                center(&mut z);
                dot(&y, &z) / (yy * dot(&z, &z).sqrt().max(1e-12))
            })
            .collect()
    }
}

/// Spatial filter, response, reliability and cycle count from a calibration.
fn learn_template(cal: &Calibration, bins: usize, channels: usize) -> Result<(Vec<f64>, Vec<f64>, f64, usize), String> {
    if cal.samples.is_empty() {
        return Err("no EEG arrived during the calibration".into());
    }
    let mut cycles: Vec<i64> = cal.samples.iter().map(|s| s.1).collect();
    cycles.dedup();
    let n_cycles = cycles.len();

    // Average response per bin, overall and from odd / even cycles.
    let mean_of = |keep: &dyn Fn(i64) -> bool| -> Option<Vec<Vec<f64>>> {
        let mut sum = vec![vec![0.0; channels]; bins];
        let mut count = vec![0usize; bins];
        for (bin, cycle, v) in &cal.samples {
            if keep(*cycle) {
                count[*bin] += 1;
                sum[*bin].iter_mut().zip(v).for_each(|(s, x)| *s += x);
            }
        }
        if count.contains(&0) {
            return None;
        }
        Some(
            sum.into_iter()
                .zip(count)
                .map(|(s, c)| s.into_iter().map(|x| x / c as f64).collect())
                .collect(),
        )
    };
    let mean = mean_of(&|_| true).ok_or("the calibration did not cover a whole code cycle")?;

    let filter = if channels == 1 {
        vec![1.0]
    } else {
        // Signal: covariance of the mean response over the cycle. Noise:
        // covariance of what is left once it is taken away.
        let grand: Vec<f64> = (0..channels)
            .map(|c| mean.iter().map(|b| b[c]).sum::<f64>() / bins as f64)
            .collect();
        let mut signal = vec![vec![0.0; channels]; channels];
        for b in &mean {
            for i in 0..channels {
                for j in 0..channels {
                    signal[i][j] += (b[i] - grand[i]) * (b[j] - grand[j]) / bins as f64;
                }
            }
        }
        let mut noise = vec![vec![0.0; channels]; channels];
        for (bin, _, v) in &cal.samples {
            for i in 0..channels {
                let ri = v[i] - mean[*bin][i];
                for j in 0..channels {
                    noise[i][j] += ri * (v[j] - mean[*bin][j]) / cal.samples.len() as f64;
                }
            }
        }
        max_snr_filter(&signal, &noise).ok_or("the electrodes carry no usable signal")?
    };

    let project = |m: &[Vec<f64>]| -> Vec<f64> {
        let mut r: Vec<f64> = m.iter().map(|b| dot(b, &filter)).collect();
        center(&mut r);
        r
    };
    let mut response = project(&mean);
    let norm = dot(&response, &response).sqrt();
    // NaN fails too.
    if norm.is_nan() || norm <= 1e-12 {
        return Err("the response is flat".into());
    }
    response.iter_mut().for_each(|v| *v /= norm);

    let reliability = match (mean_of(&|c| c % 2 == 0), mean_of(&|c| c % 2 != 0)) {
        (Some(even), Some(odd)) => {
            let (a, b) = (project(&even), project(&odd));
            dot(&a, &b) / (dot(&a, &a).sqrt() * dot(&b, &b).sqrt()).max(1e-12)
        }
        _ => 0.0,
    }
    // A correlation; below zero is no more repeatable than zero.
    .max(0.0);
    Ok((filter, response, reliability, n_cycles))
}

/// `w` maximising `wᵀSw / wᵀNw`: whiten by the noise's Cholesky factor,
/// take the top eigenvector, map back. A small ridge keeps a dead or bridged
/// electrode from making the noise singular.
fn max_snr_filter(signal: &[Vec<f64>], noise: &[Vec<f64>]) -> Option<Vec<f64>> {
    let n = noise.len();
    let trace: f64 = (0..n).map(|i| noise[i][i]).sum();
    let mut reg = noise.to_vec();
    for (i, row) in reg.iter_mut().enumerate() {
        row[i] += 1e-6 * trace.max(1e-12) / n as f64;
    }
    let l = cholesky(&reg)?;
    // M = L⁻¹ S L⁻ᵀ = L⁻¹ (L⁻¹ S)ᵀ, S symmetric.
    let x: Vec<Vec<f64>> = transpose(&(0..n).map(|j| forward(&l, &column(signal, j))).collect::<Vec<_>>());
    let xt = transpose(&x);
    let mut m: Vec<Vec<f64>> = transpose(&(0..n).map(|j| forward(&l, &xt[j])).collect::<Vec<_>>());
    for i in 0..n {
        for j in 0..i {
            let v = 0.5 * (m[i][j] + m[j][i]);
            m[i][j] = v;
            m[j][i] = v;
        }
    }
    let (values, vectors) = symmetric_eigen(m);
    let top = (0..n).max_by(|&a, &b| values[a].total_cmp(&values[b]))?;
    let v: Vec<f64> = vectors.iter().map(|row| row[top]).collect();
    let mut w = backward(&l, &v);
    let norm = dot(&w, &w).sqrt();
    if !(norm > 0.0 && norm.is_finite()) {
        return None;
    }
    w.iter_mut().for_each(|x| *x /= norm);
    Some(w)
}

// ── Small dense linear algebra ────────────────────────────────────────────────

fn cholesky(a: &[Vec<f64>]) -> Option<Vec<Vec<f64>>> {
    let n = a.len();
    let mut l = vec![vec![0.0; n]; n];
    for i in 0..n {
        for j in 0..=i {
            let s: f64 = (0..j).map(|k| l[i][k] * l[j][k]).sum();
            if i == j {
                let d = a[i][i] - s;
                if d.is_nan() || d <= 0.0 {
                    return None;
                }
                l[i][j] = d.sqrt();
            } else {
                l[i][j] = (a[i][j] - s) / l[j][j];
            }
        }
    }
    Some(l)
}

/// Solve `L x = b`, `L` lower triangular.
fn forward(l: &[Vec<f64>], b: &[f64]) -> Vec<f64> {
    let mut x = vec![0.0; b.len()];
    for i in 0..b.len() {
        let s: f64 = (0..i).map(|k| l[i][k] * x[k]).sum();
        x[i] = (b[i] - s) / l[i][i];
    }
    x
}

/// Solve `Lᵀ x = b`, `L` lower triangular.
fn backward(l: &[Vec<f64>], b: &[f64]) -> Vec<f64> {
    let n = b.len();
    let mut x = vec![0.0; n];
    for i in (0..n).rev() {
        let s: f64 = (i + 1..n).map(|k| l[k][i] * x[k]).sum();
        x[i] = (b[i] - s) / l[i][i];
    }
    x
}

fn column(m: &[Vec<f64>], j: usize) -> Vec<f64> {
    m.iter().map(|row| row[j]).collect()
}

fn transpose(m: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let cols = m.first().map_or(0, Vec::len);
    (0..cols).map(|j| column(m, j)).collect()
}

/// Eigenvalues and eigenvectors (columns) of a small symmetric matrix
/// (cyclic Jacobi).
fn symmetric_eigen(mut a: Vec<Vec<f64>>) -> (Vec<f64>, Vec<Vec<f64>>) {
    let n = a.len();
    let mut v: Vec<Vec<f64>> = (0..n)
        .map(|i| (0..n).map(|j| f64::from(u8::from(i == j))).collect())
        .collect();
    for _ in 0..100 {
        let off: f64 = (0..n)
            .flat_map(|i| (0..n).filter(move |&j| j != i).map(move |j| (i, j)))
            .map(|(i, j)| a[i][j] * a[i][j])
            .sum();
        if off < 1e-24 {
            break;
        }
        for p in 0..n {
            for r in p + 1..n {
                if a[p][r].abs() < 1e-300 {
                    continue;
                }
                let theta = (a[r][r] - a[p][p]) / (2.0 * a[p][r]);
                let t = if theta == 0.0 {
                    1.0
                } else {
                    theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt())
                };
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                for row in a.iter_mut() {
                    let (x, y) = (row[p], row[r]);
                    row[p] = c * x - s * y;
                    row[r] = s * x + c * y;
                }
                let (lo, hi) = a.split_at_mut(r);
                for (x, y) in lo[p].iter_mut().zip(hi[0].iter_mut()) {
                    let (xv, yv) = (*x, *y);
                    *x = c * xv - s * yv;
                    *y = s * xv + c * yv;
                }
                for row in v.iter_mut() {
                    let (x, y) = (row[p], row[r]);
                    row[p] = c * x - s * y;
                    row[r] = s * x + c * y;
                }
            }
        }
    }
    ((0..n).map(|i| a[i][i]).collect(), v)
}

fn center(x: &mut [f64]) {
    let mean = x.iter().sum::<f64>() / x.len().max(1) as f64;
    x.iter_mut().for_each(|v| *v -= mean);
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
            (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()
        }
    }

    const NAMES: [&str; 8] = ["Fz", "Cz", "Pz", "PO3", "POz", "PO4", "O1", "O2"];
    const SR: f64 = 256.0;
    /// When every synthetic stimulus starts (Unix seconds).
    const T0: f64 = 1_760_000_000.0;

    /// A synthetic session: the visual cortex's answer to the code shifted by
    /// `lag` (a biphasic ~70/140 ms evoked response to every flash, arriving
    /// `latency_s` late), on the occipital channels mostly; resting alpha,
    /// noise common to all channels and white noise on every one.
    struct Scene {
        latency_s: f64,
        amp_uv: f64,
        noise_uv: f64,
    }

    impl Scene {
        fn record(&self, secs: f64, lag: Option<usize>, seed: u64) -> Vec<(Vec<f64>, f64)> {
            let code = m_sequence(6);
            let n = code.len() as i64;
            let tau = std::f64::consts::TAU;
            let kernel: Vec<f64> = (0..(0.35 * SR) as usize)
                .map(|j| {
                    let t = j as f64 / SR;
                    let g = |peak: f64| (t / peak).powi(3) * (3.0 * (1.0 - t / peak)).exp();
                    g(0.07) - 0.6 * g(0.14)
                })
                .collect();
            let stimulus = |t: f64| -> f64 {
                let Some(lag) = lag else { return 0.0 };
                if t < 0.0 {
                    return 0.0;
                }
                let bit = ((t * 60.0).floor() as i64 - lag as i64).rem_euclid(n) as usize;
                2.0 * f64::from(code[bit]) - 1.0
            };
            let mut rng = Noise(seed.max(1));
            let r = (-std::f64::consts::PI * 2.0 / SR).exp();
            let (a1, a2) = (2.0 * r * (tau * 10.0 / SR).cos(), -r * r);
            let drive = 8.0 * (1.0 - r * r).sqrt() * (1.0 - r).sqrt();
            let mut alpha = (0.0f64, 0.0f64);
            (0..(secs * SR) as usize)
                .map(|i| {
                    let t = i as f64 / SR;
                    let evoked: f64 = kernel
                        .iter()
                        .enumerate()
                        .map(|(j, h)| h * stimulus(t - self.latency_s - j as f64 / SR))
                        .sum::<f64>()
                        * self.amp_uv
                        / 4.0;
                    let y = a1 * alpha.0 + a2 * alpha.1 + drive * rng.gauss();
                    alpha = (y, alpha.0);
                    let common = 4.0 * rng.gauss();
                    let frame = NAMES
                        .iter()
                        .enumerate()
                        .map(|(c, name)| {
                            let gain = if name.starts_with('O') || name.starts_with("PO") {
                                1.0 - 0.1 * c as f64 / 8.0
                            } else {
                                0.15
                            };
                            4200.0 + gain * evoked + y + common + self.noise_uv * rng.gauss()
                        })
                        .collect();
                    (frame, T0 + t)
                })
                .collect()
        }
    }

    const SCENE: Scene = Scene {
        latency_s: 0.05,
        amp_uv: 5.0,
        noise_uv: 8.0,
    };

    fn lags31() -> Vec<usize> {
        (0..31).map(|i| 2 * i).collect()
    }

    fn calibrated(
        config: CvepConfig,
        lags: Vec<usize>,
        scene: &Scene,
        secs: f64,
        seed: u64,
    ) -> (CvepDetector, CvepTemplate) {
        let mut det = CvepDetector::new(SR, &NAMES, config, lags).unwrap();
        det.set_stimulus(T0);
        det.begin_calibration();
        for (f, ts) in scene.record(secs, Some(0), seed) {
            assert!(det.push_frame(&f, ts).is_none());
        }
        let template = det.finish_calibration().unwrap();
        (det, template)
    }

    fn run(det: &mut CvepDetector, frames: &[(Vec<f64>, f64)]) -> Vec<CvepUpdate> {
        frames.iter().filter_map(|(f, ts)| det.push_frame(f, *ts)).collect()
    }

    #[test]
    fn m_sequences_are_maximal_and_balanced() {
        for degree in 5..=8 {
            let code = m_sequence(degree);
            let n = code.len();
            assert_eq!(n, (1 << degree) - 1);
            assert_eq!(code.iter().filter(|&&b| b == 1).count(), 1 << (degree - 1));
            // ±1 circular autocorrelation is n at shift 0 and −1 elsewhere.
            let pm: Vec<i64> = code.iter().map(|&b| 2 * i64::from(b) - 1).collect();
            for shift in 0..n {
                let ac: i64 = (0..n).map(|i| pm[i] * pm[(i + shift) % n]).sum();
                assert_eq!(
                    ac,
                    if shift == 0 { n as i64 } else { -1 },
                    "degree {degree} shift {shift}"
                );
            }
        }
    }

    #[test]
    fn calibration_learns_a_repeatable_template() {
        let (det, t) = calibrated(CvepConfig::default(), lags31(), &SCENE, 40.0, 3);
        assert!(t.cycles >= 37, "{} cycles", t.cycles);
        assert!(t.reliability > 0.6, "reliability {}", t.reliability);
        assert_eq!(t.channels, det.channel_names());
        // The filter leans on the visual electrodes.
        let visual: f64 = t
            .spatial_filter
            .iter()
            .zip(&t.channels)
            .filter(|(_, n)| n.starts_with('O'))
            .map(|(w, _)| w.abs())
            .sum();
        assert!(visual > 0.3, "{:?}", t.spatial_filter);
    }

    #[test]
    fn identifies_targets_across_the_code() {
        let (mut det, _) = calibrated(CvepConfig::default(), lags31(), &SCENE, 40.0, 3);
        for (k, &lag) in lags31().iter().enumerate().step_by(5) {
            det.set_stimulus(T0);
            let ups = run(&mut det, &SCENE.record(6.0, Some(lag), 100 + k as u64));
            let picks: Vec<usize> = ups.iter().filter_map(|u| u.selected).collect();
            assert!(!picks.is_empty(), "target {k} never selected");
            assert!(picks.iter().all(|&p| p == k), "target {k}: selected {picks:?}");
        }
    }

    #[test]
    fn a_saved_template_works_in_a_new_detector() {
        let (_, t) = calibrated(CvepConfig::default(), lags31(), &SCENE, 40.0, 4);
        let json = serde_json::to_string(&t).unwrap();
        let mut det = CvepDetector::new(SR, &NAMES, CvepConfig::default(), lags31()).unwrap();
        det.set_template(serde_json::from_str(&json).unwrap()).unwrap();
        det.set_stimulus(T0);
        let ups = run(&mut det, &SCENE.record(6.0, Some(20), 7));
        assert!(ups.iter().any(|u| u.selected == Some(10)));
    }

    #[test]
    fn templates_for_other_setups_are_refused() {
        let (_, t) = calibrated(CvepConfig::default(), lags31(), &SCENE, 40.0, 5);
        let mut other = CvepDetector::new(SR, &["O1", "O2"], CvepConfig::default(), lags31()).unwrap();
        assert!(other.set_template(t.clone()).is_err());
        let mut slower = CvepDetector::new(128.0, &NAMES, CvepConfig::default(), lags31()).unwrap();
        assert!(slower.set_template(t).is_err());
    }

    #[test]
    fn nothing_without_stimulus_or_template() {
        let mut det = CvepDetector::new(SR, &NAMES, CvepConfig::default(), lags31()).unwrap();
        let frames = SCENE.record(4.0, Some(0), 6);
        assert!(run(&mut det, &frames).is_empty(), "no stimulus time");
        det.set_stimulus(T0);
        assert!(run(&mut det, &frames).is_empty(), "no template");
    }

    #[test]
    fn rest_rarely_selects() {
        let (mut det, _) = calibrated(CvepConfig::default(), lags31(), &SCENE, 40.0, 8);
        det.set_stimulus(T0);
        let ups = run(&mut det, &SCENE.record(120.0, None, 9));
        let n = ups.iter().filter(|u| u.selected.is_some()).count();
        assert!(n <= 2, "{n} false selections in 120 s without looking");
    }

    #[test]
    fn short_calibration_is_refused() {
        let mut det = CvepDetector::new(SR, &NAMES, CvepConfig::default(), lags31()).unwrap();
        det.set_stimulus(T0);
        det.begin_calibration();
        for (f, ts) in SCENE.record(5.0, Some(0), 2) {
            det.push_frame(&f, ts);
        }
        assert!(det.finish_calibration().is_err());
        assert!(det.template().is_none());
    }

    #[test]
    fn rejects_bad_configs() {
        let new = |c: CvepConfig, lags: Vec<usize>| CvepDetector::new(SR, &NAMES, c, lags).is_err();
        assert!(new(CvepConfig::default(), vec![0]));
        assert!(new(CvepConfig::default(), vec![0, 0]));
        assert!(new(CvepConfig::default(), vec![0, 63]));
        assert!(new(
            CvepConfig {
                code: vec![1; 63],
                ..Default::default()
            },
            vec![0, 4]
        ));
        assert!(new(
            CvepConfig {
                high_hz: 200.0,
                ..Default::default()
            },
            vec![0, 4]
        ));
    }

    #[test]
    fn eigen_and_cholesky_agree_with_hand_results() {
        let (vals, vecs) = symmetric_eigen(vec![vec![2.0, 1.0], vec![1.0, 2.0]]);
        let top = if vals[0] > vals[1] { 0 } else { 1 };
        assert!((vals[top] - 3.0).abs() < 1e-12);
        assert!((vecs[0][top].abs() - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-9);
        let l = cholesky(&[vec![4.0, 2.0], vec![2.0, 3.0]]).unwrap();
        assert!((l[0][0] - 2.0).abs() < 1e-12 && (l[1][0] - 1.0).abs() < 1e-12);
        assert!((l[1][1] - 2f64.sqrt()).abs() < 1e-12);
    }

    /// Not a check: accuracy, false selections and speed against the gap
    /// threshold and window, and tolerance to the stimulus clock drifting
    /// from calibration (`--release -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn threshold_and_timing_sweep() {
        let lags = lags31();
        for (amp_uv, window_cycles) in [(5.0, 1.0), (5.0, 2.0), (2.5, 1.0), (2.5, 2.0)] {
            let scene = Scene { amp_uv, ..SCENE };
            for min_gap in [0.04, 0.06, 0.08, 0.1, 0.14] {
                let config = CvepConfig {
                    window_cycles,
                    min_gap,
                    ..CvepConfig::default()
                };
                let (mut det, _) = calibrated(config, lags.clone(), &scene, 40.0, 3);
                det.set_stimulus(T0);
                let rest = run(&mut det, &scene.record(120.0, None, 11));
                let false_pos = rest.iter().filter(|u| u.selected.is_some()).count();
                let (mut right, mut wrong, mut first, mut found) = (0, 0, 0.0, 0);
                for (k, &lag) in lags.iter().enumerate() {
                    det.set_stimulus(T0);
                    let ups = run(&mut det, &scene.record(6.0, Some(lag), 200 + k as u64));
                    for s in ups.iter().filter_map(|u| u.selected) {
                        if s == k {
                            right += 1;
                        } else {
                            wrong += 1;
                        }
                    }
                    if let Some(i) = ups.iter().position(|u| u.selected == Some(k)) {
                        first += window_cycles * det.config.cycle_s() + det.config.step_s * i as f64;
                        found += 1;
                    }
                }
                println!(
                    "amp {amp_uv} window {window_cycles} gap {min_gap}: rest {:.2} false/min | accuracy {:.2} | first selection {:.1} s, {found}/31",
                    false_pos as f64 / 2.0,
                    right as f64 / (right + wrong).max(1) as f64,
                    first / found.max(1) as f64
                );
            }
        }
        let (mut det, _) = calibrated(CvepConfig::default(), lags.clone(), &SCENE, 40.0, 3);
        for drift_ms in [0.0, 5.0, 10.0, 15.0, 20.0, 30.0] {
            let (mut right, mut wrong) = (0, 0);
            for (k, &lag) in lags.iter().enumerate() {
                // The stimulus really started `drift` later than reported.
                let drifted = Scene {
                    latency_s: SCENE.latency_s + drift_ms / 1000.0,
                    ..SCENE
                };
                det.set_stimulus(T0);
                for s in run(&mut det, &drifted.record(6.0, Some(lag), 300 + k as u64))
                    .iter()
                    .filter_map(|u| u.selected)
                {
                    if s == k {
                        right += 1;
                    } else {
                        wrong += 1;
                    }
                }
            }
            println!("timing drift {drift_ms:>4} ms: {right} right, {wrong} wrong");
        }
    }
}
