//! The filters and the spectrum.

use super::*;

/// One second-order section (RBJ's cookbook), transposed direct form II.
#[derive(Clone, Copy, Debug)]
pub(super) struct Biquad {
    pub(super) b: [f64; 3],
    pub(super) a: [f64; 2],
    pub(super) z: [f64; 2],
}

impl Biquad {
    /// `kind`: 'h' high-pass, 'l' low-pass, else a notch.
    pub(super) fn new(kind: char, f0: f64, q: f64, rate: f64) -> Biquad {
        let w = std::f64::consts::TAU * f0 / rate;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q);
        let b = match kind {
            'h' => [(1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0],
            'l' => [(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0],
            _ => [1.0, -2.0 * cos, 1.0],
        };
        let a0 = 1.0 + alpha;
        Biquad {
            b: b.map(|v| v / a0),
            a: [-2.0 * cos / a0, (1.0 - alpha) / a0],
            z: [0.0; 2],
        }
    }

    pub(super) fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// A channel's filters, and the level it started at (taken off first, so
/// the high-pass does not ring from a large offset).
#[derive(Clone, Debug, Default)]
pub(super) struct Chain {
    pub(super) stages: Vec<Biquad>,
    pub(super) start: Option<f64>,
}

impl Chain {
    pub(super) fn new(o: &Options, rate: f64) -> Chain {
        let mut stages = vec![];
        let nyquist = rate / 2.0;
        if o.band && rate > 0.0 {
            stages.push(Biquad::new('h', 1.0, std::f64::consts::FRAC_1_SQRT_2, rate));
            if 45.0 < nyquist * 0.95 {
                stages.push(Biquad::new('l', 45.0, std::f64::consts::FRAC_1_SQRT_2, rate));
            }
        }
        if o.notch > 0 && f64::from(o.notch) < nyquist {
            stages.push(Biquad::new('n', f64::from(o.notch), 30.0, rate));
        }
        Chain { stages, start: None }
    }

    pub(super) fn run(&mut self, x: f64) -> f64 {
        if self.stages.is_empty() {
            return x;
        }
        let x = x - *self.start.get_or_insert(x);
        self.stages.iter_mut().fold(x, |v, s| s.run(v))
    }
}

/// The power at each frequency of `x` (`rate` Hz), Hann-windowed, from 0
/// to `TOP_HZ`, and the step between them in Hz.
pub(super) fn spectrum(x: &[f32], rate: f64) -> (Vec<f64>, f64) {
    let n = x.len().next_power_of_two().max(8);
    let mean = x.iter().map(|&v| f64::from(v)).sum::<f64>() / x.len().max(1) as f64;
    let last = (x.len().max(2) - 1) as f64;
    let mut re: Vec<f64> = (0..n)
        .map(|k| {
            x.get(k).map_or(0.0, |&v| {
                (f64::from(v) - mean) * (0.5 - 0.5 * (std::f64::consts::TAU * k as f64 / last).cos())
            })
        })
        .collect();
    let mut im = vec![0.0; n];
    fft(&mut re, &mut im);
    let step = rate / n as f64;
    let top = ((TOP_HZ / step) as usize).min(n / 2);
    ((0..=top).map(|k| re[k] * re[k] + im[k] * im[k]).collect(), step)
}

/// In place, radix 2 (`re.len()` a power of two).
pub(super) fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let (s, c) = (-std::f64::consts::TAU / len as f64).sin_cos();
        for start in (0..n).step_by(len) {
            let (mut wr, mut wi) = (1.0, 0.0);
            for k in 0..len / 2 {
                let (a, b) = (start + k, start + k + len / 2);
                let (xr, xi) = (re[b] * wr - im[b] * wi, re[b] * wi + im[b] * wr);
                (re[b], im[b]) = (re[a] - xr, im[a] - xi);
                re[a] += xr;
                im[a] += xi;
                (wr, wi) = (wr * c - wi * s, wr * s + wi * c);
            }
        }
        len <<= 1;
    }
}

/// Each band's share of the power from 1 to 45 Hz.
pub(super) fn shares(power: &[f64], step: f64) -> [f64; 5] {
    let mut out = BANDS.map(|(_, lo, hi)| {
        (power.iter().enumerate())
            .filter(|(k, _)| (lo..hi).contains(&(*k as f64 * step)))
            .map(|(_, p)| p)
            .sum::<f64>()
    });
    let total: f64 = out.iter().sum();
    if total > 0.0 {
        out.iter_mut().for_each(|v| *v /= total);
    }
    out
}
