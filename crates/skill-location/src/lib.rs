// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, version 3 only.
//! Cross-platform location provider.
//!
//! | Platform | Backend                                                    |
//! |----------|------------------------------------------------------------|
//! | macOS    | Apple CoreLocation via Objective-C FFI (GPS/Wi-Fi/cell)    |
//! | Linux    | IP geolocation (`ipwho.is`)                                |
//! | Windows  | IP geolocation (`ipwho.is`)                                |
//!
//! On macOS, CoreLocation provides high-accuracy fixes (often < 100 m) using
//! the device's GPS, Wi-Fi, and Bluetooth hardware.  On other platforms the
//! crate falls back to IP-based geolocation which is typically accurate to the
//! city level (~1-25 km).
//!
//! IP geolocation sends the computer's IP address to `ipwho.is`, so it runs
//! only once the host allows it with [`set_ip_lookup_allowed`]. Until then it
//! fails with [`LocationError::IpLookupOff`] without a request.
//!
//! # Quick start
//!
//! ```rust,ignore
//! use skill_location::{auth_status, fetch_location, request_access, LocationAuthStatus};
//!
//! // Check / request permission (macOS only; always Authorized elsewhere)
//! if auth_status() == LocationAuthStatus::NotDetermined {
//!     request_access(30.0);
//! }
//!
//! match fetch_location(10.0) {
//!     Ok(fix) => println!("{:.5}, {:.5} (source: {:?})", fix.latitude, fix.longitude, fix.source),
//!     Err(e) => eprintln!("location error: {e}"),
//! }
//! ```
//!
//! # Storing results
//!
//! The returned [`LocationFix`] can be converted into a
//! `skill_health::LocationSample` for storage in the health SQLite database
//! alongside other health data:
//!
//! ```rust,ignore
//! let fix = skill_location::fetch_location(10.0).unwrap();
//! let sample = skill_health::LocationSample {
//!     source_id: format!("{:?}", fix.source),
//!     timestamp: fix.timestamp as i64,
//!     latitude: fix.latitude,
//!     longitude: fix.longitude,
//!     altitude: fix.altitude,
//!     horizontal_accuracy: fix.horizontal_accuracy,
//!     vertical_accuracy: fix.vertical_accuracy,
//!     speed: fix.speed,
//!     course: fix.course,
//! };
//! ```

mod types;

#[cfg(target_os = "macos")]
mod macos;

// IP fallback is compiled on all non-macOS platforms.  On macOS it is still
// available as a fallback via `fetch_ip_location()` but not the primary path.
#[cfg(not(target_os = "macos"))]
mod ip_fallback;

#[cfg(target_os = "macos")]
#[path = "ip_fallback_stub.rs"]
mod ip_fallback_stub;

pub use types::*;

#[cfg(test)]
mod tests;

// ── Public API ────────────────────────────────────────────────────────────────

/// Return the current location authorisation status.
///
/// On Linux and Windows this always returns [`LocationAuthStatus::Authorized`]
/// because IP geolocation requires no OS-level permission.
pub fn auth_status() -> LocationAuthStatus {
    #[cfg(target_os = "macos")]
    return macos::auth_status();

    #[cfg(not(target_os = "macos"))]
    LocationAuthStatus::Authorized
}

/// Request location permission from the user (macOS only).
///
/// Blocks for up to `timeout_secs` seconds while the system dialog is shown.
/// Returns `true` if access was granted.  On Linux / Windows always returns
/// `true` without showing any dialog.
pub fn request_access(timeout_secs: f64) -> bool {
    #[cfg(target_os = "macos")]
    return macos::request_access(timeout_secs);

    #[cfg(not(target_os = "macos"))]
    {
        let _ = timeout_secs;
        true
    }
}

/// Whether IP lookups may run: each one sends this computer's IP address to
/// `ipwho.is`. Off until the host says otherwise ([`set_ip_lookup_allowed`]);
/// the daemon sets it from the user's settings.
static IP_LOOKUP_ALLOWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Allow or forbid IP lookups ([`fetch_ip_location`], and the fallback in
/// [`fetch_location`]). Off by default.
pub fn set_ip_lookup_allowed(allowed: bool) {
    IP_LOOKUP_ALLOWED.store(allowed, std::sync::atomic::Ordering::Relaxed);
}

/// Whether [`set_ip_lookup_allowed`] has allowed IP lookups.
pub fn ip_lookup_allowed() -> bool {
    IP_LOOKUP_ALLOWED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Fetch the current location.
///
/// * **macOS** — uses CoreLocation.  If CoreLocation fails or is denied, falls
///   back to IP geolocation, if [allowed](set_ip_lookup_allowed).
/// * **Linux / Windows** — uses the `ipwho.is` API, if allowed.
///
/// `timeout_secs` controls the CoreLocation timeout on macOS.  On other
/// platforms the HTTP request uses its own 5-second timeout.
pub fn fetch_location(timeout_secs: f64) -> Result<LocationFix, LocationError> {
    #[cfg(target_os = "macos")]
    {
        match macos::fetch(timeout_secs) {
            Ok(fix) => Ok(fix),
            Err(e) if ip_lookup_allowed() => {
                eprintln!("[location] CoreLocation failed ({e}), falling back to IP geolocation");
                // On macOS we still have ureq available via the ip_fallback_stub
                // which re-implements the same logic inline to avoid the cfg
                // dependency split.
                ip_fallback_stub::fetch_ip_location()
            }
            // (no lookup the user has not allowed: CoreLocation's own error)
            Err(e) => Err(e),
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = timeout_secs;
        fetch_ip_location()
    }
}

/// Fetch location using only the IP geolocation API (all platforms).
///
/// This is useful when you want the city/country/timezone metadata that
/// CoreLocation does not provide.
pub fn fetch_ip_location() -> Result<LocationFix, LocationError> {
    if !ip_lookup_allowed() {
        return Err(LocationError::IpLookupOff);
    }
    #[cfg(not(target_os = "macos"))]
    return ip_fallback::fetch_ip_location();

    #[cfg(target_os = "macos")]
    ip_fallback_stub::fetch_ip_location()
}
