// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! Advanced EEG metric computation helpers (SEF, Hjorth, entropy, DFA, etc.).
//!
//! Pure functions called by [`super::eeg_bands::BandAnalyzer`] during snapshot
//! computation.

use crate::eeg_bands::BandPowers;

// ── Helper functions for new metrics ──────────────────────────────────────────

/// Spectral Edge Frequency: frequency below which `pct` (0–1) of total power lies.
pub(crate) fn spectral_edge_freq(psd: &[f32], bin_hz: f32, pct: f32) -> f32 {
    let total: f32 = psd.iter().sum();
    if total < 1e-20 {
        return 0.0;
    }
    let threshold = total * pct;
    let mut cum = 0.0f32;
    for (k, &p) in psd.iter().enumerate() {
        cum += p;
        if cum >= threshold {
            return k as f32 * bin_hz;
        }
    }
    (psd.len() - 1) as f32 * bin_hz
}

/// Spectral Centroid: weighted mean frequency.
pub(crate) fn spectral_centroid_fn(psd: &[f32], bin_hz: f32) -> f32 {
    let mut num = 0.0f32;
    let mut den = 0.0f32;
    for (k, &p) in psd.iter().enumerate() {
        let f = k as f32 * bin_hz;
        num += f * p;
        den += p;
    }
    if den > 1e-20 {
        num / den
    } else {
        0.0
    }
}

/// Hjorth parameters: (activity, mobility, complexity).
pub(crate) fn hjorth_params(x: &[f32]) -> (f32, f32, f32) {
    let n = x.len();
    if n < 3 {
        return (0.0, 0.0, 0.0);
    }
    let mean = x.iter().sum::<f32>() / n as f32;
    let var0 = x.iter().map(|&v| (v - mean).powi(2)).sum::<f32>() / n as f32;
    if var0 < 1e-20 {
        return (0.0, 0.0, 0.0);
    }
    // First derivative
    let mut dx = Vec::with_capacity(n - 1);
    for i in 1..n {
        dx.push(x[i] - x[i - 1]);
    }
    let dm = dx.iter().sum::<f32>() / dx.len() as f32;
    let var1 = dx.iter().map(|&v| (v - dm).powi(2)).sum::<f32>() / dx.len() as f32;
    let mobility = (var1 / var0).sqrt();
    // Second derivative
    let mut ddx = Vec::with_capacity(dx.len() - 1);
    for i in 1..dx.len() {
        ddx.push(dx[i] - dx[i - 1]);
    }
    let ddm = ddx.iter().sum::<f32>() / ddx.len().max(1) as f32;
    let var2 = ddx.iter().map(|&v| (v - ddm).powi(2)).sum::<f32>() / ddx.len().max(1) as f32;
    let mob_dx = if var1 > 1e-20 { (var2 / var1).sqrt() } else { 0.0 };
    let complexity = if mobility > 1e-10 { mob_dx / mobility } else { 0.0 };
    (var0, mobility, complexity)
}

/// Permutation Entropy (order m=3, delay τ=1), normalised to [0,1].
pub(crate) fn permutation_entropy(x: &[f32]) -> f32 {
    const M: usize = 3;
    let n = x.len();
    if n < M {
        return 0.0;
    }
    // 3! = 6 possible patterns
    let mut counts = [0u32; 6];
    for i in 0..=(n - M) {
        let (a, b, c) = (x[i], x[i + 1], x[i + 2]);
        let pat = if a < b {
            if b < c {
                0
            } else if a < c {
                1
            } else {
                2
            }
        } else if a < c {
            3
        } else if b < c {
            4
        } else {
            5
        };
        counts[pat] += 1;
    }
    let total = counts.iter().sum::<u32>() as f32;
    if total < 1.0 {
        return 0.0;
    }
    let mut h = 0.0f32;
    for &c in &counts {
        if c > 0 {
            let p = c as f32 / total;
            h -= p * p.ln();
        }
    }
    h / (6.0f32).ln() // normalise by ln(m!)
}

