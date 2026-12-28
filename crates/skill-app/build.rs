// SPDX-License-Identifier: GPL-3.0-only
//! On macOS weak-links WidgetKit; on Windows embeds the app manifest
//! (app/manifest.xml: Bluetooth needs the OS versions it declares). The
//! help pages are embedded by skill-app-pages, the update key by
//! skill-app-core.

use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let app = manifest.join("../../app");

    // macOS: WidgetKit, weak-linked — the app asks it to reload the desktop
    // widgets; on a macOS without it the class is just absent.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo::rustc-link-arg-bins=-Wl,-weak_framework,WidgetKit");
    }

    // Windows: the app manifest, embedded by the linker (the target's OS,
    // not the host's: a cross build must embed it too).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let m = app.join("manifest.xml").canonicalize().expect("app/manifest.xml");
        println!("cargo::rerun-if-changed={}", m.display());
        println!("cargo::rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo::rustc-link-arg-bins=/MANIFESTINPUT:{}", m.display());
    }
}
