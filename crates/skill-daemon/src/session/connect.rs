// SPDX-License-Identifier: GPL-3.0-only
//! Per-device connection logic — transport-specific setup (BLE, serial,
//! Cortex WS, PCAN) → `Box<dyn DeviceAdapter>` for the generic runner.

use skill_daemon_common::{ble_id, DeviceLogEntry};
use skill_devices::session::DeviceAdapter;
use tokio::sync::oneshot;
use tracing::{error, info, warn};

use super::connect_ble;
use super::connect_wired;
use super::runner::run_adapter_session;
use crate::session_runner::SessionHandle;
use crate::state::AppState;

/// Spawn a device session for the given target.  Returns a cancel handle.
pub fn spawn_device_session(state: AppState, target: String) -> Option<SessionHandle> {
    let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
    let state2 = state.clone();

    // The session body runs in its own task so the supervisor below can observe
    // it. Dropping this JoinHandle on the floor is what made
    // github.com/NeuroSkill-com/skill#89 invisible: the task panicked, nobody
    // ever awaited the `JoinError`, and the only evidence was a `/v1/status`
    // that said `connected` forever with no log line anywhere.
    let session_task = tokio::task::spawn(async move {
        if let Ok(mut s) = state2.status.lock() {
            let target_id = if target.contains(':') {
                Some(target.clone())
            } else {
                s.paired_devices.iter().find(|d| d.name == target).map(|d| d.id.clone())
            };
            let target_display_name = if target.contains(':') {
                s.paired_devices
                    .iter()
                    .find(|d| ble_id::same_device(&d.id, &target))
                    .map(|d| d.name.clone())
                    .or_else(|| Some(target.clone()))
            } else {
                Some(target.clone())
            };
            s.state = "connecting".into();
            s.target_name = Some(target.clone());
            s.target_id = target_id;
            s.target_display_name = target_display_name;
            s.device_error = None;
        }

        // ── Routing log ──────────────────────────────────────────────────
        // Produces: [devices] [session] routing: target=… kind=…
        // Visible in the device log and tracing output so connection
        // failures are easy to diagnose.
        let routed_kind = if target.starts_with("ble:") {
            // Same precedence the connect path uses, or the log says one thing
            // while routing does another for a device whose name identifies
            // nothing (a renamed Vital Neuro, say).
            service_kind_for(&state2, &target)
                .or_else(|| paired_name_for(&state2, &target).map(|name| infer_kind_from_target(&name)))
                .unwrap_or("ble-unknown")
        } else {
            infer_kind_from_target(&target)
        };
        push_device_log_static(
            &state2,
            "session",
            &format!("routing: target={target:?} kind={routed_kind}"),
        );
        info!(target = %target, kind = %routed_kind, "session routing");

        match connect_device(&state2, &target).await {
            Ok(adapter) => {
                if let Ok(mut rc) = state2.reconnect.lock() {
                    rc.clear_failures();
                }
                let adapter = with_companions(&state2, &target, adapter);
                run_adapter_session(state2.clone(), cancel_rx, adapter).await;
            }
            Err(e) => {
                // `{e:#}` keeps the whole anyhow chain. Plain `{e}` printed
                // only the outermost context ("Muse connect"), which hid the
                // Bluetooth backend's actual reason (issue #112).
                let e = format!("{e:#}");
                // A failed attempt while auto-reconnect still has budget left
                // is expected, not exceptional: a BLE headband that is asleep,
                // out of range, or still tearing down its previous link simply
                // is not connectable yet. Logging every one of those at ERROR
                // turned normal wake-up latency into a wall of red (7 ERROR
                // lines was a routine boot). Stay at WARN until the retry
                // budget is actually exhausted, then report it as an error.
                let retrying = state2
                    .reconnect
                    .lock()
                    .ok()
                    .map(|mut rc| {
                        rc.record_failure(&e);
                        rc.pending
                            && rc.attempt < skill_daemon_state::reconnect_state::MAX_RETRY_ATTEMPTS
                            && !rc.failing_identically()
                    })
                    .unwrap_or(false);
                if retrying {
                    warn!(%e, %target, "device connect failed — will retry");
                } else {
                    error!(%e, %target, "device connect failed");
                }
                push_device_log_static(
                    &state2,
                    "session",
                    &format!("connect failed: target={target:?} err={e}"),
                );
                // Only update state if this session is still the current one.
                // If the target changed (user connected a different device
                // while this connect was running), don't clobber their session.
                let still_current = state2
                    .status
                    .lock()
                    .ok()
                    .map(|s| s.target_id.as_deref() == Some(&target) || s.target_name.as_deref() == Some(&target))
                    .unwrap_or(true);
                if still_current {
                    if let Ok(mut s) = state2.status.lock() {
                        s.state = "disconnected".into();
                        s.device_error = Some(e);
                    }
                }
            }
        }
        if let Ok(mut slot) = state2.session_handle.lock() {
            *slot = None;
        }
    });

    // Supervisor: report how the session task actually ended.
    //
    // State correctness on a panic is handled inside `run_adapter_session` by
    // its `ExitGuard`, which runs while unwinding. This exists purely so the
    // panic is *visible* — otherwise the only symptom is a device that silently
    // stops working until the daemon is killed.
    let supervisor_state = state.clone();
    tokio::task::spawn(async move {
        match session_task.await {
            Ok(()) => {}
            Err(e) if e.is_panic() => {
                error!(panic = ?e, "session task panicked");
                push_device_log_static(&supervisor_state, "session", &format!("session task panicked: {e}"));
                // The guard has already cleared the device, but the handle slot
                // is set at the end of the task body, which the panic skipped.
                if let Ok(mut slot) = supervisor_state.session_handle.lock() {
                    *slot = None;
                }
            }
            Err(e) => {
                warn!(%e, "session task cancelled");
            }
        }
    });

    Some(SessionHandle { cancel_tx })
}

