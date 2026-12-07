// SPDX-License-Identifier: GPL-3.0-only
//! Reconnect state machine and background loop.
//!
//! Previously lived in the Tauri builds' `lifecycle.rs` / `background.rs` files.
//! Now daemon-authoritative: the daemon owns the reconnect countdown, backoff
//! schedule, and retry trigger.  The app subscribes to `"reconnect-state"`
//! events via WebSocket.

use std::sync::{Arc, Mutex};

use tracing::{info, warn};

use crate::state::AppState;
pub use skill_daemon_state::reconnect_state::{ReconnectState, MAX_RETRY_ATTEMPTS};

/// Continuous reconnect cadence (seconds) used by the auto-reconnect loop.
const AUTO_RECONNECT_CADENCE_SECS: u32 = 3;

// ── Pure decision logic ─────────────────────────────────────────────────────

/// Reconnect backoff: 1 s → 2 s → 3 s → 5 s, then stays at 5 s.
#[allow(dead_code)]
pub fn retry_delay_secs(attempt: u32) -> u32 {
    match attempt {
        0 => 1,
        1 => 2,
        2 => 3,
        _ => 5,
    }
}

/// What to show when reconnecting gives up: the error that kept happening,
/// and, for a Bluetooth one, what usually clears it. "Reconnect failed after
/// multiple attempts" alone left the user nothing to act on.
pub fn give_up_message(attempts: u32, last_error: Option<&str>, identical: bool) -> String {
    let Some(error) = last_error else {
        return "Reconnect failed after multiple attempts".to_string();
    };
    let head = if identical {
        format!("Connecting kept failing the same way ({attempts} attempts): {error}")
    } else {
        format!("Reconnect failed after {attempts} attempts: {error}")
    };
    let lower = error.to_ascii_lowercase();
    let bluetooth = ["gatt", "bluetooth", "ble ", "service discovery", "hresult"]
        .iter()
        .any(|k| lower.contains(k));
    if bluetooth {
        format!(
            "{head}. Close any other app that may be connected to the headset, \
             turn Bluetooth off and on, then connect again."
        )
    } else {
        head
    }
}

/// A connect is always owned by a session task, so device state "connecting"
/// with no live `session_handle` means the attempt that set it is gone.
///
/// See the call site for why this matters: `eval_reconnect_tick` waits while the
/// state is "connecting", so a stale value stops reconnecting altogether without
/// ever reaching the give-up branch.
pub fn is_stale_connecting(device_state: &str, has_session: bool) -> bool {
    device_state == "connecting" && !has_session
}

/// Outcome of one reconnect-tick evaluation.
#[derive(Debug, PartialEq)]
pub struct ReconnectAction {
    pub countdown: u32,
    pub attempt: u32,
    pub should_emit: bool,
    pub trigger_retry: bool,
}

/// Pure state-machine step for the auto-reconnect countdown.
pub fn eval_reconnect_tick(pending: bool, state: &str, countdown: u32, attempt: u32) -> ReconnectAction {
    if !pending {
        let dirty = countdown != 0 || attempt != 0;
        return ReconnectAction {
            countdown: 0,
            attempt: 0,
            should_emit: dirty,
            trigger_retry: false,
        };
    }

    if state == "connected" {
        let dirty = countdown != 0 || attempt != 0;
        return ReconnectAction {
            countdown: 0,
            attempt: 0,
            should_emit: dirty,
            trigger_retry: false,
        };
    }

    if state == "bt_off" || state == "connecting" || state == "scanning" {
        return ReconnectAction {
            countdown,
            attempt,
            should_emit: false,
            trigger_retry: false,
        };
    }

    // Disconnected + reconnect enabled: run the countdown.
    let new_countdown = if countdown == 0 {
        AUTO_RECONNECT_CADENCE_SECS
    } else {
        countdown.saturating_sub(1)
    };

    let trigger = new_countdown == 0;
    let new_attempt = if trigger { attempt.saturating_add(1) } else { attempt };

    ReconnectAction {
        countdown: new_countdown,
        attempt: new_attempt,
        should_emit: true,
        trigger_retry: trigger,
    }
}

// ── Background loop ─────────────────────────────────────────────────────────

