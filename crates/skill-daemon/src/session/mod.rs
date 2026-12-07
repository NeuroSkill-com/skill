// SPDX-License-Identifier: GPL-3.0-only
//! Device session management — generic adapter runner + per-device connect.
//!
//! The generic [`run_adapter_session`] function drives any `DeviceAdapter`
//! through the full daemon pipeline (CSV → DSP → embeddings → hooks → WS).
//! Per-device connect functions handle the transport-specific setup (BLE scan,
//! serial open, Cortex WS, PCAN, …) and return a `Box<dyn DeviceAdapter>`.

mod clock_check;
mod companion;
mod connect;
mod connect_ble;
mod connect_wired;
pub(crate) mod pipeline;
pub(crate) mod retention;
mod runner;
pub(crate) mod shared;
pub(crate) mod trace;

pub use connect::spawn_device_session;

/// The devices recorded alongside sessions, as they are now.
/// Records a companion alongside, or lets it go, as the user chose.
pub(crate) fn choose_companion(name: &str, on: bool) {
    companion::choose_by_hand(name, on);
}

pub(crate) fn live_companions() -> Vec<skill_daemon_common::CompanionStatus> {
    companion::live()
}