/// Higuchi Fractal Dimension (k_max=8).
pub(crate) fn higuchi_fd(x: &[f32]) -> f32 {
    let n = x.len();
    let k_max = 8.min(n / 4);
    if k_max < 2 {
        return 0.0;
    }
    let mut log_k = Vec::with_capacity(k_max);
    let mut log_l = Vec::with_capacity(k_max);
    for k in 1..=k_max {
        let mut lk = 0.0f64;
        let mut count = 0u32;
        for m in 0..k {
            let mut l_m = 0.0f64;
            let floor_n = (n - 1 - m) / k;
            if floor_n < 1 {
                continue;
            }
            for i in 1..=floor_n {
                l_m += (x[m + i * k] as f64 - x[m + (i - 1) * k] as f64).abs();
            }
            l_m *= (n as f64 - 1.0) / (floor_n as f64 * k as f64 * k as f64);
            lk += l_m;
            count += 1;
        }
        if count > 0 {
            lk /= count as f64;
            if lk > 1e-20 {
                log_k.push((1.0 / k as f64).ln());
                log_l.push(lk.ln());
            }
        }
    }
    if log_k.len() < 2 {
        return 0.0;
    }
    // Linear regression slope
    lin_reg_slope(&log_k, &log_l) as f32
}

/// DFA scaling exponent.
pub(crate) fn dfa_exponent(x: &[f32]) -> f32 {
    let n = x.len();
    if n < 16 {
        return 0.0;
    }
    let mean = x.iter().sum::<f32>() / n as f32;
    // Cumulative sum of deviations
    let mut y = vec![0.0f64; n];
    y[0] = (x[0] - mean) as f64;
    for i in 1..n {
        y[i] = y[i - 1] + (x[i] - mean) as f64;
    }
    // Scales: powers of 2 from 4 to n/2
    let mut scales = Vec::new();
    let mut s = 4usize;
    while s <= n / 2 {
        scales.push(s);
        s *= 2;
    }
    if scales.len() < 2 {
        return 0.0;
    }
    let mut log_s = Vec::with_capacity(scales.len());
    let mut log_f = Vec::with_capacity(scales.len());
    for &seg_len in &scales {
        let n_seg = n / seg_len;
        if n_seg < 1 {
            continue;
        }
        let mut total_var = 0.0f64;
        let mut seg_count = 0u32;
        for seg in 0..n_seg {
            let start = seg * seg_len;
            // Linear detrend within segment
            let mut sx = 0.0f64;
            let mut sy = 0.0f64;
            let mut sxy = 0.0f64;
            let mut sx2 = 0.0f64;
            for j in 0..seg_len {
                let xj = j as f64;
                let yj = y[start + j];
                sx += xj;
                sy += yj;
                sxy += xj * yj;
                sx2 += xj * xj;
            }
            let nn = seg_len as f64;
            let denom = nn * sx2 - sx * sx;
            if denom.abs() < 1e-20 {
                continue;
            }
            let slope = (nn * sxy - sx * sy) / denom;
            let intercept = (sy - slope * sx) / nn;
            let mut var = 0.0f64;
            for j in 0..seg_len {
                let trend = intercept + slope * j as f64;
                let residual = y[start + j] - trend;
                var += residual * residual;
            }
            total_var += var / nn;
            seg_count += 1;
        }
        if seg_count > 0 {
            let f_n = (total_var / seg_count as f64).sqrt();
            if f_n > 1e-20 {
                log_s.push((seg_len as f64).ln());
                log_f.push(f_n.ln());
            }
        }
    }
    if log_s.len() < 2 {
        return 0.0;
    }
    lin_reg_slope(&log_s, &log_f) as f32
}

/// Sample Entropy (m=2, r=0.2*std).
pub(crate) fn sample_entropy_fn(x: &[f32]) -> f32 {
    let n = x.len();
    let m = 2usize;
    if n < m + 2 {
        return 0.0;
    }
    let mean = x.iter().sum::<f32>() / n as f32;
    let std = (x.iter().map(|&v| (v - mean).powi(2)).sum::<f32>() / n as f32).sqrt();
    let r = 0.2 * std;
    // (a gap's NaN: no regularity to measure, as for a flat line)
    if !r.is_finite() || r < 1e-10 {
        return 0.0;
    }
    // Count template matches: pairs within `r` at each of the first `m`
    // points (b), and of those, at the next too (a). A pair can only match
    // if its first points do, so with the templates sorted by their first
    // point, each is compared only with those after it within `r` of it:
    // the same pairs as comparing all of them (|a-b| is the same either way
    // round), a tenth of the work for EEG (r = 0.2 std).
    let templates = n - m;
    let mut order: Vec<usize> = (0..templates).collect();
    order.sort_unstable_by(|&i, &j| x[i].total_cmp(&x[j]));
    let mut b_count = 0u64; // matches of length m
    let mut a_count = 0u64; // matches of length m+1
    for (p, &i) in order.iter().enumerate() {
        for &j in &order[p + 1..] {
            if (x[j] - x[i]).abs() > r {
                break;
            }
            if (1..m).all(|k| (x[i + k] - x[j + k]).abs() <= r) {
                b_count += 1;
                if (x[i + m] - x[j + m]).abs() <= r {
                    a_count += 1;
                }
            }
        }
    }
    if b_count == 0 {
        return 0.0;
    }
    if a_count == 0 {
        return (b_count as f32).ln();
    } // convention: large value
    -((a_count as f32) / (b_count as f32)).ln()
}

