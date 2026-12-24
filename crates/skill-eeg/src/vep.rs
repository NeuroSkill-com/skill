// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, version 3 only.
//! What the visual-evoked-potential detectors share: electrode choice over
//! the visual cortex, a zero-phase band-pass, and the rule that turns a
//! stream of leaders into selections. See [`crate::ssvep`] and
//! [`crate::cvep`].

/// How well the device's electrodes cover the visual cortex.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Coverage {
    /// At least one occipital (O*, PO*, Iz) electrode.
    Occipital,
    /// Parietal electrodes only (P*): usable, weaker.
    Parietal,
    /// No visual-cortex electrode: every channel is used, expect poor accuracy.
    None,
}

/// Visual-cortex electrodes present on the device, best first, and the
/// coverage they give. Falls back to every channel.
pub(crate) fn pick_channels(names: &[&str]) -> (Vec<usize>, Coverage) {
    let mut picked = Vec::new();
    for want in VISUAL_ELECTRODES {
        if let Some(i) = names.iter().position(|n| n.trim().eq_ignore_ascii_case(want)) {
            if !picked.contains(&i) {
                picked.push(i);
            }
        }
    }
    let is_occipital = |i: &usize| {
        let n = names[*i].trim().to_ascii_uppercase();
        n.starts_with('O') || n.starts_with("PO") || n == "IZ"
    };
    if picked.iter().any(is_occipital) {
        (picked, Coverage::Occipital)
    } else if !picked.is_empty() {
        (picked, Coverage::Parietal)
    } else {
        ((0..names.len()).collect(), Coverage::None)
    }
}

// ── Filter bank ───────────────────────────────────────────────────────────────

#[derive(Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Biquad {
    /// RBJ high- (`high = true`) or low-pass section.
    fn new(high: bool, f0: f64, fs: f64, q: f64) -> Self {
        let w0 = 2.0 * std::f64::consts::PI * f0 / fs;
        let alpha = w0.sin() / (2.0 * q);
        let cos = w0.cos();
        let a0 = 1.0 + alpha;
        let (b0, b1) = if high {
            ((1.0 + cos) / 2.0, -(1.0 + cos))
        } else {
            ((1.0 - cos) / 2.0, 1.0 - cos)
        };
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b0 / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha) / a0,
        }
    }

    fn run(&self, xs: &mut [f64]) {
        let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
        for v in xs.iter_mut() {
            let x = *v;
            let y = self.b0 * x + self.b1 * x1 + self.b2 * x2 - self.a1 * y1 - self.a2 * y2;
            x2 = x1;
            x1 = x;
            y2 = y1;
            y1 = y;
            *v = y;
        }
    }
}

/// 4th-order Butterworth band-pass (two high-pass + two low-pass sections).
pub(crate) struct BandPass {
    sections: [Biquad; 4],
}

impl BandPass {
    pub(crate) fn new(low: f64, high: f64, fs: f64) -> Self {
        // Q of the two sections of a 4th-order Butterworth.
        const Q: [f64; 2] = [0.541_196_100_146_197, 1.306_562_964_876_376_5];
        Self {
            sections: [
                Biquad::new(true, low, fs, Q[0]),
                Biquad::new(true, low, fs, Q[1]),
                Biquad::new(false, high, fs, Q[0]),
                Biquad::new(false, high, fs, Q[1]),
            ],
        }
    }

    /// Zero-phase filtering of one window: forward, then backward. The mean
    /// is removed first and the window is padded by reflection so the
    /// filters' start-up transient falls outside it.
    pub(crate) fn filtfilt(&self, xs: impl Iterator<Item = f64>) -> Vec<f64> {
        let mut x: Vec<f64> = xs.collect();
        let n = x.len();
        let mean = x.iter().sum::<f64>() / n.max(1) as f64;
        x.iter_mut().for_each(|v| *v -= mean);

        let pad = (n / 2).min(n.saturating_sub(1));
        let mut ext = Vec::with_capacity(n + 2 * pad);
        ext.extend((1..=pad).rev().map(|i| 2.0 * x[0] - x[i]));
        ext.extend_from_slice(&x);
        ext.extend((1..=pad).map(|i| 2.0 * x[n - 1] - x[n - 1 - i]));

        for s in &self.sections {
            s.run(&mut ext);
        }
        ext.reverse();
        for s in &self.sections {
            s.run(&mut ext);
        }
        ext.reverse();
        ext[pad..pad + n].to_vec()
    }
}

