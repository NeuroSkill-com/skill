// SPDX-License-Identifier: GPL-3.0-only
//! Connecting to a paired device when it turns up: just paired, switched on,
//! back in range, or seen at last once Bluetooth was allowed. Only as it
//! turns up — one disconnected by hand stays so while it is there. Each
//! paired device can be told not to (`UserSettings::auto_connect_off`).
//!
//! An EmotiBit is worn beside an EEG device: it is recorded into that one's
//! session (see `session::companion`), and has one of its own only where no
//! EEG device is paired, or none turns up for a while ([`WAIT_SECS`]).

use std::collections::HashMap;
use std::time::Duration;

use axum::{extract::State, Json};
use skill_daemon_common::{ble_id, DiscoveredDeviceResponse, SessionControlRequest};
use tracing::info;

use crate::state::AppState;

const EVERY: Duration = Duration::from_secs(2);
/// Unseen for this long, a device has gone (it advertises now and then).
const GONE_SECS: u64 = 60;

/// How long a companion waits for an EEG device to be recorded beside.
const WAIT_SECS: u64 = 30;

/// The companions that turned up and wait for an EEG device's session, by
/// canonical id: the device, and since when.
#[derive(Default)]
struct Waiting(HashMap<String, (DiscoveredDeviceResponse, u64)>);

impl Waiting {
    /// `new` turned up, of which `wanted` is connected to at once; returns
    /// what has waited long enough. A session under way (`busy`) ends the
    /// waiting: what is recorded beside it is, and let go of by hand stays so.
    fn update(
        &mut self,
        new: Vec<DiscoveredDeviceResponse>,
        wanted: &[DiscoveredDeviceResponse],
        here: impl Fn(&str) -> bool,
        now: u64,
        busy: bool,
    ) -> Vec<DiscoveredDeviceResponse> {
        if busy || !wanted.is_empty() {
            self.0.clear();
            return vec![];
        }
        for d in new.into_iter().filter(|d| is_companion(&d.name)) {
            self.0.insert(ble_id::canonical_target(&d.id), (d, now));
        }
        self.0.retain(|id, _| here(id));
        let (done, left) = std::mem::take(&mut self.0)
            .into_iter()
            .partition(|(_, (_, since))| now.saturating_sub(*since) >= WAIT_SECS);
        self.0 = left;
        HashMap::into_values(done).map(|(d, _)| d).collect()
    }
}

/// The paired devices about, by canonical id: when each was last seen.
#[derive(Default)]
struct Present(HashMap<String, u64>);

impl Present {
    /// What is about now; returns the paired devices that were not.
    fn update(&mut self, devices: &[DiscoveredDeviceResponse], now: u64, busy: bool) -> Vec<DiscoveredDeviceResponse> {
        let mut new = vec![];
        for d in devices.iter().filter(|d| d.is_paired) {
            if now.saturating_sub(d.last_seen) > GONE_SECS {
                continue;
            }
            if self.0.insert(ble_id::canonical_target(&d.id), d.last_seen).is_none() {
                new.push(d.clone());
            }
        }
        if busy {
            // One connected does not advertise, nor is the list kept up for
            // it: it has not gone, so let go of by hand it is not new.
            self.0.values_mut().for_each(|seen| *seen = now);
            return new;
        }
        // Gone, or forgotten: new again when it comes back.
        self.0.retain(|id, seen| {
            now.saturating_sub(*seen) <= GONE_SECS
                && devices
                    .iter()
                    .any(|d| d.is_paired && ble_id::canonical_target(&d.id) == *id)
        });
        new
    }
}

/// Whether a device (by name or target) is one recorded alongside others.
pub(crate) fn is_companion(name: &str) -> bool {
    name.trim().to_lowercase().starts_with("emotibit")
}

/// Whether `id` is connected to when it turns up.
fn is_automatic(settings: &skill_settings::UserSettings, id: &str) -> bool {
    !settings.auto_connect_off.iter().any(|off| ble_id::same_device(off, id))
}

/// The companions of a session on `target` (a name or an id): none of one
/// that is a companion's own. Each with whether it is connected unasked.
pub(crate) fn companions_of(settings: &skill_settings::UserSettings, target: &str) -> Vec<(String, bool)> {
    let name = settings
        .paired
        .iter()
        .find(|d| ble_id::same_device(&d.id, target))
        .map_or(target, |d| d.name.as_str());
    if is_companion(name) {
        vec![]
    } else {
        companions(settings)
    }
}

/// The paired devices to record alongside a session, as connect targets.
fn companions(settings: &skill_settings::UserSettings) -> Vec<(String, bool)> {
    settings
        .paired
        .iter()
        .filter(|d| is_companion(&d.name))
        .map(|d| (d.name.clone(), is_automatic(settings, &d.id)))
        .collect()
}

