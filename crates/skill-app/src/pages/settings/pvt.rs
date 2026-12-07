// SPDX-License-Identifier: GPL-3.0-only
//! The Psychomotor Vigilance Task: three minutes in which a dot appears
//! after a random 2–10 s; each time, a click or any key as fast as can be.
//! Reaction times, lapses (over 500 ms, Dinges & Powell 1985) and false
//! starts (answering before the dot) go to `/v1/validation/pvt`. A port of
//! PvtPanel.svelte and pvt-stats.ts; every time is passed in, so the task
//! is tested without waiting.

use std::time::{Duration, Instant};

use serde_json::json;

use crate::daemon::Request;

pub const DURATION: Duration = Duration::from_secs(180);
const ITI_MIN: Duration = Duration::from_secs(2);
const ITI_MAX: Duration = Duration::from_secs(10);
pub const LAPSE_MS: f64 = 500.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Phase {
    Intro,
    Running,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feedback {
    None,
    Go,
    TooFast,
}

/// The summary posted, and shown at the end.
#[derive(Debug, Clone, PartialEq)]
pub struct Stats {
    pub mean_rt_ms: f64,
    pub median_rt_ms: f64,
    /// The mean of the slowest tenth (the slowest one under ten trials).
    pub slowest10_rt_ms: f64,
    pub lapse_count: usize,
    pub response_count: usize,
}

pub fn stats(rts: &[f64]) -> Stats {
    let mut sorted = rts.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mean = |xs: &[f64]| {
        if xs.is_empty() {
            0.0
        } else {
            xs.iter().sum::<f64>() / xs.len() as f64
        }
    };
    let tail = &sorted[sorted.len() * 9 / 10..];
    Stats {
        mean_rt_ms: mean(&sorted),
        // The upper middle for an even count, as the web task.
        median_rt_ms: sorted.get(sorted.len() / 2).copied().unwrap_or(0.0),
        slowest10_rt_ms: if tail.is_empty() {
            sorted.last().copied().unwrap_or(0.0)
        } else {
            mean(tail)
        },
        lapse_count: rts.iter().filter(|rt| **rt > LAPSE_MS).count(),
        response_count: rts.len(),
    }
}

/// A uniform number in [0, 1), new each call (std's per-process random keys).
fn unit() -> f64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(Instant::now().elapsed().as_nanos());
    (h.finish() >> 11) as f64 / (1u64 << 53) as f64
}

#[derive(Debug)]
pub struct Pvt {
    pub phase: Phase,
    pub feedback: Feedback,
    started: Instant,
    /// When the next dot shows.
    due: Option<Instant>,
    /// When the dot on show appeared.
    shown: Option<Instant>,
    rts: Vec<f64>,
    stimuli: usize,
    false_starts: usize,
    pub result: Option<(Stats, usize)>,
    /// Draws the wait before each dot, in [0, 1).
    random: fn() -> f64,
}

impl Default for Pvt {
    fn default() -> Self {
        Pvt {
            phase: Phase::Intro,
            feedback: Feedback::None,
            started: Instant::now(),
            due: None,
            shown: None,
            rts: vec![],
            stimuli: 0,
            false_starts: 0,
            result: None,
            random: unit,
        }
    }
}

impl Pvt {
    pub fn start(&mut self, now: Instant) {
        *self = Pvt {
            phase: Phase::Running,
            started: now,
            random: self.random,
            ..Pvt::default()
        };
        self.schedule(now);
    }

    pub fn running(&self) -> bool {
        self.phase == Phase::Running
    }

    pub fn dot(&self) -> bool {
        self.shown.is_some()
    }

