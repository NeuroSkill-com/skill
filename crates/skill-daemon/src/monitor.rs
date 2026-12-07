// SPDX-License-Identifier: GPL-3.0-only
//! Status monitor — device health (battery, electrodes, data flow) warnings.
//!
//! Previously lived in the Tauri builds' `background.rs` (`spawn_daemon_status_poll`).
//! Now runs daemon-side: every second it assesses the connected device
//! (`skill_daemon_common::device_health`), keeps the verdict in
//! `AppState::device_health` for chat, broadcasts a `DeviceHealth` event when
//! the set of problems changes, and raises a toast with concrete advice for
//! each new problem. Nothing here stops a recording.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde::Serialize;
use skill_daemon_common::device_health::{DeviceHealth, HealthIssue, HealthTracker, Severity};
use tracing::info;

use crate::state::AppState;

/// Don't toast the same problem again within this window (a flickering
/// electrode would otherwise toast every few seconds).
const TOAST_REPEAT_AFTER: Duration = Duration::from_secs(10 * 60);

#[derive(Serialize)]
struct ToastEvent {
    level: &'static str,
    title: String,
    message: String,
}

/// Decides which issues deserve a toast right now.
#[derive(Default)]
pub(crate) struct ToastGate {
    last: HashMap<String, Instant>,
}

impl ToastGate {
    /// Issues that are new, or last toasted longer than [`TOAST_REPEAT_AFTER`] ago.
    pub(crate) fn due<'a>(&mut self, health: &'a DeviceHealth, now: Instant) -> Vec<&'a HealthIssue> {
        let mut out = Vec::new();
        for issue in &health.issues {
            let key = format!("{}:{}", issue.code, issue.channels.join(","));
            let fresh = self
                .last
                .get(&key)
                .is_none_or(|t| now.saturating_duration_since(*t) >= TOAST_REPEAT_AFTER);
            if fresh {
                self.last.insert(key, now);
                out.push(issue);
            }
        }
        out
    }
}

fn toast_title(code: &str) -> &'static str {
    match code {
        "battery_low" => "Low battery",
        "battery_critical" => "Battery critically low",
        "no_signal" => "No signal on an electrode",
        "poor_contact" => "Poor electrode contact",
        "faulty_electrodes" => "Faulty electrodes",
        "intermittent_contact" => "Electrode keeps cutting out",
        "fair_contact" => "Electrode contact could be better",
        "no_usable_channels" => "No usable EEG signal",
        "reference_suspect" => "Check the reference electrode",
        "data_stalled" => "EEG data stopped",
        "samples_short" => "EEG samples going missing",
        "device_error" => "Device error",
        _ => "Device check",
    }
}

fn toast_for(issue: &HealthIssue) -> ToastEvent {
    let level = match issue.severity {
        Severity::Critical => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
    };
    if let Some((title, message)) = issue_words(issue) {
        return ToastEvent { level, title, message };
    }
    ToastEvent {
        level,
        title: toast_title(&issue.code).into(),
        message: format!("{} {}", issue.message, issue.advice).trim().to_string(),
    }
}

/// `issue` in the app's language: its title, and a short body with its
/// electrodes and number (a percentage, seconds) put in — `None` where it
/// has no words of its own (the English message and advice stand).
pub(crate) fn issue_words(issue: &HealthIssue) -> Option<(String, String)> {
    let (title_key, body_key) = (
        format!("health.{}.title", issue.code),
        format!("health.{}.body", issue.code),
    );
    let lang = skill_i18n::language();
    let known = |k: &str| {
        skill_i18n::lookup(&lang, k)
            .or_else(|| skill_i18n::lookup("en", k))
            .is_some()
    };
    if !(known(&title_key) && known(&body_key)) {
        return None;
    }
    let n = first_number(&issue.message).unwrap_or_default();
    let ch = issue.channels.join(", ");
    Some((
        skill_i18n::t(&title_key),
        skill_i18n::tf(&body_key, &[("ch", ch.as_str()), ("n", n.as_str())]),
    ))
}

