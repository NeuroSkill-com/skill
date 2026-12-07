// SPDX-License-Identifier: GPL-3.0-only
//! Embeds the translations (i18n/<lang>/*.ts) as (language, file contents).

use std::fmt::Write;
use std::path::{Path, PathBuf};

/// Every `<lang>/<file>.ts` under `dir`, as (language, path), sorted.
fn files(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut out = vec![];
    for lang in std::fs::read_dir(dir).expect("i18n/").flatten() {
        if !lang.path().is_dir() {
            continue;
        }
        let code = lang.file_name().to_string_lossy().into_owned();
        for f in std::fs::read_dir(lang.path()).into_iter().flatten().flatten() {
            let p = f.path();
            if p.extension().is_some_and(|e| e == "ts") {
                out.push((code.clone(), p.canonicalize().unwrap()));
            }
        }
    }
    out.sort();
    out
}

fn main() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("i18n");
    println!("cargo::rerun-if-changed={}", dir.display());
    let mut out = String::from(
        "/// (language, file contents) for every translation file.\npub static FILES: &[(&str, &str)] = &[\n",
    );
    for (code, f) in files(&dir) {
        println!("cargo::rerun-if-changed={}", f.display());
        writeln!(out, "    ({code:?}, include_str!({:?})),", f.display().to_string()).unwrap();
    }
    out.push_str("];\n");
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    std::fs::write(out_dir.join("i18n_files.rs"), out).unwrap();
}