/// Of what turned up, what to connect to: what is connected automatically,
/// and a companion only where no other such device is paired (it waits for
/// that one's session).
fn wanted(
    new: Vec<DiscoveredDeviceResponse>,
    settings: &skill_settings::UserSettings,
) -> Vec<DiscoveredDeviceResponse> {
    let others = settings
        .paired
        .iter()
        .any(|d| !is_companion(&d.name) && is_automatic(settings, &d.id));
    new.into_iter()
        .filter(|d| is_automatic(settings, &d.id) && !(others && is_companion(&d.name)))
        .collect()
}

/// Of what turned up, the one to connect to: the preferred, else a known EEG
/// headset, else the first.
fn choose(
    new: &[DiscoveredDeviceResponse],
    is_eeg: impl Fn(&DiscoveredDeviceResponse) -> bool,
) -> Option<&DiscoveredDeviceResponse> {
    new.iter()
        .find(|d| d.is_preferred)
        .or_else(|| new.iter().find(|d| is_eeg(d)))
        .or_else(|| new.first())
}

/// Watches for as long as the daemon runs.
pub(crate) async fn watch(state: AppState) {
    let mut present = Present::default();
    let mut waiting = Waiting::default();
    loop {
        let devices = state.devices.lock().map(|d| d.clone()).unwrap_or_default();
        let (busy, alone) = state
            .status
            .lock()
            .map(|s| {
                let busy = matches!(s.state.as_str(), "connected" | "connecting" | "scanning");
                // A session that is a companion's only.
                let names = [&s.target_display_name, &s.device_name, &s.target_name];
                (busy, busy && names.into_iter().flatten().any(|n| is_companion(n)))
            })
            .unwrap_or((true, false));
        let now = skill_daemon_state::util::now_unix_secs();
        let new = present.update(&devices, now, busy);
        let settings = crate::routes::settings_io::load_user_settings(&state);
        let at_once = wanted(new.clone(), &settings);
        let waited = waiting.update(new, &at_once, |id| present.0.contains_key(id), now, busy);
        // (told not to meanwhile, it does not)
        let waited = waited.into_iter().filter(|d| is_automatic(&settings, &d.id));
        let new: Vec<_> = at_once.into_iter().chain(waited).collect();
        // An EEG device takes a companion's own session over: the companion
        // is recorded alongside in the new one.
        let takes_over = alone && new.iter().any(|d| !is_companion(&d.name));
        let chosen = choose(&new, |d| crate::scanner::is_known_eeg_device(&state, d));
        if let Some(d) = chosen.filter(|_| !busy || takes_over) {
            info!(
                "[auto-connect] paired device {} ({}) is here — connecting",
                d.name, d.id
            );
            if takes_over {
                let _ = crate::handlers::control_cancel_session(State(state.clone())).await;
            }
            if let Ok(mut rc) = state.reconnect.lock() {
                rc.pending = true;
            }
            let target = Some(d.id.clone());
            let request = SessionControlRequest { target };
            let _ = crate::handlers::control_start_session(State(state.clone()), Json(request)).await;
        }
        tokio::time::sleep(EVERY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: &str, paired: bool, last_seen: u64) -> DiscoveredDeviceResponse {
        DiscoveredDeviceResponse {
            id: id.into(),
            name: id.into(),
            last_seen,
            last_rssi: 0,
            is_paired: paired,
            is_preferred: false,
            transport: "ble".into(),
        }
    }

    fn ids(new: &[DiscoveredDeviceResponse]) -> Vec<&str> {
        new.iter().map(|d| d.id.as_str()).collect()
    }

    #[test]
    fn a_device_turns_up_once_until_it_goes_and_comes_back() {
        let mut p = Present::default();
        assert!(
            p.update(&[device("ble:a", false, 100)], 100, false).is_empty(),
            "not paired"
        );
        assert_eq!(
            ids(&p.update(&[device("ble:a", true, 102)], 102, false)),
            ["ble:a"],
            "just paired"
        );
        assert!(
            p.update(&[device("ble:a", true, 104)], 104, false).is_empty(),
            "there already"
        );
        assert!(
            p.update(&[device("ble:a", true, 104)], 150, false).is_empty(),
            "quiet a while"
        );
        assert!(p.update(&[device("ble:a", true, 104)], 200, false).is_empty(), "gone");
        assert_eq!(
            ids(&p.update(&[device("ble:a", true, 210)], 210, false)),
            ["ble:a"],
            "back"
        );
    }

    #[test]
    fn one_let_go_of_by_hand_is_not_new() {
        let mut p = Present::default();
        p.update(&[device("ble:a", true, 100)], 100, false);
        // Connected for minutes: unseen, and out of the list.
        for now in [110, 200, 400] {
            assert!(p.update(&[], now, true).is_empty());
        }
        assert!(p.update(&[device("ble:a", true, 402)], 402, false).is_empty());
        // Switched off, then on: that is turning up.
        assert!(p.update(&[], 500, false).is_empty());
        assert_eq!(ids(&p.update(&[device("ble:a", true, 510)], 510, false)), ["ble:a"]);
    }

    #[test]
    fn forgotten_and_paired_again_it_turns_up_again() {
        let mut p = Present::default();
        p.update(&[device("ble:a", true, 100)], 100, false);
        assert!(p.update(&[device("ble:a", false, 102)], 102, false).is_empty());
        assert_eq!(p.update(&[device("ble:a", true, 104)], 104, false).len(), 1);
    }

    #[test]
    fn a_paired_emotibit_goes_alongside_unless_told_not_to() {
        let paired = |id: &str, name: &str| skill_settings::PairedDevice {
            id: id.into(),
            name: name.into(),
            last_seen: 0,
        };
        let mut s = skill_settings::UserSettings {
            paired: vec![paired("ble:m", "MuseS-8734"), paired("ble:e", "EmotiBit-BLE-0001010")],
            ..Default::default()
        };
        let emotibit = |on: bool| [("EmotiBit-BLE-0001010".to_string(), on)];
        assert_eq!(companions_of(&s, "ble:m"), emotibit(true));
        assert!(companions_of(&s, "ble:e").is_empty(), "not beside itself, by id");
        assert!(companions_of(&s, "EmotiBit-BLE-0001010").is_empty(), "nor by name");
        assert_eq!(companions(&s), emotibit(true));
        s.auto_connect_off = vec!["BLE:E".to_lowercase()];
        assert_eq!(companions(&s), emotibit(false), "there to ask for");
        // What turned up: the wristband waits where a headset is paired…
        let named = |id: &str, name: &str| DiscoveredDeviceResponse {
            name: name.into(),
            ..device(id, true, 1)
        };
        let both = || vec![named("ble:e", "EmotiBit-BLE-0001010"), named("ble:m", "MuseS-8734")];
        s.auto_connect_off.clear();
        assert_eq!(ids(&wanted(both(), &s)), ["ble:m"]);
        // … and has its own session where that one is not connected to.
        s.auto_connect_off = vec!["ble:m".into()];
        assert_eq!(ids(&wanted(both(), &s)), ["ble:e"]);
        s.auto_connect_off = vec!["ble:e".into()];
        assert!(is_automatic(&s, "ble:m") && !is_automatic(&s, "ble:e"));
    }

    #[test]
    fn a_companion_waits_a_while_then_goes_alone() {
        let e = DiscoveredDeviceResponse {
            name: "EmotiBit-1".into(),
            ..device("ble:e", true, 100)
        };
        let here = |_: &str| true;
        let mut w = Waiting::default();
        assert!(w.update(vec![e.clone()], &[], here, 100, false).is_empty(), "waits");
        assert!(w.update(vec![], &[], here, 120, false).is_empty());
        assert_eq!(ids(&w.update(vec![], &[], here, 130, false)), ["ble:e"]);
        assert!(w.update(vec![], &[], here, 300, false).is_empty(), "once only");
        // A session meanwhile: recorded beside it, and not again after.
        w.update(vec![e.clone()], &[], here, 400, false);
        w.update(vec![], &[], here, 410, true);
        assert!(w.update(vec![], &[], here, 500, false).is_empty());
        // A headset turned up too; or the companion went.
        w.update(vec![e.clone()], &[device("ble:m", true, 600)], here, 600, false);
        assert!(w.update(vec![], &[], here, 700, false).is_empty());
        w.update(vec![e], &[], here, 800, false);
        w.update(vec![], &[], |_| false, 810, false);
        assert!(w.update(vec![], &[], here, 900, false).is_empty());
    }

    #[test]
    fn the_preferred_then_a_headset_is_chosen() {
        let (emotibit, muse) = (device("ble:emotibit", true, 1), device("ble:muse", true, 1));
        let mut both = [emotibit, muse];
        let eeg = |d: &DiscoveredDeviceResponse| d.id.contains("muse");
        assert_eq!(choose(&both, eeg).map(|d| d.id.as_str()), Some("ble:muse"));
        both[0].is_preferred = true;
        assert_eq!(choose(&both, eeg).map(|d| d.id.as_str()), Some("ble:emotibit"));
        assert!(choose(&[], eeg).is_none());
    }
}
