// SPDX-License-Identifier: GPL-3.0-only
//! Embeds the help pages
//! (help/content/<lang>/<tab>.md), takes the update key from app/app.json,
//! and on Windows embeds the app manifest (app/manifest.xml: Bluetooth needs
//! the OS versions it declares).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// `(language dir, file)` for every file under `root/<lang>/` with extension `ext`.
fn files(root: &Path, ext: &str) -> Vec<(String, PathBuf)> {
    println!("cargo::rerun-if-changed={}", root.display());
    let mut langs: Vec<_> = std::fs::read_dir(root)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.path().is_dir())
        .collect();
    langs.sort_by_key(|e| e.file_name());
    let mut out = vec![];
    for lang in langs {
        let code = lang.file_name().to_string_lossy().into_owned();
        println!("cargo::rerun-if-changed={}", lang.path().display());
        let mut fs: Vec<_> = std::fs::read_dir(lang.path())
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == ext) && p.file_name().is_some_and(|n| n != "index.ts"))
            .collect();
        fs.sort();
        out.extend(fs.into_iter().map(|f| (code.clone(), f)));
    }
    out
}

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let web = manifest.clone();
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());

    // The release key updates are signed with, kept with the rest of the
    // app's packaging config.
    let app = manifest.join("../../app");
    let conf = app.join("app.json");
    println!("cargo::rerun-if-changed={}", conf.display());
    let conf = std::fs::read_to_string(&conf).expect("app/app.json");
    let key = conf
        .split_once("\"pubkey\"")
        .and_then(|(_, rest)| rest.split('"').nth(1))
        .filter(|k| !k.is_empty())
        .expect("updater.pubkey in app/app.json");
    println!("cargo::rustc-env=SKILL_UPDATER_PUBKEY={key}");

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

    let mut out = String::from(
        "/// (language, tab, markdown) for every help page.\npub static HELP: &[(&str, &str, &str)] = &[\n",
    );
    for (code, f) in files(&web.join("help/content"), "md") {
        let tab = f.file_stem().unwrap().to_string_lossy().into_owned();
        writeln!(
            out,
            "    ({code:?}, {tab:?}, include_str!({:?})),",
            f.display().to_string()
        )
        .unwrap();
    }
    out.push_str("];\n");
    std::fs::write(out_dir.join("help_files.rs"), out).unwrap();
}