/// The device check under a chat reply, in the app's language: each problem
/// with what to do (`detailed`), else as a one-line reminder of it.
pub(crate) fn chat_notice(health: &skill_daemon_common::device_health::DeviceHealth, detailed: bool) -> Option<String> {
    if health.issues.is_empty() {
        return None;
    }
    let fallback = skill_i18n::t("health.notice.device");
    let name = health.device_name.as_deref().unwrap_or(&fallback);
    let mut out = format!("**{}**", skill_i18n::tf("health.notice.title", &[("name", name)]));
    for issue in &health.issues {
        let icon = match issue.severity {
            Severity::Critical => "🔴",
            Severity::Warning => "🟠",
            Severity::Info => "ℹ️",
        };
        let line = match issue_words(issue) {
            Some((_, body)) if detailed => body,
            Some((title, _)) if issue.channels.is_empty() => title,
            Some((title, _)) => format!("{title} ({})", issue.channels.join(", ")),
            None if detailed && !issue.advice.is_empty() => format!("{} {}", issue.message, issue.advice),
            None => issue.message.clone(),
        };
        out.push_str(&format!("\n- {icon} {line}"));
    }
    let (total, usable) = (health.total_channels, health.usable_channels.len());
    match health.analysis_limit {
        Some(limit) if total > limit => out.push_str(&format!(
            "\n- {}",
            skill_i18n::tf(
                "health.notice.limit",
                &[
                    ("limit", &limit.to_string()),
                    ("total", &total.to_string()),
                    ("usable", &health.analysed_channels.to_string()),
                ],
            )
        )),
        _ if total > 0 && usable < total => out.push_str(&format!(
            "\n- {}",
            skill_i18n::tf(
                "health.notice.using",
                &[("n", &usable.to_string()), ("total", &total.to_string())]
            )
        )),
        _ => {}
    }
    Some(out)
}

/// The first number in `text` ("Battery is low (18%)." → "18").
fn first_number(text: &str) -> Option<String> {
    let start = text.find(|c: char| c.is_ascii_digit())?;
    let n: String = text[start..].chars().take_while(|c| c.is_ascii_digit()).collect();
    Some(n)
}

/// The virtual LSL source can simulate a battery; report it as the device's.
/// With no simulated battery it reports 0 (unknown), like any LSL stream —
/// otherwise removing the simulation left the last reading stuck.
fn apply_virtual_battery(state: &AppState) {
    let Ok(src) = state.lsl_virtual_source.lock() else {
        return;
    };
    let Some(src) = src.as_ref() else { return };
    let pct = src.battery_percent().unwrap_or(0.0);
    if let Ok(mut s) = state.status.lock() {
        if s.state == "connected" && s.device_name.as_deref() == Some(skill_lsl::VIRTUAL_STREAM_NAME) {
            s.battery = pct as f32;
        }
    }
}

// ── Background loop ─────────────────────────────────────────────────────────