/// Phase-Amplitude Coupling (θ–γ) via sub-window power correlation.
/// Splits the signal into overlapping sub-windows, computes theta and gamma
/// band power in each using Goertzel, then returns the Pearson correlation.
pub(crate) fn pac_theta_gamma_fn(x: &[f32], sr: f32) -> f32 {
    let n = x.len();
    let sub_len = 128.min(n);
    let hop = sub_len / 2;
    if n < sub_len {
        return 0.0;
    }
    let n_subs = (n - sub_len) / hop + 1;
    if n_subs < 3 {
        return 0.0;
    }
    let mut theta_pwr = Vec::with_capacity(n_subs);
    let mut gamma_pwr = Vec::with_capacity(n_subs);
    // Target frequencies for Goertzel
    let theta_freqs: &[f32] = &[4.0, 5.0, 6.0, 7.0, 8.0];
    let gamma_freqs: &[f32] = &[30.0, 35.0, 40.0, 45.0, 50.0];
    for s in 0..n_subs {
        let start = s * hop;
        let sub = &x[start..start + sub_len];
        let tp: f32 = theta_freqs.iter().map(|&f| goertzel_power(sub, sr, f)).sum();
        let gp: f32 = gamma_freqs.iter().map(|&f| goertzel_power(sub, sr, f)).sum();
        theta_pwr.push(tp);
        gamma_pwr.push(gp);
    }
    pearson(&theta_pwr, &gamma_pwr).abs()
}