fn requires_pairing(target: &str) -> bool {
    let lower = target.to_ascii_lowercase();
    // LSL streams are logical network sources, not pairable hardware.
    // Iroh remote peers are pre-authenticated by the iroh tunnel (TOTP-paired).
    !(lower == "lsl" || lower.starts_with("lsl:") || lower.starts_with("peer:"))
}

fn is_paired(state: &AppState, target: &str) -> bool {
    state
        .status
        .lock()
        .ok()
        .map(|s| {
            s.paired_devices
                .iter()
                .any(|d| ble_id::same_device(&d.id, target) || d.name == target)
        })
        .unwrap_or(false)
}

async fn connect_device(state: &AppState, target: &str) -> anyhow::Result<Box<dyn DeviceAdapter>> {
    let lower = target.to_lowercase();

    // Defense-in-depth: session control endpoints already enforce pairing for
    // scanner/device targets. Keep the same invariant here in case connect
    // paths are called from future internal entry points.
    if requires_pairing(target) && !is_paired(state, target) {
        anyhow::bail!("Target device is not paired. Pair it first in Settings → Devices.");
    }

    // No BLE scan pause here any more.
    //
    // This used to set `ble_scan_paused` and sleep 400 ms before every
    // BLE-scanning connect. The reason was real: each btleplug crate opened its
    // own `CBCentralManager`, and on macOS two concurrent
    // `scanForPeripherals()` calls suppress the `didConnect:` delegate callback,
    // so `peripheral.connect()` hung forever.
    //
    // `patches/btleplug-0.11.9` removed the cause — every BLE consumer now goes
    // through one `webbluetooth::Bluetooth::shared()` session, so a second
    // manager cannot exist. One manager scanning while it connects is ordinary
    // CoreBluetooth usage. The pause cost 400 ms on every connect and the
    // scanner a 300 ms poll, for a hazard that is now unconstructible.
    connect_device_inner(state, target, &lower).await
}

/// Look up the human-readable name for a paired device ID from the daemon's
/// in-memory paired list.  Used to give BLE clients a specific name prefix so
/// they can use the fast event-driven `connect()` path (~250 ms) instead of
/// the fixed-sleep `scan_all()` path (3-5 s).
fn paired_name_for(state: &AppState, target: &str) -> Option<String> {
    state.status.lock().ok().and_then(|s| {
        s.paired_devices
            .iter()
            .find(|d| ble_id::same_device(&d.id, target))
            .map(|d| d.name.clone())
    })
}

/// The device-kind tag the scanner recognised from an advertised service
/// UUID, if it saw one.
///
/// Populated by the BLE listener while scanning, so this is empty for a device
/// that has not advertised since the daemon started — the paired name is still
/// the fallback.
fn service_kind_for(state: &AppState, target: &str) -> Option<&'static str> {
    state.ble_service_kinds.scan::<String, _>(.., |id, kind| {
        if ble_id::same_device(id, target) {
            std::ops::ControlFlow::Break(*kind)
        } else {
            std::ops::ControlFlow::Continue(())
        }
    })
}

