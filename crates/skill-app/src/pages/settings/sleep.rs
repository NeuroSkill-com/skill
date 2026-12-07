// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Sleep: sleeping hours, from a preset or set by hand, saved on
//! every change (as the web tab does). A port of SleepTab.svelte.

use serde_json::{Value, json};
use threers::ui::environment::Token;
use threers::ui::view::{HorizontalAlignment, hstack, inset_group, text, vstack};

use super::{Msg as SettingsMsg, TabData};
use crate::daemon::Request;
use crate::i18n::t;
use crate::pages::Action;
use crate::widgets::{self, El, muted_el};

pub const PATH: &str = "/v1/settings/sleep-config";
pub const TAG: &str = "settings.sleep";
/// What the time buttons move a time by.
pub const STEP_MINUTES: i32 = 15;

/// `(id, label key, bedtime, wake)`, as the web tab's PRESETS.
pub const PRESETS: [(&str, &str, &str, &str); 5] = [
    ("default", "presetDefault", "23:00", "07:00"),
    ("early_bird", "presetEarlyBird", "21:30", "05:30"),
    ("night_owl", "presetNightOwl", "01:00", "09:00"),
    ("short_sleeper", "presetShortSleeper", "00:00", "06:00"),
    ("long_sleeper", "presetLongSleeper", "22:00", "08:00"),
];

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Preset(usize),
    Bedtime(i32),
    Wake(i32),
}

/// `"HH:MM"` as minutes past midnight.
pub fn minutes(hhmm: &str) -> Option<i32> {
    let (h, m) = hhmm.split_once(':')?;
    let (h, m): (i32, i32) = (h.trim().parse().ok()?, m.trim().parse().ok()?);
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some(h * 60 + m)
}

pub fn hhmm(mins: i32) -> String {
    let m = mins.rem_euclid(24 * 60);
    format!("{:02}:{:02}", m / 60, m % 60)
}

/// Minutes asleep from `bed` to `wake`, across midnight when it must.
pub fn duration(bed: i32, wake: i32) -> i32 {
    (wake - bed).rem_euclid(24 * 60)
}

fn label_duration(mins: i32) -> String {
    crate::format::span(mins.max(0) as u64)
}

/// Applies `msg` to the config the daemon gave; returns the save to send.
pub fn update(data: &mut TabData, msg: &Msg) -> Vec<Request> {
    let Some(cfg) = data.value.as_mut().and_then(Value::as_object_mut) else {
        return vec![];
    };
    let get = |cfg: &serde_json::Map<String, Value>, k: &str, d: &str| {
        cfg.get(k)
            .and_then(Value::as_str)
            .and_then(minutes)
            .unwrap_or(minutes(d).unwrap_or(0))
    };
    match msg {
        Msg::Preset(i) => {
            let Some((id, _, bed, wake)) = PRESETS.get(*i) else {
                return vec![];
            };
            cfg.insert("bedtime".into(), json!(bed));
            cfg.insert("wake_time".into(), json!(wake));
            cfg.insert("preset".into(), json!(id));
        }
        Msg::Bedtime(delta) => {
            let v = get(cfg, "bedtime", "23:00") + delta;
            cfg.insert("bedtime".into(), json!(hhmm(v)));
            cfg.insert("preset".into(), json!("custom"));
        }
        Msg::Wake(delta) => {
            let v = get(cfg, "wake_time", "07:00") + delta;
            cfg.insert("wake_time".into(), json!(hhmm(v)));
            cfg.insert("preset".into(), json!("custom"));
        }
    }
    vec![Request::post(PATH, Value::Object(cfg.clone()))]
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Sleep(m))
}