    pub fn elapsed(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.started).min(DURATION)
    }

    /// The next dot, unless too little time is left for one.
    fn schedule(&mut self, now: Instant) {
        let left = DURATION.saturating_sub(now - self.started);
        self.due = (left >= ITI_MIN + Duration::from_millis(500)).then(|| {
            let iti = ITI_MIN + (ITI_MAX - ITI_MIN).mul_f64((self.random)());
            now + iti.min(left - Duration::from_millis(500))
        });
    }

    /// A click or a key.
    pub fn respond(&mut self, now: Instant) {
        if !self.running() {
            return;
        }
        match self.shown.take() {
            Some(at) => {
                self.rts.push((now - at).as_secs_f64() * 1000.0);
                self.feedback = Feedback::None;
                self.schedule(now);
            }
            None => {
                self.false_starts += 1;
                self.feedback = Feedback::TooFast;
            }
        }
    }

    /// When something next happens: a dot, the clock's next second, the end.
    pub fn deadline(&self, now: Instant) -> Option<Instant> {
        if !self.running() {
            return None;
        }
        let into = now.saturating_duration_since(self.started);
        let next_second = self.started + Duration::from_secs(into.as_secs() + 1);
        [self.due, Some(next_second), Some(self.started + DURATION)]
            .into_iter()
            .flatten()
            .min()
    }

    /// Shows the dot that fell due; at the end, the results to post.
    pub fn tick(&mut self, now: Instant) -> Option<Request> {
        if !self.running() {
            return None;
        }
        if now - self.started >= DURATION {
            self.phase = Phase::Done;
            self.due = None;
            self.shown = None;
            let s = stats(&self.rts);
            let finished = chrono::Utc::now().timestamp();
            let body = json!({
                "duration_secs": DURATION.as_secs(),
                "stimulus_count": self.stimuli,
                "response_count": s.response_count,
                "mean_rt_ms": s.mean_rt_ms,
                "median_rt_ms": s.median_rt_ms,
                "slowest10_rt_ms": s.slowest10_rt_ms,
                "lapse_count": s.lapse_count,
                "false_start_count": self.false_starts,
                // The daemon fills it from the latest band powers.
                "fatigue_idx": null,
                "started_at": finished - DURATION.as_secs() as i64,
                "finished_at": finished,
            });
            self.result = Some((s, self.false_starts));
            return Some(Request::post("/v1/validation/pvt", body));
        }
        if self.due.is_some_and(|d| now >= d) {
            self.due = None;
            self.shown = Some(now);
            self.stimuli += 1;
            self.feedback = Feedback::Go;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_as_the_web_computes_them() {
        assert_eq!(stats(&[]).mean_rt_ms, 0.0);
        let s = stats(&[300.0, 200.0, 600.0, 250.0]);
        assert_eq!(s.median_rt_ms, 300.0, "upper middle");
        assert_eq!(s.lapse_count, 1);
        assert_eq!(s.slowest10_rt_ms, 600.0, "under ten trials: the slowest");
        let ten: Vec<f64> = (1..=10).map(|i| i as f64 * 100.0).collect();
        assert_eq!(stats(&ten).slowest10_rt_ms, 1000.0);
        assert_eq!(stats(&ten).mean_rt_ms, 550.0);
    }

    #[test]
    fn a_run_times_answers_from_the_dot_and_posts_at_the_end() {
        let t0 = Instant::now();
        let mut p = Pvt {
            random: || 0.0,
            ..Pvt::default()
        };
        p.start(t0);
        assert_eq!(p.deadline(t0), Some(t0 + Duration::from_secs(1)), "the clock first");
        p.respond(t0 + Duration::from_millis(500));
        assert_eq!((p.false_starts, p.feedback), (1, Feedback::TooFast));
        assert!(p.tick(t0 + Duration::from_secs(2)).is_none());
        assert!(p.dot());
        p.respond(t0 + Duration::from_millis(2_250));
        assert_eq!(p.rts, [250.0]);
        assert!(!p.dot());
        let sent = p.tick(t0 + DURATION);
        assert!(matches!(
            &sent,
            Some(Request::Call { path, body, .. })
                if path == "/v1/validation/pvt" && body["response_count"] == 1 && body["false_start_count"] == 1
        ));
        assert_eq!(p.phase, Phase::Done);
        assert!(p.deadline(t0 + DURATION).is_none());
    }

    #[test]
    fn no_dot_too_close_to_the_end() {
        let t0 = Instant::now();
        let mut p = Pvt {
            random: || 0.99,
            ..Pvt::default()
        };
        p.start(t0);
        p.schedule(t0 + DURATION - Duration::from_secs(2));
        assert!(p.due.is_none());
    }
}
