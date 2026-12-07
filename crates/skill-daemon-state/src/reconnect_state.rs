use serde::Serialize;

/// Maximum number of automatic reconnect attempts before giving up.
pub const MAX_RETRY_ATTEMPTS: u32 = 12;

/// Consecutive connect failures with the *same* error after which reconnecting
/// stops early. A failure that repeats word for word is not a headset waking
/// up; retrying it the full budget only buries the reason (issue #112 logged
/// 30+ identical failures in three minutes).
pub const SAME_ERROR_GIVE_UP: u32 = 4;

#[derive(Clone, Debug, Default, Serialize)]
pub struct ReconnectState {
    pub pending: bool,
    pub attempt: u32,
    pub countdown: u32,
    /// The last connect error, kept so giving up can say why.
    #[serde(skip)]
    pub last_error: Option<String>,
    /// How many failures in a row ended with `last_error`.
    #[serde(skip)]
    pub same_error_streak: u32,
}

impl ReconnectState {
    /// Record a failed connect.
    pub fn record_failure(&mut self, error: &str) {
        if self.last_error.as_deref() == Some(error) {
            self.same_error_streak += 1;
        } else {
            self.last_error = Some(error.to_owned());
            self.same_error_streak = 1;
        }
    }

    /// Forget past failures: a connect succeeded, or reconnecting stopped.
    pub fn clear_failures(&mut self) {
        self.last_error = None;
        self.same_error_streak = 0;
    }

    /// Whether the same error has repeated often enough to stop retrying.
    pub fn failing_identically(&self) -> bool {
        self.same_error_streak >= SAME_ERROR_GIVE_UP
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_failures_trip_and_a_different_one_resets() {
        let mut rc = ReconnectState::default();
        for _ in 0..SAME_ERROR_GIVE_UP - 1 {
            rc.record_failure("GATT connect: refused");
        }
        assert!(!rc.failing_identically());
        // A new reason means something changed: start counting again.
        rc.record_failure("timed out");
        assert_eq!(rc.same_error_streak, 1);
        for _ in 0..SAME_ERROR_GIVE_UP {
            rc.record_failure("GATT connect: refused");
        }
        assert!(rc.failing_identically());
        rc.clear_failures();
        assert!(!rc.failing_identically());
        assert_eq!(rc.last_error, None);
    }
}