/// Goertzel algorithm: power at a single frequency.
fn goertzel_power(x: &[f32], sr: f32, freq: f32) -> f32 {
    let n = x.len();
    let k = (freq * n as f32 / sr).round();
    let w = 2.0 * std::f32::consts::PI * k / n as f32;
    let coeff = 2.0 * w.cos();
    let (mut s1, mut s2) = (0.0f32, 0.0f32);
    for &sample in x {
        let s0 = sample + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    s1 * s1 + s2 * s2 - coeff * s1 * s2
}

/// Pearson correlation coefficient.
fn pearson(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len() as f32;
    if n < 2.0 {
        return 0.0;
    }
    let ma = a.iter().sum::<f32>() / n;
    let mb = b.iter().sum::<f32>() / n;
    let mut cov = 0.0f32;
    let mut va = 0.0f32;
    let mut vb = 0.0f32;
    for i in 0..a.len() {
        let da = a[i] - ma;
        let db = b[i] - mb;
        cov += da * db;
        va += da * da;
        vb += db * db;
    }
    let denom = (va * vb).sqrt();
    if denom > 1e-12 {
        cov / denom
    } else {
        0.0
    }
}

/// Laterality Index: generalised L/R asymmetry.
/// Uses total broadband power: (right − left) / (right + left).
/// TP9 (left), AF7 (left), AF8 (right), TP10 (right).
pub(crate) fn laterality_index_fn(ch: &[BandPowers]) -> f32 {
    if ch.len() < 2 {
        return 0.0;
    }

    // In the 10-20 system:
    //   odd-numbered electrodes → left hemisphere  (Fp1, F3, F7, T7, P7, O1, C3, …)
    //   even-numbered electrodes → right hemisphere (Fp2, F4, F8, T8, P8, O2, C4, …)
    //   "z" suffix → midline (ignored)
    // This also covers named sites like TP9/TP10, CP5/CP6, FT7/FT8, etc.
    fn hemisphere(name: &str) -> Option<bool> {
        // Check last char: odd digit → left, even digit → right
        let last = name.chars().last()?;
        if last.is_ascii_digit() {
            let d = last.to_digit(10)?;
            return Some(d % 2 == 1); // true = left
        }
        // 'z' suffix → midline, skip
        None
    }

    let broadband = |c: &BandPowers| c.delta + c.theta + c.alpha + c.beta + c.gamma;

    let mut left = 0.0f32;
    let mut l_n = 0u32;
    let mut right = 0.0f32;
    let mut r_n = 0u32;

    for c in ch {
        match hemisphere(&c.channel) {
            Some(true) => {
                left += broadband(c);
                l_n += 1;
            }
            Some(false) => {
                right += broadband(c);
                r_n += 1;
            }
            None => {} // midline — skip
        }
    }

    // Fallback for generic labels (Ch1, Ch2, …): split by index
    if l_n == 0 || r_n == 0 {
        if ch.len() < 2 {
            return 0.0;
        }
        let mid = ch.len() / 2;
        left = ch[..mid].iter().map(broadband).sum();
        right = ch[mid..].iter().map(broadband).sum();
    }

    let total = left + right;
    if total > 1e-12 {
        (right - left) / total
    } else {
        0.0
    }
}

/// Endpoint-Corrected Hilbert Transform — alpha-band rhythmicity (0–1).
///
/// Estimates instantaneous phase of the alpha band (≈10 Hz) via a **causal**
/// complex-Morlet kernel: only past samples contribute to each estimate, so the
/// phase at the most recent sample is not corrupted by missing future samples
/// (the failure mode of FFT-based Hilbert at the buffer edge).
///
/// Returns the resultant length of the detrended phase sequence — i.e. how
/// concentrated the inter-sample phase is around the expected advance
/// `2π·f0/sr`.  1.0 = perfectly rhythmic alpha; 0.0 = phase-random.
///
/// Reference: Schreglmann et al., *Nat. Commun.* 12:363 (2021),
/// doi:10.1038/s41467-020-20581-7.
pub(crate) fn echt_fn(x: &[f32], sr: f32) -> f32 {
    if sr <= 0.0 || x.len() < 64 {
        return 0.0;
    }
    let f0: f32 = 10.0; // alpha center
    let cycles: f32 = 5.0; // ≈ 2 Hz bandwidth
    let kernel_len = (((cycles / f0) * sr).round() as usize).clamp(8, x.len() / 2);
    let omega = 2.0 * std::f32::consts::PI * f0 / sr;
    let sigma = kernel_len as f32 / 6.0;
    let mid = kernel_len as f32 / 2.0;
    let two_sig2 = 2.0 * sigma * sigma;

    // Precompute the causal complex-Morlet kernel.
    let mut k_re = vec![0.0f32; kernel_len];
    let mut k_im = vec![0.0f32; kernel_len];
    for j in 0..kernel_len {
        let t = j as f32;
        let env = (-((t - mid).powi(2)) / two_sig2).exp();
        let arg = omega * t;
        // Demodulator kernel exp(-iωt): negate imaginary part to shift the
        // positive-frequency component down to baseband.
        k_re[j] = env * arg.cos();
        k_im[j] = -env * arg.sin();
    }

    // The detrended phase's cos and sin (`atan2` of the output less the
    // expected advance ω·k, then cos and sin: three trig calls a sample)
    // come as well from turning the output back by ω·k and dividing by its
    // length; the turn's cos and sin step along by one rotation a sample
    // (in f64: no drift over a window).
    let (step_c, step_s) = (f64::from(omega).cos(), f64::from(omega).sin());
    let start = (kernel_len - 1) as f64 * f64::from(omega);
    let (mut c, mut s) = (start.cos(), start.sin());
    let mut cs_acc = 0.0f32;
    let mut sn_acc = 0.0f32;
    let mut count: u32 = 0;
    for k in (kernel_len - 1)..x.len() {
        let mut re = 0.0f32;
        let mut im = 0.0f32;
        let base = k + 1 - kernel_len;
        for j in 0..kernel_len {
            let xv = x[base + j];
            re += xv * k_re[j];
            im += xv * k_im[j];
        }
        // Detrend by turning back the expected phase advance ω·k so that a
        // perfectly rhythmic oscillation maps to a constant residual phase.
        let (cf, sf) = (c as f32, s as f32);
        let len = re.hypot(im);
        if len > 0.0 {
            cs_acc += (re * cf + im * sf) / len;
            sn_acc += (im * cf - re * sf) / len;
        } else {
            // (no output: a phase of 0, less the advance)
            cs_acc += cf;
            sn_acc -= sf;
        }
        count += 1;
        (c, s) = (c * step_c - s * step_s, s * step_c + c * step_s);
    }
    if count == 0 {
        return 0.0;
    }
    let n = count as f32;
    ((cs_acc / n).powi(2) + (sn_acc / n).powi(2)).sqrt().clamp(0.0, 1.0)
}

/// Simple linear regression slope.
fn lin_reg_slope(x: &[f64], y: &[f64]) -> f64 {
    let n = x.len() as f64;
    if n < 2.0 {
        return 0.0;
    }
    let sx: f64 = x.iter().sum();
    let sy: f64 = y.iter().sum();
    let sxy: f64 = x.iter().zip(y).map(|(a, b)| a * b).sum();
    let sx2: f64 = x.iter().map(|a| a * a).sum();
    let denom = n * sx2 - sx * sx;
    if denom.abs() < 1e-20 {
        0.0
    } else {
        (n * sxy - sx * sy) / denom
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spectral_edge_flat_spectrum() {
        // Flat spectrum: SEF95 should be near 95% of the way through
        let psd = vec![1.0; 100];
        let sef = spectral_edge_freq(&psd, 0.5, 0.95);
        assert!(sef > 45.0 && sef < 50.0, "SEF95={sef}");
    }

    #[test]
    fn spectral_edge_empty() {
        assert_eq!(spectral_edge_freq(&[], 1.0, 0.95), 0.0);
    }

    #[test]
    fn spectral_centroid_single_bin() {
        let psd = vec![0.0, 0.0, 1.0, 0.0];
        let sc = spectral_centroid_fn(&psd, 1.0);
        assert!((sc - 2.0).abs() < 1e-6);
    }

    #[test]
    fn hjorth_constant_signal() {
        let signal: Vec<f32> = vec![5.0; 256];
        let (activity, mobility, complexity) = hjorth_params(&signal);
        assert!(activity < 1e-6, "constant signal should have ~0 activity");
        assert!(mobility.is_nan() || mobility < 1e-6);
        assert!(complexity.is_nan() || complexity < 100.0);
    }

    #[test]
    fn hjorth_varying_signal() {
        let signal: Vec<f32> = (0..256).map(|i| (i as f32 * 0.1).sin()).collect();
        let (activity, mobility, _complexity) = hjorth_params(&signal);
        assert!(activity > 0.0, "sinusoidal signal should have non-zero activity");
        assert!(mobility > 0.0, "sinusoidal signal should have non-zero mobility");
    }

    #[test]
    fn permutation_entropy_constant() {
        let signal: Vec<f32> = vec![1.0; 100];
        let pe = permutation_entropy(&signal);
        assert!((0.0..=1.0).contains(&pe), "PE={pe} should be in [0,1]");
    }

    #[test]
    fn permutation_entropy_random_like() {
        // Monotonically increasing should have low PE (one pattern dominates)
        let signal: Vec<f32> = (0..256).map(|i| i as f32).collect();
        let pe = permutation_entropy(&signal);
        assert!(pe < 0.3, "monotonic signal should have low PE={pe}");
    }

    /// Sample entropy as it was first written: every pair compared.
    fn sample_entropy_every_pair(x: &[f32]) -> f32 {
        let (n, m) = (x.len(), 2usize);
        if n < m + 2 {
            return 0.0;
        }
        let mean = x.iter().sum::<f32>() / n as f32;
        let std = (x.iter().map(|&v| (v - mean).powi(2)).sum::<f32>() / n as f32).sqrt();
        let r = 0.2 * std;
        if r < 1e-10 {
            return 0.0;
        }
        let (mut b, mut a) = (0u64, 0u64);
        for i in 0..(n - m) {
            for j in (i + 1)..(n - m) {
                if (0..m).all(|k| (x[i + k] - x[j + k]).abs() <= r) {
                    b += 1;
                    if (x[i + m] - x[j + m]).abs() <= r {
                        a += 1;
                    }
                }
            }
        }
        match (b, a) {
            (0, _) => 0.0,
            (b, 0) => (b as f32).ln(),
            (b, a) => -((a as f32) / (b as f32)).ln(),
        }
    }

    /// Sorted, only near neighbours compared: exactly what comparing every
    /// pair gives, on noise, rhythms, steps (many equal values) and the
    /// edge cases; and quicker.
    #[test]
    fn sample_entropy_by_neighbours_is_every_pair_s() {
        let mut seed = 7u64;
        let mut noise = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) as f32 / (1u64 << 31) as f32) - 0.5
        };
        let signals: Vec<Vec<f32>> = vec![
            (0..512).map(|_| noise() * 40.0).collect(),
            (0..512)
                .map(|i| (i as f32 * 0.25).sin() * 20.0 + noise() * 5.0)
                .collect(),
            (0..512).map(|i| ((i / 7) % 5) as f32).collect(),
            (0..300).map(|i| if i % 2 == 0 { 1.0 } else { -1.0 }).collect(),
            vec![3.0; 100],
            vec![1.0, 2.0, 3.0],
            vec![1.0, 5.0, 2.0, 8.0],
        ];
        for x in &signals {
            assert_eq!(
                sample_entropy_fn(x).to_bits(),
                sample_entropy_every_pair(x).to_bits(),
                "{} samples",
                x.len()
            );
        }
        let x = &signals[1];
        let time = |f: fn(&[f32]) -> f32| {
            let t = std::time::Instant::now();
            for _ in 0..20 {
                std::hint::black_box(f(std::hint::black_box(x)));
            }
            t.elapsed()
        };
        assert_eq!(
            sample_entropy_fn(&[1.0, f32::NAN, 2.0, 3.0, 4.0, 1.0]),
            0.0,
            "a gap: nothing measured"
        );
        let (every, near) = (time(sample_entropy_every_pair), time(sample_entropy_fn));
        eprintln!("sample entropy of 512: every pair {every:?}, by neighbours {near:?}");
        assert!(near < every, "{near:?} not under {every:?}");
    }

    /// ECHT as it was first written: the phase by `atan2`, detrended, then
    /// its cos and sin.
    fn echt_by_angles(x: &[f32], sr: f32) -> f32 {
        if sr <= 0.0 || x.len() < 64 {
            return 0.0;
        }
        let (f0, cycles) = (10.0f32, 5.0f32);
        let kernel_len = (((cycles / f0) * sr).round() as usize).clamp(8, x.len() / 2);
        let omega = 2.0 * std::f32::consts::PI * f0 / sr;
        let sigma = kernel_len as f32 / 6.0;
        let mid = kernel_len as f32 / 2.0;
        let two_sig2 = 2.0 * sigma * sigma;
        let k_re: Vec<f32> = (0..kernel_len)
            .map(|j| (-((j as f32 - mid).powi(2)) / two_sig2).exp() * (omega * j as f32).cos())
            .collect();
        let k_im: Vec<f32> = (0..kernel_len)
            .map(|j| -(-((j as f32 - mid).powi(2)) / two_sig2).exp() * (omega * j as f32).sin())
            .collect();
        let (mut cs, mut sn, mut n) = (0.0f32, 0.0f32, 0u32);
        for k in (kernel_len - 1)..x.len() {
            let base = k + 1 - kernel_len;
            let (mut re, mut im) = (0.0f32, 0.0f32);
            for j in 0..kernel_len {
                re += x[base + j] * k_re[j];
                im += x[base + j] * k_im[j];
            }
            let phase = im.atan2(re) - omega * k as f32;
            cs += phase.cos();
            sn += phase.sin();
            n += 1;
        }
        let n = n as f32;
        ((cs / n).powi(2) + (sn / n).powi(2)).sqrt().clamp(0.0, 1.0)
    }

    /// ECHT by turning the output back, not by angles: the same to 1e-4 on
    /// rhythmic alpha, noise, a mix, silence and other rates.
    #[test]
    fn echt_without_angles_is_echt() {
        let mut seed = 11u64;
        let mut noise = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) as f32 / (1u64 << 31) as f32) - 0.5
        };
        let alpha = |sr: f32, n: usize| -> Vec<f32> {
            (0..n)
                .map(|i| (2.0 * std::f32::consts::PI * 10.0 * i as f32 / sr).sin() * 20.0)
                .collect()
        };
        let cases: Vec<(Vec<f32>, f32)> = vec![
            (alpha(256.0, 512), 256.0),
            ((0..512).map(|_| noise() * 40.0).collect(), 256.0),
            (alpha(256.0, 512).iter().map(|v| v + noise() * 30.0).collect(), 256.0),
            (vec![0.0; 512], 256.0),
            (alpha(1000.0, 2000), 1000.0),
            (
                (0..600).map(|i| (i as f32 * 0.37).sin() * 5.0 + noise()).collect(),
                500.0,
            ),
        ];
        for (x, sr) in &cases {
            let (now, was) = (echt_fn(x, *sr), echt_by_angles(x, *sr));
            assert!((now - was).abs() < 1e-4, "{now} for {was} ({} at {sr})", x.len());
        }
        assert!(echt_fn(&cases[0].0, 256.0) > 0.9, "rhythmic alpha: near 1");
    }

    /// How long each per-window metric takes on a 512-sample window (two
    /// seconds at 256 Hz): what is worth making quicker. Timing, so not run
    /// by default: `cargo test --release -p skill-eeg --lib what_each_metric_costs -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing"]
    fn what_each_metric_costs() {
        let x: Vec<f32> = (0..512)
            .map(|i| (i as f32 * 0.25).sin() * 20.0 + ((i * 7919) % 101) as f32 * 0.1)
            .collect();
        let time = |name: &str, f: &dyn Fn(&[f32]) -> f32| {
            let t = std::time::Instant::now();
            for _ in 0..200 {
                std::hint::black_box(f(std::hint::black_box(&x)));
            }
            eprintln!("{name:>20}: {:>8.1} µs", t.elapsed().as_secs_f64() * 1e6 / 200.0);
        };
        time("hjorth", &|x| hjorth_params(x).0);
        time("permutation entropy", &permutation_entropy);
        time("higuchi fd", &higuchi_fd);
        time("dfa", &dfa_exponent);
        time("sample entropy", &sample_entropy_fn);
        time("pac theta-gamma", &|x| pac_theta_gamma_fn(x, 256.0));
        time("echt", &|x| echt_fn(x, 256.0));
    }

    #[test]
    fn sample_entropy_constant() {
        let signal: Vec<f32> = vec![1.0; 100];
        let se = sample_entropy_fn(&signal);
        assert!(se >= 0.0, "SE={se} should be non-negative");
    }

    #[test]
    fn dfa_exponent_sinusoidal() {
        let signal: Vec<f32> = (0..512).map(|i| (i as f32 * 0.05).sin()).collect();
        let dfa = dfa_exponent(&signal);
        assert!(dfa.is_finite(), "DFA should be finite for valid signal, got {dfa}");
    }

    #[test]
    fn higuchi_fd_sinusoidal() {
        let signal: Vec<f32> = (0..512).map(|i| (i as f32 * 0.05).sin()).collect();
        let hfd = higuchi_fd(&signal);
        assert!(hfd > 0.0 && hfd < 3.0, "HFD={hfd} should be between 0 and 3");
    }

    #[test]
    fn echt_pure_alpha_is_rhythmic() {
        // 10 Hz sinusoid sampled at 256 Hz → ECHT should be close to 1.
        let sr = 256.0_f32;
        let signal: Vec<f32> = (0..512)
            .map(|i| (2.0 * std::f32::consts::PI * 10.0 * i as f32 / sr).sin())
            .collect();
        let r = echt_fn(&signal, sr);
        assert!(r > 0.9, "pure 10 Hz sine should give R>0.9, got {r}");
    }

    #[test]
    fn echt_white_noise_is_low() {
        // Deterministic pseudo-random sequence (LCG) → low rhythmicity.
        let mut s: u32 = 1;
        let signal: Vec<f32> = (0..512)
            .map(|_| {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                (s as f32 / u32::MAX as f32) - 0.5
            })
            .collect();
        let r = echt_fn(&signal, 256.0);
        assert!(r < 0.5, "white-noise ECHT should be low, got {r}");
    }

    #[test]
    fn echt_short_or_invalid_input() {
        assert_eq!(echt_fn(&[], 256.0), 0.0);
        assert_eq!(echt_fn(&[0.0; 32], 256.0), 0.0);
        assert_eq!(echt_fn(&[0.0; 256], 0.0), 0.0);
    }
}