/// Route a BLE target by the device kind the scanner recognised from an
/// advertised service UUID.
fn service_kind_route(state: &AppState, target: &str) -> Option<ConnectRoute> {
    let kind = service_kind_for(state, target)?;
    // `matching_connect_routes`, not `select_connect_route`: the latter
    // answers `Muse` for anything it does not recognise, which would turn a
    // tag with no route of its own into a silent misroute instead of letting
    // the paired name have its turn.
    matching_connect_routes(kind).into_iter().next()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConnectRoute {
    OpenBci,
    Cognionics,
    Emotiv,
    Ganglion,
    Lsl,
    Brainmaster,
    Brainbit,
    Neurosky,
    Neurosity,
    Brainvision,
    Neurofield,
    Gtec,
    Mw75,
    Idun,
    Awear,
    Vital,
    Mendi,
    Oura,
    Whoop,
    Emotibit,
    IrohRemote,
    AntNeuro,
    /// Recognised, but deliberately unsupported: the driver has been removed.
    ///
    /// This exists so a name we used to support fails loudly instead of
    /// falling through to `select_connect_route`'s `ConnectRoute::Muse`
    /// catch-all, which would hand a Hermes headset the Muse protocol.  A
    /// user who paired one on an older build still has it in
    /// `status.paired_devices`, so the name still reaches routing.
    Removed(&'static str),
    Muse,
}

type ConnectPredicate = fn(&str) -> bool;

fn is_openbci(s: &str) -> bool {
    s == "openbci" || s.starts_with("usb:")
}
fn is_cognionics(s: &str) -> bool {
    s.starts_with("cgx:")
}
fn is_emotiv(s: &str) -> bool {
    s.starts_with("cortex:")
}
fn is_ganglion(s: &str) -> bool {
    s == "ganglion"
}
fn is_lsl(s: &str) -> bool {
    s.starts_with("lsl:") || s == "lsl"
}
fn is_brainmaster(s: &str) -> bool {
    s.starts_with("brainmaster:") || s.contains("brainmaster")
}
fn is_brainbit(s: &str) -> bool {
    s.starts_with("brainbit:") || s.contains("brainbit")
}
fn is_neurosky(s: &str) -> bool {
    s.starts_with("neurosky:") || s == "neurosky" || s.contains("mindwave")
}
fn is_neurosity(s: &str) -> bool {
    s.starts_with("neurosity:") || s == "neurosity" || s.contains("crown") || s.contains("notion")
}
fn is_brainvision(s: &str) -> bool {
    s.starts_with("brainvision:") || s == "brainvision" || s.starts_with("rda:")
}
fn is_neurofield(s: &str) -> bool {
    s.starts_with("neurofield:") || s.contains("neurofield")
}
fn is_gtec(s: &str) -> bool {
    s.starts_with("gtec:") || s.contains("unicorn")
}
fn is_mw75(s: &str) -> bool {
    s.contains("mw75") || s.contains("neurable")
}
fn is_removed_hermes(s: &str) -> bool {
    s.contains("hermes")
}
fn is_idun(s: &str) -> bool {
    s.contains("idun") || s.contains("guardian")
}
fn is_awear(s: &str) -> bool {
    s.contains("awear") || s.starts_with("luca")
}
fn is_vital(s: &str) -> bool {
    // The registry owns this pattern: the name is user-settable and the word
    // is shared with unrelated medical wearables, so it needs more care than
    // a `contains`.  See `DeviceKind::from_name`.
    skill_data::device::DeviceKind::from_name(Some(s)) == skill_data::device::DeviceKind::Vital
}
fn is_mendi(s: &str) -> bool {
    s.contains("mendi")
}
fn is_whoop(s: &str) -> bool {
    // Narrow, and owned by the registry for the same reason as Oura and Vital:
    // the strap's name is user-settable, so a factory name is all a name test
    // can catch. A renamed or nameless strap arrives as `ble:<id>` and is
    // routed from the service UUID the scanner recorded.
    skill_data::device::DeviceKind::from_name(Some(s)) == skill_data::device::DeviceKind::Whoop
}
fn is_emotibit(s: &str) -> bool {
    // Registry-owned, so a BLE name ("EmotiBit-BLE-E848") and the explicit
    // `emotibit:<id or ip>` form (how a WiFi board is addressed, since it has
    // no BLE name) both route here and nothing else does.
    skill_data::device::DeviceKind::from_name(Some(s)) == skill_data::device::DeviceKind::Emotibit
}
fn is_oura(s: &str) -> bool {
    // Narrow for the same reason as the registry's `from_name`: "oura" is a
    // substring of unrelated product names, and a mis-route hands the ring's
    // protocol to something else.  A bonded ring advertises no name at all and
    // arrives here as `ble:<id>`, routed by the service UUID the scanner saw.
    skill_data::device::DeviceKind::from_name(Some(s)) == skill_data::device::DeviceKind::Oura
}
fn is_iroh_remote(s: &str) -> bool {
    s.starts_with("peer:")
}
fn is_antneuro(s: &str) -> bool {
    s.starts_with("antneuro:") || s.contains("antneuro") || s.contains("eego")
}

const CONNECT_ROUTE_RULES: &[(ConnectPredicate, ConnectRoute)] = &[
    (is_openbci, ConnectRoute::OpenBci),
    (is_cognionics, ConnectRoute::Cognionics),
    (is_emotiv, ConnectRoute::Emotiv),
    (is_ganglion, ConnectRoute::Ganglion),
    (is_lsl, ConnectRoute::Lsl),
    (is_brainmaster, ConnectRoute::Brainmaster),
    (is_brainbit, ConnectRoute::Brainbit),
    (is_neurosky, ConnectRoute::Neurosky),
    (is_neurosity, ConnectRoute::Neurosity),
    (is_brainvision, ConnectRoute::Brainvision),
    (is_neurofield, ConnectRoute::Neurofield),
    (is_gtec, ConnectRoute::Gtec),
    (is_mw75, ConnectRoute::Mw75),
    (is_removed_hermes, ConnectRoute::Removed("Hermes V1")),
    (is_idun, ConnectRoute::Idun),
    (is_awear, ConnectRoute::Awear),
    (is_vital, ConnectRoute::Vital),
    (is_mendi, ConnectRoute::Mendi),
    (is_oura, ConnectRoute::Oura),
    (is_whoop, ConnectRoute::Whoop),
    (is_emotibit, ConnectRoute::Emotibit),
    (is_antneuro, ConnectRoute::AntNeuro),
    (is_iroh_remote, ConnectRoute::IrohRemote),
];

/// The session's device together with the companion devices of the settings
/// (`companion_devices`), each connected like a session's device would be and
/// looked for again whenever it is not there. Without any, `adapter` itself.
pub(super) fn with_companions(
    state: &AppState,
    target: &str,
    adapter: Box<dyn DeviceAdapter>,
) -> Box<dyn DeviceAdapter> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let settings = skill_settings::load_settings(&skill_dir);
    let mut wanted = settings.companion_devices.clone();
    // A paired EmotiBit goes with any other device's session.
    // (one not connected automatically, when asked to)
    for (name, automatic) in crate::auto_connect::companions_of(&settings, target) {
        super::companion::choose_by_default(&name, automatic);
        wanted.push(name);
    }
    let companions = companion_targets(&wanted, target);
    if companions.is_empty() {
        return adapter;
    }
    push_device_log_static(state, "session", &format!("companion devices: {companions:?}"));
    let connectors = companions
        .into_iter()
        .map(|companion| {
            let label = infer_kind_from_target(&companion).to_string();
            let name = companion.clone();
            let state = state.clone();
            let connect: super::companion::Connector = Box::new(move || {
                let (state, companion) = (state.clone(), companion.clone());
                // Listing a device as a companion is what pairing is for a session's
                // device: the owner naming it. (`emotibit` alone, the first board found,
                // could not be paired by name anyway.)
                Box::pin(async move { connect_device_inner(&state, &companion, &companion.to_lowercase()).await })
            });
            (label, name, connect)
        })
        .collect();
    Box::new(super::companion::WithCompanions::new(adapter, connectors))
}

/// The companions to connect for a session on `target`: the configured ones,
/// each once, without the session's own device.
fn companion_targets(configured: &[String], target: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in configured.iter().map(|c| c.trim()).filter(|c| !c.is_empty()) {
        if !c.eq_ignore_ascii_case(target.trim()) && !out.iter().any(|o| o.eq_ignore_ascii_case(c)) {
            out.push(c.to_string());
        }
    }
    out
}

fn matching_connect_routes(lower: &str) -> Vec<ConnectRoute> {
    CONNECT_ROUTE_RULES
        .iter()
        .filter_map(|(pred, route)| pred(lower).then_some(*route))
        .collect()
}

fn select_connect_route(lower: &str) -> ConnectRoute {
    matching_connect_routes(lower)
        .into_iter()
        .next()
        .unwrap_or(ConnectRoute::Muse)
}

async fn connect_device_inner(state: &AppState, target: &str, lower: &str) -> anyhow::Result<Box<dyn DeviceAdapter>> {
    // For `ble:<uuid>` targets the UUID alone carries no device-kind
    // information.  Look up the human-readable name from the paired
    // devices list and route on that instead.
    let route = if lower.starts_with("ble:") {
        // A UUID carries no device-kind information.  What the scanner saw the
        // device advertise beats the display name, which the owner can change
        // on some devices (Vital Neuro) and which is absent on others.
        service_kind_route(state, target)
            .or_else(|| paired_name_for(state, target).map(|name| select_connect_route(&name.to_lowercase())))
            .unwrap_or(ConnectRoute::Muse)
    } else {
        select_connect_route(lower)
    };
    match route {
        ConnectRoute::OpenBci => connect_wired::connect_openbci(state, target).await,
        ConnectRoute::Cognionics => connect_wired::connect_cognionics(target).await,
        ConnectRoute::Emotiv => connect_wired::connect_emotiv(state).await,
        ConnectRoute::Ganglion => connect_ble::connect_ganglion(state).await,
        ConnectRoute::Lsl => connect_wired::connect_lsl(target).await,
        ConnectRoute::Brainmaster => connect_wired::connect_brainmaster(state, target).await,
        ConnectRoute::Brainbit => connect_ble::connect_brainbit(target).await,
        ConnectRoute::Neurosky => connect_wired::connect_neurosky(target).await,
        ConnectRoute::Neurosity => connect_wired::connect_neurosity(state, target).await,
        ConnectRoute::Brainvision => connect_wired::connect_brainvision(target).await,
        ConnectRoute::Neurofield => connect_wired::connect_neurofield(target).await,
        ConnectRoute::Gtec => connect_ble::connect_gtec(target).await,
        ConnectRoute::Mw75 => connect_ble::connect_mw75(paired_name_for(state, target)).await,
        ConnectRoute::Idun => connect_ble::connect_idun(state, paired_name_for(state, target)).await,
        ConnectRoute::Awear => connect_ble::connect_awear(paired_name_for(state, target)).await,
        ConnectRoute::Vital => connect_ble::connect_vital(state, target).await,
        ConnectRoute::Mendi => connect_ble::connect_mendi(paired_name_for(state, target)).await,
        ConnectRoute::Oura => connect_ble::connect_oura(target, paired_name_for(state, target)).await,
        ConnectRoute::Whoop => connect_ble::connect_whoop(paired_name_for(state, target)).await,
        ConnectRoute::Emotibit => connect_ble::connect_emotibit(target, paired_name_for(state, target)).await,
        ConnectRoute::AntNeuro => connect_wired::connect_antneuro(state, target).await,
        ConnectRoute::IrohRemote => connect_wired::connect_iroh_remote(state, target).await,
        ConnectRoute::Removed(device) => anyhow::bail!(
            "{device} is no longer supported: the hermes-ble driver was removed. \
             Unpair the device to stop it being offered."
        ),
        ConnectRoute::Muse => connect_ble::connect_muse(target, paired_name_for(state, target)).await,
    }
}

// ── Routing helpers ────────────────────────────────────────────────────────────────

/// Infer a human-readable device kind string from the raw target identifier.
///
/// Used only for diagnostic logging in [`spawn_device_session`]; not used for
/// actual routing decisions (that remains in [`connect_device`]).
fn infer_kind_from_target(target: &str) -> &'static str {
    let lower = target.to_lowercase();
    if skill_data::device::DeviceKind::from_name(Some(&lower)) == skill_data::device::DeviceKind::Emotibit {
        return "emotibit";
    }
    if lower.starts_with("neurofield:") {
        return "neurofield";
    }
    if lower.starts_with("neurosky:") || lower == "neurosky" {
        return "neurosky";
    }
    if lower.starts_with("neurosity:") {
        return "neurosity";
    }
    if lower.starts_with("brainvision:") {
        return "brainvision";
    }
    if lower.starts_with("brainbit:") {
        return "brainbit";
    }
    if lower.starts_with("gtec:") {
        return "gtec";
    }
    if lower.starts_with("brainmaster:") {
        return "brainmaster";
    }
    if lower.starts_with("cortex:") {
        return "emotiv";
    }
    if lower.starts_with("cgx:") {
        return "cognionics";
    }
    if lower.starts_with("lsl:") || lower == "lsl" {
        return "lsl";
    }
    if lower.starts_with("peer:") {
        return "iroh-remote";
    }
    if lower.starts_with("usb:") {
        return "openbci/cyton";
    } // serial → Cyton, not Ganglion
    if lower == "ganglion" {
        return "ganglion";
    }
    if lower == "openbci" {
        return "openbci";
    }
    if lower.contains("mw75") || lower.contains("neurable") {
        return "mw75";
    }
    if lower.contains("idun") || lower.contains("guardian") {
        return "idun";
    }
    if lower.contains("awear") || lower.starts_with("luca") {
        return "awear";
    }
    if lower.contains("vital") {
        return "vital";
    }
    if lower.contains("mendi") {
        return "mendi";
    }
    if lower.starts_with("antneuro:") || lower.contains("antneuro") || lower.contains("eego") {
        return "antneuro";
    }
    "muse"
}

