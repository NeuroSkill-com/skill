// SPDX-License-Identifier: GPL-3.0-only
//! The body's signals beside the EEG (skin conductance, heart, skin
//! temperature, fNIRS): their names, how they are shown, and what they were
//! over a recording (`/v1/analysis/body`).

use serde_json::Value;
use threers::ui::environment::Token;
use threers::ui::view::{adaptive_grid, hstack, text};

use crate::i18n::t;
use crate::widgets::{self, El};

/// A signal: its id in the daemon, its unit, the decimals it is shown with,
/// and what a search starts from, its step, least and most (hundredths).
pub struct Signal {
    pub id: &'static str,
    pub unit: &'static str,
    pub digits: usize,
    pub from: i64,
    pub range: (i64, i64, i64),
}

const fn signal(id: &'static str, unit: &'static str, digits: usize, from: i64, range: (i64, i64, i64)) -> Signal {
    Signal {
        id,
        unit,
        digits,
        from,
        range,
    }
}

pub const SIGNALS: [Signal; 10] = [
    signal("eda_scl", "µS", 2, 500, (50, 0, 10_000)),
    signal("eda_scr_per_min", "/min", 1, 600, (100, 0, 6_000)),
    signal("eda_scr_amplitude", "µS", 2, 20, (5, 0, 1_000)),
    signal("eda_arousal", "σ", 2, 100, (25, -500, 500)),
    signal("eda", "µS", 2, 500, (50, 0, 10_000)),
    signal("heart_rate", "bpm", 0, 10_000, (500, 3_000, 22_000)),
    signal("spo2", "%", 0, 9_500, (100, 7_000, 10_000)),
    signal("temperature", "°C", 1, 3_300, (50, 2_000, 4_200)),
    signal("fnirs_oxy_left", "", 3, 2, (1, -100, 100)),
    signal("fnirs_oxy_right", "", 3, 2, (1, -100, 100)),
];

impl Signal {
    pub fn name(&self) -> String {
        t(&format!("app.body.{}", self.id))
    }

    /// `v` with its unit.
    pub fn shown(&self, v: f64) -> String {
        format!("{} {}", crate::format::decimal(v, self.digits), self.unit)
            .trim_end()
            .to_string()
    }
}

pub fn by_id(id: &str) -> Option<&'static Signal> {
    SIGNALS.iter().find(|s| s.id == id)
}

/// The summaries in an `/v1/analysis/body` answer, with their signals.
pub fn summaries(answer: &Value) -> impl Iterator<Item = (&'static Signal, &Value)> {
    answer["signals"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| Some((by_id(s["id"].as_str()?)?, s)))
}

/// A recording's body signals: the averages, then how they moved. Nothing
/// where none was measured.
pub fn view(answer: &Value) -> Vec<El> {
    let all: Vec<_> = summaries(answer).collect();
    if all.is_empty() {
        return vec![];
    }
    let mut out = vec![
        text(t("app.body.title")).bold(),
        adaptive_grid(
            140.0,
            widgets::Space::S,
            all.iter()
                .map(|(sig, s)| threers::ui::view::stat_tile(sig.shown(s["mean"].as_f64().unwrap_or(0.0)), sig.name())),
        ),
    ];
    for (sig, s) in &all {
        let values: Vec<f32> = s["points"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p[1].as_f64())
            .map(|v| v as f32)
            .collect();
        if values.len() < 2 {
            continue;
        }
        let range = widgets::extent(&values).unwrap_or_default();
        out.push(
            hstack(
                widgets::Space::M,
                [
                    text(sig.name())
                        .css("width: 150px; flex-shrink: 0; font-size: 12px")
                        .foreground(Token::SecondaryText)
                        .wraps(),
                    widgets::trend_el(sig.name(), values, 32.0, sig.id).fill_width(),
                    widgets::range_el(range),
                ],
            )
            .fill_width(),
        );
    }
    if all.iter().any(|(sig, _)| sig.id.starts_with("fnirs")) {
        out.push(widgets::muted_el(t("app.body.fnirsNote")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_have_their_units_and_unknown_signals_are_left_out() {
        assert_eq!(by_id("heart_rate").unwrap().shown(71.6), "72 bpm");
        assert_eq!(by_id("fnirs_oxy_left").unwrap().shown(0.0123), "0.012");
        let answer = json!({ "signals": [{ "id": "eda", "mean": 1.0, "points": [] }, { "id": "new" }] });
        let ids: Vec<&str> = summaries(&answer).map(|(s, _)| s.id).collect();
        assert_eq!(ids, ["eda"]);
        assert!(view(&json!({ "signals": [] })).is_empty());
    }
}