pub fn view(data: &TabData) -> Vec<El> {
    let Some(cfg) = &data.value else {
        return vec![widgets::loading_el()];
    };
    let s = |k: &str| cfg.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let (bed_s, wake_s, preset) = (s("bedtime"), s("wake_time"), s("preset"));
    let (bed, wake) = (minutes(&bed_s).unwrap_or(23 * 60), minutes(&wake_s).unwrap_or(7 * 60));
    let span = duration(bed, wake);

    // The day, midnight to midnight, with the sleep span lit: two pieces
    // when it crosses midnight.
    let pct = |m: i32| m as f32 / (24.0 * 60.0) * 100.0;
    let pieces = if bed + span <= 24 * 60 {
        vec![(bed, span)]
    } else {
        vec![(bed, 24 * 60 - bed), (0, wake)]
    };
    let day = El::div("position: relative; height: 14px; border-radius: 7px; overflow: hidden; margin: 8px 0 2px")
        .fill_width()
        .background(Token::Separator)
        .children(pieces.into_iter().map(|(start, len)| {
            El::div(&format!(
                "position: absolute; top: 0; height: 14px; left: {}%; width: {}%",
                pct(start),
                pct(len)
            ))
            .background(Token::Accent)
        }));
    let ticks = hstack(0.0, ["00", "06", "12", "18", "24"].map(text))
        .css("justify-content: space-between; font-size: 11px")
        .fill_width()
        .foreground(Token::SecondaryText);

    let mut schedule = vec![
        hstack(
            widgets::Space::M,
            [
                text(label_duration(span)).css("font-size: 26px; font-weight: 700"),
                text(format!("{bed_s} — {wake_s}")).foreground(Token::SecondaryText),
            ],
        ),
        day,
        ticks,
    ];
    // Bedtime and wake-up, a quarter of an hour a step.
    for (label, value, at) in [
        (t("sleepSettings.bedtime"), &bed_s, Msg::Bedtime as fn(i32) -> Msg),
        (t("sleepSettings.wakeTime"), &wake_s, Msg::Wake as fn(i32) -> Msg),
    ] {
        schedule.push(widgets::setting_el(
            &label,
            None,
            "",
            widgets::stepper_el(value, Some(msg(at(-STEP_MINUTES))), Some(msg(at(STEP_MINUTES)))),
        ));
    }
    // The presets: cards to choose, the chosen one outlined in the accent.
    let presets = PRESETS.iter().enumerate().map(|(i, (id, key, b, w))| {
        let on = preset == *id;
        let name = t(&format!("sleepSettings.{key}"));
        hstack(
            widgets::Space::M,
            [
                vstack(
                    widgets::Space::XXS,
                    [
                        text(name.clone()).bold(),
                        muted_el(t(&format!("sleepSettings.{key}Desc"))),
                    ],
                )
                .alignment(HorizontalAlignment::Leading)
                .fill_width(),
                text(format!("{b} — {w}"))
                    .css("font-family: monospace")
                    .foreground(Token::SecondaryText)
                    .when(on, widgets::accent_text),
            ],
        )
        .modify(|e| widgets::choice(e, name, on, Some(msg(Msg::Preset(i)))))
    });

    vec![
        inset_group(t("sleepSettings.title"), schedule),
        inset_group(t("sleepSettings.presets"), presets),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_wrap_round_midnight() {
        assert_eq!(minutes("23:45"), Some(23 * 60 + 45));
        assert_eq!(minutes("24:00"), None);
        assert_eq!(hhmm(23 * 60 + 45 + 15), "00:00");
        assert_eq!(hhmm(-15), "23:45");
        assert_eq!(duration(minutes("23:00").unwrap(), minutes("07:00").unwrap()), 8 * 60);
        assert_eq!(duration(minutes("01:00").unwrap(), minutes("09:00").unwrap()), 8 * 60);
    }

    #[test]
    fn edits_keep_unknown_fields_and_save_the_whole_config() {
        let mut d = TabData {
            value: Some(json!({ "bedtime": "23:00", "wake_time": "07:00", "preset": "default", "future": 1 })),
            ..TabData::default()
        };
        let sent = update(&mut d, &Msg::Bedtime(-STEP_MINUTES));
        assert_eq!(
            sent,
            [Request::post(
                PATH,
                json!({ "bedtime": "22:45", "wake_time": "07:00", "preset": "custom", "future": 1 })
            )]
        );
        let sent = update(&mut d, &Msg::Preset(2));
        assert_eq!(
            sent,
            [Request::post(
                PATH,
                json!({ "bedtime": "01:00", "wake_time": "09:00", "preset": "night_owl", "future": 1 })
            )]
        );
        assert!(
            update(&mut TabData::default(), &Msg::Preset(0)).is_empty(),
            "nothing loaded: nothing sent"
        );
    }
}