/// Append an entry to the state device log (used by `spawn_device_session`).
///
/// Mirrors the `push_device_log` helper in `main.rs` without requiring a
/// shared reference to it across the module boundary.
fn push_device_log_static(state: &AppState, tag: &str, msg: &str) {
    let entry = DeviceLogEntry {
        ts: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        tag: tag.to_string(),
        msg: msg.to_string(),
    };
    if let Ok(mut guard) = state.device_log.lock() {
        if guard.len() >= 256 {
            guard.pop_front();
        }
        guard.push_back(entry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn companions_are_the_configured_devices_without_the_sessions_own() {
        let configured = [
            "emotibit".to_string(),
            " EmotiBit ".into(),
            String::new(),
            "lsl:Other".into(),
        ];
        assert_eq!(
            companion_targets(&configured, "lsl:EN32-EEG"),
            ["emotibit", "lsl:Other"]
        );
        assert_eq!(companion_targets(&configured, "Emotibit"), ["lsl:Other"]);
        assert!(companion_targets(&[], "lsl:EN32-EEG").is_empty());
    }

    #[test]
    fn infer_kind_covers_supported_device_targets() {
        let cases = [
            ("muse", "muse"),
            ("MW75-ABCD", "mw75"),
            ("Idun-Guardian", "idun"),
            ("AWEAR-E04A8471", "awear"),
            ("Vital Neuro", "vital"),
            ("Mendi-XY", "mendi"),
            ("ganglion", "ganglion"),
            ("openbci", "openbci"),
            ("usb:COM3", "openbci/cyton"),
            ("lsl", "lsl"),
            ("lsl:SkillVirtualEEG", "lsl"),
            ("neurofield:USB1:5", "neurofield"),
            ("brainbit:AA:BB", "brainbit"),
            ("gtec:UN-123", "gtec"),
            ("brainmaster:/dev/ttyUSB0", "brainmaster"),
            ("cortex:emotiv", "emotiv"),
            ("cgx:/dev/ttyUSB1", "cognionics"),
            ("neurosky:/dev/ttyUSB0", "neurosky"),
            ("neurosity:device123", "neurosity"),
            ("brainvision:127.0.0.1:51244", "brainvision"),
            ("antneuro:0", "antneuro"),
        ];

        for (target, expected) in cases {
            assert_eq!(infer_kind_from_target(target), expected, "target={target}");
        }
    }

    #[test]
    fn lsl_target_query_parsing_configurations() {
        assert_eq!(connect_wired::lsl_query_from_target("lsl"), "");
        assert_eq!(connect_wired::lsl_query_from_target("lsl:"), "");
        assert_eq!(
            connect_wired::lsl_query_from_target("lsl:SkillVirtualEEG"),
            "SkillVirtualEEG"
        );
        assert_eq!(
            connect_wired::lsl_query_from_target("lsl:EEG-32ch@1kHz"),
            "EEG-32ch@1kHz"
        );
        assert_eq!(
            connect_wired::lsl_query_from_target("LSL:SkillVirtualEEG"),
            "SkillVirtualEEG"
        );
        assert_eq!(connect_wired::lsl_query_from_target("LsL:MixedCase"), "MixedCase");
        assert_eq!(connect_wired::lsl_query_from_target("not-lsl"), "");
    }

    #[tokio::test]
    async fn connect_lsl_missing_named_stream_returns_error() {
        let t0 = std::time::Instant::now();
        let res = connect_wired::connect_lsl("lsl:THIS_STREAM_SHOULD_NOT_EXIST_987654321").await;
        let elapsed = t0.elapsed();
        assert!(res.is_err(), "missing LSL stream should error");
        let msg = res.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(msg.contains("No LSL stream matching"), "unexpected error: {msg}");
        assert!(
            elapsed < std::time::Duration::from_secs(8),
            "LSL missing-stream failure too slow: {elapsed:?}"
        );
    }

    #[test]
    fn infer_kind_unknown_defaults_to_muse() {
        assert_eq!(infer_kind_from_target("totally-unknown-device"), "muse");
    }

    #[test]
    fn infer_kind_prefixes_are_case_insensitive() {
        assert_eq!(infer_kind_from_target("NEUROFIELD:USB1:1"), "neurofield");
        assert_eq!(infer_kind_from_target("BRAINBIT:AA:BB"), "brainbit");
        assert_eq!(infer_kind_from_target("GTEC:UN-1"), "gtec");
        assert_eq!(infer_kind_from_target("BRAINMASTER:COM3"), "brainmaster");
        assert_eq!(infer_kind_from_target("CORTEX:EMOTIV"), "emotiv");
        assert_eq!(infer_kind_from_target("CGX:/dev/ttyUSB0"), "cognionics");
        assert_eq!(infer_kind_from_target("LSL:MyStream"), "lsl");
        assert_eq!(infer_kind_from_target("USB:COM4"), "openbci/cyton");
    }

    /// A Hermes name must reach `ConnectRoute::Removed`, never the
    /// `ConnectRoute::Muse` catch-all.  The hermes-ble driver is gone, but a
    /// device paired on an older build still carries the name into routing,
    /// and handing a Hermes headset the Muse protocol would be worse than a
    /// clear failure.
    #[test]
    fn removed_hermes_does_not_fall_back_to_muse() {
        for name in ["hermes", "Hermes-001", "hermes v1"] {
            let route = select_connect_route(&name.to_lowercase());
            assert_eq!(
                route,
                ConnectRoute::Removed("Hermes V1"),
                "{name} should route to Removed, got {route:?}"
            );
            assert_ne!(route, ConnectRoute::Muse);
        }
    }

    #[test]
    fn select_connect_route_covers_aliases_and_prefixes() {
        let cases = [
            ("openbci", ConnectRoute::OpenBci),
            ("usb:COM3", ConnectRoute::OpenBci),
            ("cgx:/dev/ttyUSB1", ConnectRoute::Cognionics),
            ("cortex:emotiv", ConnectRoute::Emotiv),
            ("ganglion", ConnectRoute::Ganglion),
            ("lsl", ConnectRoute::Lsl),
            ("lsl:SkillVirtualEEG", ConnectRoute::Lsl),
            ("brainmaster:/dev/ttyUSB0", ConnectRoute::Brainmaster),
            ("brainbit:AA:BB", ConnectRoute::Brainbit),
            ("neurosky:/dev/ttyUSB0", ConnectRoute::Neurosky),
            ("neurosity:device123", ConnectRoute::Neurosity),
            ("brainvision:127.0.0.1:51244", ConnectRoute::Brainvision),
            ("neurofield:USB1:5", ConnectRoute::Neurofield),
            ("gtec:UN-123", ConnectRoute::Gtec),
            ("MW75-ABCD", ConnectRoute::Mw75),
            ("Idun-Guardian", ConnectRoute::Idun),
            ("AWEAR-E04A8471", ConnectRoute::Awear),
            ("Vital Neuro", ConnectRoute::Vital),
            ("Mendi-XY", ConnectRoute::Mendi),
            ("Oura", ConnectRoute::Oura),
            ("Oura Ring Gen3", ConnectRoute::Oura),
            ("WHOOP", ConnectRoute::Whoop),
            ("whoop-4A2B", ConnectRoute::Whoop),
            ("EmotiBit-BLE-E848", ConnectRoute::Emotibit),
            ("emotibit:192.168.1.40", ConnectRoute::Emotibit),
            ("antneuro:0", ConnectRoute::AntNeuro),
            ("totally-unknown-device", ConnectRoute::Muse),
        ];

        for (target, expected) in cases {
            let lower = target.to_ascii_lowercase();
            assert_eq!(select_connect_route(&lower), expected, "target={target}");
        }
    }

    /// The ring's needle must stay narrow.  "oura" appears inside unrelated
    /// product names, and a mis-route hands them the ring's protocol — which
    /// would also stop them reaching the driver they actually need.
    #[test]
    fn oura_route_does_not_swallow_unrelated_names() {
        for name in ["ourabox", "colourable", "Our Audio", "aurora"] {
            assert_ne!(
                select_connect_route(&name.to_ascii_lowercase()),
                ConnectRoute::Oura,
                "name={name}"
            );
        }
    }

    /// A bonded ring advertises no name, so it only ever arrives as a bare
    /// `ble:<id>` whose kind came from the service UUID the scanner saw.  That
    /// is `service_kind_route`'s job, not the name matcher's — so the name
    /// matcher must not claim an anonymous id for the ring.
    #[test]
    fn bare_ble_id_is_not_routed_to_oura_by_name() {
        assert_ne!(
            select_connect_route("ble:1e4f2a90-0000-0000-0000-000000000001"),
            ConnectRoute::Oura
        );
    }

    /// "whoop" must not swallow unrelated names, and a bare `ble:` id carries
    /// no kind — that comes from the service UUID the scanner saw.
    #[test]
    fn whoop_route_stays_narrow() {
        for name in ["whooping cough monitor", "swhoop", "hooper"] {
            assert_ne!(
                select_connect_route(&name.to_ascii_lowercase()),
                ConnectRoute::Whoop,
                "name={name}"
            );
        }
        assert_ne!(
            select_connect_route("ble:2f8a1c04-0000-0000-0000-000000000002"),
            ConnectRoute::Whoop
        );
    }

    #[test]
    fn connect_route_rules_do_not_overlap_for_known_targets() {
        let targets = [
            "openbci",
            "usb:COM3",
            "cgx:/dev/ttyUSB1",
            "cortex:emotiv",
            "ganglion",
            "lsl:SkillVirtualEEG",
            "brainmaster:/dev/ttyUSB0",
            "brainbit:AA:BB",
            "neurosky:/dev/ttyUSB0",
            "neurosity:device123",
            "brainvision:127.0.0.1:51244",
            "neurofield:USB1:5",
            "gtec:UN-123",
            "MW75-ABCD",
            "Idun-Guardian",
            "AWEAR-E04A8471",
            "Oura Ring 5",
            "WHOOP 5.0",
            "Vital Neuro",
            "Mendi-XY",
            "antneuro:0",
        ];

        for target in targets {
            let lower = target.to_ascii_lowercase();
            let matches = matching_connect_routes(&lower);
            assert_eq!(
                matches.len(),
                1,
                "ambiguous route rules for target={target}: {matches:?}"
            );
        }
    }

    #[test]
    fn select_connect_route_is_deterministic_for_random_targets() {
        use rand::{RngExt, SeedableRng};

        let mut rng = rand::rngs::StdRng::seed_from_u64(0x5EED_BAAD_F00D);
        for _ in 0..512 {
            let len = rng.random_range(0..64);
            let s: String = (0..len)
                .map(|_| {
                    let c = rng.random_range(0x20u8..0x7Eu8);
                    c as char
                })
                .collect();
            let lower = s.to_ascii_lowercase();
            let a = select_connect_route(&lower);
            let b = select_connect_route(&lower);
            assert_eq!(a, b, "non-deterministic route for input={s:?}");
        }
    }

    /// A Vital Neuro the owner has renamed carries no hint in its name, so
    /// routing must use what the scanner saw it advertise.  Without this it
    /// falls through to the `ConnectRoute::Muse` catch-all and the connect
    /// fails with a Muse error.
    #[test]
    fn service_kind_routes_a_renamed_ble_device() {
        let td = tempfile::tempdir().unwrap();
        let state = AppState::new_for_tests("t".into(), td.path().to_path_buf());
        let target = "ble:1234-ABCD";

        {
            let mut paired = state.status.lock().unwrap();
            paired.paired_devices.push(skill_daemon_common::PairedDeviceResponse {
                id: target.to_string(),
                name: "Bob".to_string(),
                last_seen: 0,
            });
        }

        // Nothing advertised yet → the name decides, and "Bob" says nothing.
        assert_eq!(service_kind_route(&state, target), None);

        state.ble_service_kinds.insert(target.to_string(), "vital").unwrap();
        assert_eq!(service_kind_route(&state, target), Some(ConnectRoute::Vital));
    }

    /// A service tag with no route of its own must step aside rather than
    /// resolve to the `ConnectRoute::Muse` catch-all, which would hand the
    /// device the Muse protocol and never let the paired name have its turn.
    #[test]
    fn service_kind_without_a_route_defers_to_the_name() {
        let td = tempfile::tempdir().unwrap();
        let state = AppState::new_for_tests("t".into(), td.path().to_path_buf());
        let target = "ble:1234-ABCD";

        state
            .ble_service_kinds
            .insert(target.to_string(), "a-device-with-no-driver")
            .unwrap();
        assert_eq!(service_kind_route(&state, target), None);
    }

    #[test]
    fn paired_name_lookup_uses_status_paired_devices() {
        let td = tempfile::tempdir().unwrap();
        let state = AppState::new_for_tests("t".into(), td.path().to_path_buf());
        if let Ok(mut s) = state.status.lock() {
            s.paired_devices.push(skill_daemon_common::PairedDeviceResponse {
                id: "ble:abc".into(),
                name: "Muse S Alice".into(),
                last_seen: 0,
            });
        }

        assert_eq!(paired_name_for(&state, "ble:abc").as_deref(), Some("Muse S Alice"));
        assert_eq!(paired_name_for(&state, "ble:missing"), None);
    }

    #[test]
    fn push_device_log_static_caps_to_256() {
        let td = tempfile::tempdir().unwrap();
        let state = AppState::new_for_tests("t".into(), td.path().to_path_buf());

        for i in 0..300 {
            push_device_log_static(&state, "session", &format!("m{i}"));
        }

        let log = state.device_log.lock().unwrap();
        assert_eq!(log.len(), 256);
        assert_eq!(log.front().map(|e| e.msg.clone()), Some("m44".into()));
        assert_eq!(log.back().map(|e| e.msg.clone()), Some("m299".into()));
    }
}