/// Spawn a background task that assesses device health and broadcasts
/// `DeviceHealth` events and advice toasts.
pub fn spawn_status_monitor(state: AppState) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(3)).await;

        // SKILL_PERSISTENT_FAULT_SECS shortens the "persistent fault" window
        // for scenario tests (default 5 min).
        let tracker = HealthTracker::new().with_analysis_limit(skill_constants::EEG_CHANNELS);
        let mut tracker = match std::env::var("SKILL_PERSISTENT_FAULT_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
        {
            Some(secs) => tracker.with_persistent_after(Duration::from_secs(secs)),
            None => tracker,
        };
        let mut toasts = ToastGate::default();

        // Health is assessed every second (a loose electrode drops out for a
        // second or two at a time); the status broadcast stays at every 3 s.
        let mut tick: u64 = 0;
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            tick += 1;
            state.record_task_heartbeat("status-monitor", 0);

            apply_virtual_battery(&state);
            let status = match state.status.lock() {
                Ok(s) => s.clone(),
                Err(_) => continue,
            };

            let now = Instant::now();
            let health = tracker.observe(&status, now);
            let changed = match state.device_health.lock() {
                Ok(mut cur) => {
                    let changed = cur.fingerprint() != health.fingerprint() || cur.connected != health.connected;
                    *cur = health.clone();
                    changed
                }
                Err(_) => false,
            };
            if changed {
                state.broadcast("DeviceHealth", &health);
            }
            for issue in toasts.due(&health, now) {
                info!("[monitor] device health: {} — {}", issue.code, issue.message);
                state.broadcast("toast", toast_for(issue));
            }

            if status.state == "connected" && tick.is_multiple_of(3) {
                // Broadcast periodic status so WS clients stay up to date.
                state.broadcast("status", &status);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn health(issues: &[(&str, &[&str])]) -> DeviceHealth {
        DeviceHealth {
            connected: true,
            issues: issues
                .iter()
                .map(|(code, ch)| HealthIssue {
                    code: (*code).into(),
                    severity: Severity::Warning,
                    message: "m".into(),
                    advice: "a".into(),
                    channels: ch.iter().map(|c| c.to_string()).collect(),
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn toasts_once_per_problem_then_again_after_the_repeat_window() {
        let mut gate = ToastGate::default();
        let t0 = Instant::now();
        let h = health(&[("no_signal", &["AF7"])]);
        assert_eq!(gate.due(&h, t0).len(), 1);
        assert!(gate.due(&h, t0 + Duration::from_secs(30)).is_empty());
        assert_eq!(gate.due(&h, t0 + TOAST_REPEAT_AFTER).len(), 1);
    }

    #[test]
    fn a_different_electrode_or_problem_toasts_immediately() {
        let mut gate = ToastGate::default();
        let t0 = Instant::now();
        gate.due(&health(&[("no_signal", &["AF7"])]), t0);
        assert_eq!(gate.due(&health(&[("no_signal", &["AF7", "TP9"])]), t0).len(), 1);
        assert_eq!(gate.due(&health(&[("battery_low", &[])]), t0).len(), 1);
    }

    /// Samples going missing: the share lost in the words, not the rates.
    #[test]
    fn missing_samples_are_toasted_as_a_share() {
        let t = toast_for(&HealthIssue {
            code: "samples_short".into(),
            severity: Severity::Warning,
            message: "4% of the EEG samples are not arriving (245 a second of 256).".into(),
            advice: "Keep the device close.".into(),
            channels: vec![],
        });
        assert_eq!(t.level, "warning");
        assert_eq!(t.title, "EEG samples going missing");
        assert!(
            t.message.starts_with("4% of the samples are not arriving."),
            "{}",
            t.message
        );
    }

    #[test]
    fn toast_carries_message_and_advice() {
        let t = toast_for(&HealthIssue {
            code: "battery_critical".into(),
            severity: Severity::Critical,
            message: "Battery is critically low (8%).".into(),
            advice: "Charge it now.".into(),
            channels: vec![],
        });
        assert_eq!(t.level, "error");
        assert_eq!(t.title, "Battery critically low");
        assert_eq!(
            t.message,
            "8% left. Charge it now: the recording stops when it runs out."
        );
        let t = toast_for(&HealthIssue {
            code: "no_signal".into(),
            severity: Severity::Warning,
            message: "No signal on AF7, TP9.".into(),
            advice: "Wet the sensors.".into(),
            channels: vec!["AF7".into(), "TP9".into()],
        });
        assert_eq!(
            t.message,
            "No signal on AF7, TP9. Adjust the headset so those sensors touch your skin."
        );
        // (a problem with no words of its own: its message and advice as they are)
        let t = toast_for(&HealthIssue {
            code: "something_new".into(),
            severity: Severity::Warning,
            message: "Something new.".into(),
            advice: "Do this.".into(),
            channels: vec![],
        });
        assert_eq!(t.message, "Something new. Do this.");
    }
}