/// Electrodes over the visual cortex, best first.
pub(crate) const VISUAL_ELECTRODES: &[&str] = &[
    "Oz", "O1", "O2", "POz", "PO3", "PO4", "PO7", "PO8", "Iz", "O9", "O10", "PO9", "PO10", "Pz", "P3", "P4", "P7", "P8",
];

/// The same band-pass, causal and one sample at a time. Its phase lag is
/// fixed, so a template recorded through it lines up with data filtered by
/// it later. The first sample is taken as the DC offset, so a large one
/// (Emotiv's ~4200 µV) does not ring the high-pass.
#[derive(Clone)]
pub(crate) struct StreamingBandPass {
    sections: [Biquad; 4],
    /// Per section: x1, x2, y1, y2.
    state: [[f64; 4]; 4],
    offset: Option<f64>,
}

impl StreamingBandPass {
    pub(crate) fn new(low: f64, high: f64, fs: f64) -> Self {
        Self {
            sections: BandPass::new(low, high, fs).sections,
            state: [[0.0; 4]; 4],
            offset: None,
        }
    }

    pub(crate) fn step(&mut self, x: f64) -> f64 {
        let offset = *self.offset.get_or_insert(x);
        let mut v = x - offset;
        for (c, st) in self.sections.iter().zip(self.state.iter_mut()) {
            let y = c.b0 * v + c.b1 * st[0] + c.b2 * st[1] - c.a1 * st[2] - c.a2 * st[3];
            st[1] = st[0];
            st[0] = v;
            st[3] = st[2];
            st[2] = y;
            v = y;
        }
        v
    }
}

// ── Selection ─────────────────────────────────────────────────────────────────

/// Turns a stream of per-update leaders into selections: a target is
/// selected once it has led clearly (`clear`) for `dwell` updates in a row,
/// and then nothing is selected for `refractory` samples. The leader keeps
/// building dwell during the refractory period, so a held look selects again
/// once it ends.
#[derive(Clone, Debug, Default)]
pub(crate) struct SelectionGate {
    leader: Option<usize>,
    dwell: usize,
    /// Samples of refractory left.
    refractory: usize,
}

impl SelectionGate {
    /// One sample went by.
    pub(crate) fn tick(&mut self) {
        self.refractory = self.refractory.saturating_sub(1);
    }

    pub(crate) fn reset(&mut self) {
        self.leader = None;
        self.dwell = 0;
    }

    /// One update: returns the dwell to report and the selection, if any.
    pub(crate) fn decide(
        &mut self,
        leader: usize,
        clear: bool,
        dwell: usize,
        refractory: usize,
    ) -> (usize, Option<usize>) {
        if !clear {
            self.reset();
            return (0, None);
        }
        if self.leader == Some(leader) {
            self.dwell += 1;
        } else {
            self.leader = Some(leader);
            self.dwell = 1;
        }
        let reported = self.dwell;
        if self.dwell >= dwell && self.refractory == 0 {
            self.refractory = refractory;
            self.reset();
            return (reported, Some(leader));
        }
        (reported, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_needs_consecutive_clear_leads() {
        let mut g = SelectionGate::default();
        assert_eq!(g.decide(2, true, 3, 10), (1, None));
        assert_eq!(g.decide(2, true, 3, 10), (2, None));
        assert_eq!(g.decide(4, true, 3, 10), (1, None));
        assert_eq!(g.decide(4, false, 3, 10), (0, None));
        assert_eq!(g.decide(4, true, 3, 10), (1, None));
        assert_eq!(g.decide(4, true, 3, 10), (2, None));
        assert_eq!(g.decide(4, true, 3, 10), (3, Some(4)));
        // Refractory: dwell builds, nothing selected until it runs out.
        for _ in 0..3 {
            g.decide(4, true, 3, 10);
        }
        assert_eq!(g.decide(4, true, 3, 10), (4, None));
        for _ in 0..10 {
            g.tick();
        }
        assert_eq!(g.decide(4, true, 3, 10), (5, Some(4)));
    }
}
