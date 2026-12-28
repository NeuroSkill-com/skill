// SPDX-License-Identifier: GPL-3.0-only
//! Takes the update key from app/app.json (the updater checks updates with it).

use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    // The release key updates are signed with, kept with the rest of the
    // app's packaging config.
    let conf = manifest.join("../../app/app.json");
    println!("cargo::rerun-if-changed={}", conf.display());
    let conf = std::fs::read_to_string(&conf).expect("app/app.json");
    let key = conf
        .split_once("\"pubkey\"")
        .and_then(|(_, rest)| rest.split('"').nth(1))
        .filter(|k| !k.is_empty())
        .expect("updater.pubkey in app/app.json");
    println!("cargo::rustc-env=SKILL_UPDATER_PUBKEY={key}");
}
