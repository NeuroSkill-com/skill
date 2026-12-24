// SPDX-License-Identifier: GPL-3.0-only
//! Translation checks over crates/skill-i18n/i18n/<lang>/*.ts, en/ being the
//! source of truth.
//!
//!   cargo xtask i18n            report missing keys per locale
//!   cargo xtask i18n --check    exit 1 if any locale misses a key
//!   cargo xtask i18n --fix      append the English value for each missing key,
//!                               under a "TODO: translate" marker
//!   cargo xtask i18n-locales    exit 1 if any locale still has such a marker

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use regex::Regex;

use crate::util::{self, read, write};

const I18N_DIR: &str = "crates/skill-i18n/i18n";
const SOURCE: &str = "en";
const TODO_MARKER: &str = "TODO: translate";

/// Locale directories (with an index.ts) other than the source, sorted.
fn locales() -> Vec<String> {
    let mut out: Vec<String> = fs::read_dir(I18N_DIR)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n != SOURCE && Path::new(I18N_DIR).join(n).join("index.ts").exists())
        .collect();
    out.sort();
    out
}

/// The namespace files compared, in order. ssvep.ts and validation.ts are not
/// (yet): their translations were never checked, and validation.ts is still
/// English-only in every locale.
const NS_FILES: [&str; 16] = [
    "common",
    "dashboard",
    "settings",
    "search",
    "calibration",
    "history",
    "hooks",
    "llm",
    "onboarding",
    "screenshots",
    "tts",
    "perm",
    "help",
    "help-ref",
    "ui",
    "virtual-eeg",
];

fn namespaces(_dir: &Path) -> Vec<String> {
    NS_FILES.iter().map(|s| s.to_string()).collect()
}

/// (key, raw value) pairs of a .ts locale file: `"key": "value"`, `'value'` or
/// `` `value` ``, the value possibly on the next line.
pub fn extract_keys(src: &str) -> Vec<(String, String)> {
    let re = Regex::new(r#"(?ms)^\s*"([^"]+)"\s*:\s*(?:"((?:[^"\\]|\\.)*)"|'((?:[^'\\]|\\.)*)'|`((?:[^`\\]|\\.)*)`)"#)
        .unwrap();
    re.captures_iter(src)
        .map(|c| {
            let v = c.get(2).or(c.get(3)).or(c.get(4)).map(|m| m.as_str()).unwrap_or("");
            (c[1].to_string(), v.to_string())
        })
        .collect()
}

fn keys_of(dir: &Path, ns: &str) -> Vec<(String, String)> {
    read(dir.join(format!("{ns}.ts")))
        .map(|s| extract_keys(&s))
        .unwrap_or_default()
}

/// Append `missing` (English values) before the file's closing `};`.
fn append_missing(path: &Path, missing: &[(String, String)], lang: &str) -> Result<()> {
    let src = read(path)?;
    let Some(close) = src.rfind("};") else { return Ok(()) };
    let mut lines = vec![
        String::new(),
        format!("  // ── Auto-synced from en/ ({}) ──", util::today_utc()),
        format!("  // {TODO_MARKER} the following {} key(s) into {lang}", missing.len()),
    ];
    lines.extend(missing.iter().map(|(k, v)| format!("  \"{k}\": \"{v}\",")));
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let var = Regex::new("-([a-z])")
        .unwrap()
        .replace_all(&stem, |c: &regex::Captures| c[1].to_uppercase());
    write(
        path,
        format!("{}{}\n}};\n\nexport default {var};\n", &src[..close], lines.join("\n")),
    )
}

pub fn sync(args: Vec<String>) -> Result<()> {
    let fix = args.iter().any(|a| a == "--fix");
    let check = args.iter().any(|a| a == "--check");
    let en = PathBuf::from(I18N_DIR).join(SOURCE);
    if !en.exists() {
        bail!("[sync-i18n] Missing source locale directory: {I18N_DIR}/{SOURCE}");
    }
    let locs = locales();
    if locs.is_empty() {
        bail!("[sync-i18n] No non-source locales found under {I18N_DIR}");
    }
    let en_ns = namespaces(&en);
    let mut total = 0;
    for lang in &locs {
        let dir = Path::new(I18N_DIR).join(lang);
        let loc_keys: std::collections::HashSet<String> = namespaces(&dir)
            .iter()
            .flat_map(|ns| keys_of(&dir, ns))
            .map(|(k, _)| k)
            .collect();
        let mut missing_here = 0;
        for ns in &en_ns {
            let missing: Vec<(String, String)> = keys_of(&en, ns)
                .into_iter()
                .filter(|(k, _)| !loc_keys.contains(k))
                .collect();
            if missing.is_empty() {
                continue;
            }
            missing_here += missing.len();
            if fix {
                let file = dir.join(format!("{ns}.ts"));
                if file.exists() {
                    append_missing(&file, &missing, lang)?;
                }
            } else if !check {
                let shown: Vec<&str> = missing.iter().take(10).map(|(k, _)| k.as_str()).collect();
                println!(
                    "  {lang}/{ns}.ts: {} missing: {}{}",
                    missing.len(),
                    shown.join(", "),
                    if missing.len() > 10 { ", …" } else { "" }
                );
            }
        }
        total += missing_here;
        if missing_here > 0 && check {
            eprintln!("[sync-i18n] {lang}: {missing_here} key(s) missing (scripts/cli.sh sync i18n --fix)");
        }
    }
    if total == 0 {
        println!(
            "[sync-i18n] OK: every locale ({}) has every English key",
            locs.join(", ")
        );
    } else if fix {
        println!("[sync-i18n] Appended {total} English fallback(s), marked \"{TODO_MARKER}\"");
    } else if !check {
        println!("[sync-i18n] {total} key(s) missing in total");
    }
    if check && total > 0 {
        return Err(util::exit(1));
    }
    Ok(())
}

fn ts_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            ts_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "ts") {
            out.push(p);
        }
    }
}

/// No locale may ship the "TODO: translate" fallbacks `--fix` writes.
pub fn check_locales() -> Result<()> {
    let locs = locales();
    if locs.is_empty() {
        eprintln!("[i18n-locales] No non-source locales found under {I18N_DIR}");
        return Err(util::exit(1));
    }
    let mut failed = false;
    for lang in &locs {
        let mut files = vec![];
        ts_files(&Path::new(I18N_DIR).join(lang), &mut files);
        files.sort();
        let offenders: Vec<PathBuf> = files
            .into_iter()
            .filter(|f| read(f).is_ok_and(|s| s.contains(TODO_MARKER)))
            .collect();
        if !offenders.is_empty() {
            failed = true;
            eprintln!("[i18n-locales] {lang} has untranslated fallback markers:");
            for f in offenders {
                eprintln!("  - {}", f.display());
            }
        }
    }
    if failed {
        return Err(util::exit(1));
    }
    println!(
        "[i18n-locales] OK ({}) contain no TODO fallback markers",
        locs.join(", ")
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_the_shapes_the_files_use() {
        let src = "const x = {\n  \"a.b\": \"one \\\"q\\\"\",\n  \"c\":\n    'two',\n  \"d\": `three\nlines`,\n};\n";
        let k = extract_keys(src);
        assert_eq!(k[0], ("a.b".into(), "one \\\"q\\\"".into()));
        assert_eq!(k[1], ("c".into(), "two".into()));
        assert_eq!(k[2], ("d".into(), "three\nlines".into()));
    }
}