/// Spawn the reconnect background loop that ticks every second.
pub fn spawn_reconnect_loop(state: AppState, reconnect: Arc<Mutex<ReconnectState>>) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;

        // Consecutive ticks seen in "connecting" with no live session. See the
        // stale-state check below.
        let mut connecting_without_session: u32 = 0;
        /// A connect takes ~250 ms on the fast path and a few seconds on a
        /// scan, so 15 s of "connecting" with no session task is not slowness.
        const STALE_CONNECTING_TICKS: u32 = 15;

        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            state.record_task_heartbeat("reconnect", 0);

            // Skip reconnect attempts in test mode.
            if state.test_mode.load(std::sync::atomic::Ordering::Relaxed) {
                continue;
            }

            // ── Unwedge a stale "connecting" ────────────────────────────────
            //
            // `eval_reconnect_tick` deliberately waits while the device state is
            // "connecting" — a connect is already in flight, so retrying would
            // race it. That makes the whole state machine dependent on something
            // else moving the state off "connecting", and one path does not:
            // `spawn_device_session`'s failure arm only resets the state when
            // `still_current` holds (the status target still matches the target
            // it was asked for). When a later attempt has rewritten the target,
            // an older failing attempt leaves "connecting" behind and nothing
            // ever clears it. The reconnect loop then waits forever: no further
            // attempts, and never the "giving up" branch either, so the log goes
            // silent with the device stuck mid-reconnect.
            //
            // github.com/NeuroSkill-com/skill#89 bug 2 reported exactly this and
            // read it as "gives up after 4 attempts". The budget is 12 and was
            // never reached; the loop had stopped asking.
            //
            // A connect is always owned by a session task, so "connecting" with
            // no `session_handle` for this long means the attempt is gone.
            {
                let device_state_now = state.status.lock().map(|s| s.state.clone()).unwrap_or_default();
                let has_session = state.session_handle.lock().map(|h| h.is_some()).unwrap_or(false);

                if is_stale_connecting(&device_state_now, has_session) {
                    connecting_without_session += 1;
                    if connecting_without_session >= STALE_CONNECTING_TICKS {
                        warn!(
                            ticks = connecting_without_session,
                            "[reconnect] state stuck in 'connecting' with no session task — \
                             treating as disconnected so reconnect can resume"
                        );
                        if let Ok(mut s) = state.status.lock() {
                            s.state = "disconnected".to_string();
                        }
                        connecting_without_session = 0;
                    }
                } else {
                    connecting_without_session = 0;
                }
            }

            let (device_state, action) = {
                let rc = reconnect.lock().unwrap_or_else(|e| e.into_inner());
                let device_state = state.status.lock().map(|s| s.state.clone()).unwrap_or_default();
                let action = eval_reconnect_tick(rc.pending, &device_state, rc.countdown, rc.attempt);
                (device_state, action)
            };

            // Give up after MAX_RETRY_ATTEMPTS, or sooner when every attempt
            // fails with the same error.
            let identical = reconnect.lock().map(|rc| rc.failing_identically()).unwrap_or(false);
            if (action.attempt >= MAX_RETRY_ATTEMPTS || identical) && action.trigger_retry {
                let mut rc = reconnect.lock().unwrap_or_else(|e| e.into_inner());
                let message = give_up_message(rc.attempt, rc.last_error.as_deref(), identical);
                info!("[reconnect] giving up after {} attempts: {message}", rc.attempt);
                rc.pending = false;
                rc.attempt = 0;
                rc.countdown = 0;
                rc.clear_failures();
                drop(rc);

                // Update status to reflect giving up.
                if let Ok(mut s) = state.status.lock() {
                    s.retry_attempt = 0;
                    s.retry_countdown_secs = 0;
                    s.state = "disconnected".to_string();
                    s.device_error = Some(message);
                }
                state.broadcast("status", &*state.status.lock().unwrap_or_else(|e| e.into_inner()));
                state.broadcast("reconnect-state", ReconnectState::default());
                continue;
            }

            // Apply the tick result.
            {
                let mut rc = reconnect.lock().unwrap_or_else(|e| e.into_inner());
                rc.countdown = action.countdown;
                rc.attempt = action.attempt;
            }

            // Update status fields so polling clients also see countdown.
            if let Ok(mut s) = state.status.lock() {
                s.retry_countdown_secs = action.countdown;
                s.retry_attempt = action.attempt;
            }

            if action.should_emit {
                let rc = reconnect.lock().unwrap_or_else(|e| e.into_inner()).clone();
                state.broadcast("reconnect-state", &rc);
                state.broadcast("status", &*state.status.lock().unwrap_or_else(|e| e.into_inner()));
            }

            if action.trigger_retry {
                info!(
                    "[reconnect] attempt #{} — triggering retry (state={device_state})",
                    action.attempt
                );
                // Trigger a session start for the last-targeted device.
                // Prefer target_id (set when the user explicitly connects a
                // device) over paired_devices.first() so that reconnect
                // retries the device the user actually chose.
                let target = state.status.lock().ok().and_then(|s| {
                    s.target_id
                        .clone()
                        .or_else(|| s.paired_devices.first().map(|d| d.id.clone()))
                });
                if let Some(target_id) = target {
                    crate::util::spawn_session_for_target(&state, Some(&target_id));
                }
            }
        }
    });
}

// ── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// github.com/NeuroSkill-com/skill#112: giving up said only "Reconnect
    /// failed after multiple attempts", hiding the error that kept recurring.
    #[test]
    fn give_up_message_carries_the_error_and_a_bluetooth_hint() {
        let m = give_up_message(4, Some("Muse connect: GATT connect failed after 3 attempt(s)"), true);
        assert!(m.contains("kept failing the same way (4 attempts)"), "{m}");
        assert!(m.contains("GATT connect failed"), "{m}");
        assert!(m.contains("turn Bluetooth off and on"), "{m}");

        // Not Bluetooth: no advice that would not apply.
        let m = give_up_message(12, Some("LSL stream not found"), false);
        assert_eq!(m, "Reconnect failed after 12 attempts: LSL stream not found");

        // Nothing recorded: the old wording.
        assert_eq!(
            give_up_message(12, None, false),
            "Reconnect failed after multiple attempts"
        );
    }

    /// github.com/NeuroSkill-com/skill#89 bug 2: a failing connect could leave
    /// the device state at "connecting" forever, and `eval_reconnect_tick` waits
    /// in that state — so reconnecting stopped without ever reaching the
    /// give-up branch. It read as "gave up after 4 attempts" when the budget is
    /// 12 and was never spent.
    #[test]
    fn stale_connecting_is_detected_only_without_a_session() {
        // The wedged case: nothing owns the connect any more.
        assert!(is_stale_connecting("connecting", false));

        // A connect genuinely in flight must NOT be disturbed — retrying under
        // it is the race the "connecting" wait exists to avoid.
        assert!(!is_stale_connecting("connecting", true));

        // No other state is affected, with or without a session.
        for st in ["disconnected", "connected", "scanning", "bt_off", ""] {
            assert!(!is_stale_connecting(st, false), "{st} misread as stale");
            assert!(!is_stale_connecting(st, true), "{st} misread as stale");
        }
    }

    /// The wait-on-"connecting" behaviour the watchdog compensates for: proof
    /// that a stuck value really does stop retries rather than slow them.
    #[test]
    fn tick_never_retries_while_state_is_connecting() {
        for attempt in 0..MAX_RETRY_ATTEMPTS + 2 {
            let action = eval_reconnect_tick(true, "connecting", 0, attempt);
            assert!(
                !action.trigger_retry,
                "attempt {attempt} triggered a retry while connecting"
            );
        }
        // Whereas "disconnected" does make progress, so the wait is specific to
        // "connecting" rather than the tick being inert in general.
        let progressing = eval_reconnect_tick(true, "disconnected", 0, 0);
        assert!(
            progressing.trigger_retry || progressing.countdown > 0,
            "disconnected should either retry or arm a countdown, got {progressing:?}"
        );
    }

    #[test]
    fn backoff_schedule_1_2_3_5() {
        assert_eq!(retry_delay_secs(0), 1);
        assert_eq!(retry_delay_secs(1), 2);
        assert_eq!(retry_delay_secs(2), 3);
        assert_eq!(retry_delay_secs(3), 5);
    }

    #[test]
    fn backoff_capped_at_5s() {
        for attempt in 3u32..=100 {
            assert_eq!(retry_delay_secs(attempt), 5);
        }
    }

    #[test]
    fn reconnect_disabled_clears_counters() {
        let a = eval_reconnect_tick(false, "disconnected", 2, 5);
        assert_eq!(a.countdown, 0);
        assert_eq!(a.attempt, 0);
        assert!(a.should_emit);
        assert!(!a.trigger_retry);
    }

    #[test]
    fn reconnect_disabled_no_emit_when_already_zero() {
        let a = eval_reconnect_tick(false, "disconnected", 0, 0);
        assert!(!a.should_emit);
        assert!(!a.trigger_retry);
    }

    #[test]
    fn reconnect_connected_clears_counters() {
        let a = eval_reconnect_tick(true, "connected", 2, 3);
        assert_eq!(a.countdown, 0);
        assert_eq!(a.attempt, 0);
        assert!(a.should_emit);
        assert!(!a.trigger_retry);
    }

    #[test]
    fn reconnect_bt_off_passthrough() {
        let a = eval_reconnect_tick(true, "bt_off", 2, 1);
        assert_eq!(a.countdown, 2);
        assert_eq!(a.attempt, 1);
        assert!(!a.should_emit);
        assert!(!a.trigger_retry);
    }

    #[test]
    fn reconnect_disconnected_starts_countdown() {
        let a = eval_reconnect_tick(true, "disconnected", 0, 0);
        assert_eq!(a.countdown, AUTO_RECONNECT_CADENCE_SECS);
        assert!(!a.trigger_retry);
    }

    #[test]
    fn reconnect_fires_at_zero() {
        let a = eval_reconnect_tick(true, "disconnected", 1, 0);
        assert_eq!(a.countdown, 0);
        assert_eq!(a.attempt, 1);
        assert!(a.trigger_retry);
    }

    #[test]
    fn max_retry_attempts_is_reasonable() {
        let total: u32 = (0..MAX_RETRY_ATTEMPTS).map(retry_delay_secs).sum();
        assert!(total >= 30);
        assert!(total <= 120);
    }
}
