// SPDX-License-Identifier: GPL-3.0-only
//! The OS privacy permissions NeuroSkill needs, for the process asking:
//! whether it holds them, and opening the settings pane that grants each.
//!
//! Moved out of the Tauri shell (`src-tauri/src/window_cmds.rs`) so the
//! daemon can answer for itself — inside the native app the daemon *is* the
//! app, the process macOS grants or refuses. Calendar and location have
//! their own crates (`skill-calendar`, `skill-location`).
//!
//! Off macOS every check answers `true` (nothing to grant), and opening a
//! pane does what the platform has (Bluetooth settings) or nothing.

use serde::{Deserialize, Serialize};

/// A settings pane the user grants a permission in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pane {
    Accessibility,
    ScreenRecording,
    Automation,
    Notifications,
    Calendars,
    InputMonitoring,
    Focus,
    Location,
    Bluetooth,
    FullDiskAccess,
}

impl Pane {
    pub const ALL: [Pane; 10] = [
        Pane::Accessibility,
        Pane::ScreenRecording,
        Pane::Automation,
        Pane::Notifications,
        Pane::Calendars,
        Pane::InputMonitoring,
        Pane::Focus,
        Pane::Location,
        Pane::Bluetooth,
        Pane::FullDiskAccess,
    ];

    /// The pane's System Settings links: macOS 13+ first, then the older
    /// System Preferences one (`None`: the newer one is all there is).
    pub fn macos_urls(self) -> (&'static str, Option<&'static str>) {
        macro_rules! privacy {
            ($anchor:literal) => {
                (
                    concat!(
                        "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?",
                        $anchor
                    ),
                    Some(concat!(
                        "x-apple.systempreferences:com.apple.preference.security?",
                        $anchor
                    )),
                )
            };
        }
        match self {
            Pane::Accessibility => privacy!("Privacy_Accessibility"),
            Pane::ScreenRecording => privacy!("Privacy_ScreenCapture"),
            Pane::Automation => privacy!("Privacy_Automation"),
            Pane::Calendars => privacy!("Privacy_Calendars"),
            Pane::InputMonitoring => privacy!("Privacy_ListenEvent"),
            Pane::Location => privacy!("Privacy_LocationServices"),
            Pane::FullDiskAccess => privacy!("Privacy_AllFiles"),
            Pane::Notifications => (
                "x-apple.systempreferences:com.apple.settings.Notifications",
                Some("x-apple.systempreferences:com.apple.preference.notifications"),
            ),
            Pane::Focus => (
                "x-apple.systempreferences:com.apple.settings.Focus",
                Some("x-apple.systempreferences:com.apple.preference.notifications"),
            ),
            Pane::Bluetooth => (
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Bluetooth",
                None,
            ),
        }
    }
}

/// Opens the settings pane for `pane`.
pub fn open(pane: Pane) {
    #[cfg(target_os = "macos")]
    {
        let (modern, legacy) = pane.macos_urls();
        let ok = std::process::Command::new("open")
            .arg(modern)
            .output()
            .is_ok_and(|o| o.status.success());
        if let (false, Some(legacy)) = (ok, legacy) {
            let _ = std::process::Command::new("open").arg(legacy).spawn();
        }
    }
    #[cfg(target_os = "windows")]
    if pane == Pane::Bluetooth {
        // Bluetooth & devices, then Privacy → Bluetooth (per-app BLE access).
        for page in ["ms-settings:bluetooth", "ms-settings:privacy-bluetooth"] {
            let _ = skill_constants::background_command("cmd")
                .args(["/C", "start", page])
                .spawn();
        }
    }
    #[cfg(target_os = "linux")]
    if pane == Pane::Bluetooth {
        let _ = std::process::Command::new("sh")
            .arg("-c")
            .arg(
                "gnome-control-center bluetooth 2>/dev/null \
                 || blueman-manager 2>/dev/null \
                 || systemsettings kcm_bluetooth 2>/dev/null \
                 || true",
            )
            .spawn();
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    let _ = pane;
}

/// Whether this process holds Accessibility (AX) permission.
pub fn accessibility() -> bool {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "ApplicationServices", kind = "framework")]
        extern "C" {
            fn AXIsProcessTrusted() -> bool;
        }
        // SAFETY: AXIsProcessTrusted is a plain C function that reads a
        // process flag; it is safe to call from any thread.
        unsafe { AXIsProcessTrusted() }
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Whether this process holds Screen Recording permission (macOS 10.15+).
///
/// A heuristic, as the Tauri shell had it: without the permission
/// `CGWindowListCopyWindowInfo` lists only the app's own windows (0–2), with
/// it the menu bar, Dock and other apps' too.
pub fn screen_recording() -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::ffi::c_void;
        type CFArrayRef = *const c_void;
        #[link(name = "CoreGraphics", kind = "framework")]
        extern "C" {
            fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> CFArrayRef;
        }
        #[link(name = "CoreFoundation", kind = "framework")]
        extern "C" {
            fn CFArrayGetCount(arr: CFArrayRef) -> isize;
            fn CFRelease(cf: *const c_void);
        }
        // kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements
        const OPTIONS: u32 = (1 << 0) | (1 << 4);
        // SAFETY: CGWindowListCopyWindowInfo returns a CFArray (or null); we
        // read its count and release it.
        unsafe {
            let list = CGWindowListCopyWindowInfo(OPTIONS, 0);
            if list.is_null() {
                return false;
            }
            let count = CFArrayGetCount(list);
            CFRelease(list);
            count > 3
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Whether this process may script other apps (Automation), probed by
/// reading the clipboard through `osascript` — there is no public API.
pub fn automation() -> bool {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("osascript")
            .args(["-e", "the clipboard info"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Whether the Bluetooth adapter is on (best effort; `true` when unknown).
pub fn bluetooth_powered() -> bool {
    #[cfg(target_os = "macos")]
    {
        match std::process::Command::new("system_profiler")
            .args(["SPBluetoothDataType", "-detailLevel", "mini"])
            .output()
        {
            // "Bluetooth Power: On" on older macOS, "State: On" from Sonoma.
            Ok(out) => {
                let s = String::from_utf8_lossy(&out.stdout).to_lowercase();
                s.contains("bluetooth power: on") || s.contains("state: on")
            }
            Err(_) => true,
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pane_has_a_settings_link_and_a_wire_name() {
        for p in Pane::ALL {
            assert!(p.macos_urls().0.starts_with("x-apple.systempreferences:"), "{p:?}");
            let wire = serde_json::to_value(p).unwrap();
            assert_eq!(serde_json::from_value::<Pane>(wire).unwrap(), p);
        }
        assert_eq!(serde_json::to_value(Pane::ScreenRecording).unwrap(), "screen_recording");
        assert_eq!(
            Pane::ScreenRecording.macos_urls().1,
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
        );
    }
}
