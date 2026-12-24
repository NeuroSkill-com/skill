// SPDX-License-Identifier: GPL-3.0-only
//! `cargo xtask assemble`: the app (skill-app, the daemon inside) as a portable
//! folder for Windows and Linux, archived:
//!
//!   target/<triple>/release/bundle/native/NeuroSkill/
//!     neuroskill[.exe]
//!     resources/…            (app/app.json's resources)
//!     <--extra files>        (libopenblas.dll on Windows)
//!     <--extra-dir DLLs>     (the VC++ runtime, app-local, on Windows)
//!   target/<triple>/release/bundle/native/NeuroSkill_<ver>_<os>-<arch>.tar.gz
//!
//! The app finds `resources/` beside its executable. On Linux the archive is the
//! update (laid over the installed folder file by file); on Windows the folder
//! goes into the installer (scripts/create-windows-nsis.ps1). macOS has its own
//! bundle (scripts/assemble-macos-app.sh).
//!
//! On Windows it then reads the exe's import table and fails if a DLL it loads
//! is neither in the folder nor part of Windows: the list of files to ship is
//! checked against what the linker recorded, not trusted (#115: 0.1.3 imported
//! libopenblas.dll and shipped openblas.dll).
//!
//! Prints `dir=…`, `exe=…` and `tar=…` (also to $GITHUB_OUTPUT when set).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Result};
use regex::Regex;

use crate::util::{self, read_json};

// The VC++ runtime is five DLLs; leave room for a toolset that adds a few.
const MAX_EXTRA_DIR_DLLS: usize = 16;

const USAGE: &str = "Usage: cargo xtask assemble --target <triple> --version <ver> \
                     [--extra <file>]... [--extra-dir <dir of DLLs>]... [--debug]";

/// Redistributables that build machines (GitHub runners included) have in
/// System32 but users may not: these must be in the folder.
fn must_ship(name: &str) -> bool {
    Regex::new(r"(?i)^(vcruntime|msvcp|concrt|vccorlib|vcomp|libopenblas|openblas)")
        .unwrap()
        .is_match(name)
}

pub fn main(args: Vec<String>) -> Result<()> {
    let (mut target, mut version, mut extra, mut release) = (String::new(), String::new(), vec![], true);
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--target" => target = it.next().unwrap_or_default(),
            "--version" => version = it.next().unwrap_or_default(),
            "--extra" => extra.push(PathBuf::from(it.next().unwrap_or_default())),
            "--extra-dir" => {
                // Every DLL in it (the VC++ runtime's directory, staged by
                // ensure-vcredist.ps1). A handful at most: a shared folder such
                // as System32 here put thousands of Windows DLLs in the installer.
                let d = PathBuf::from(it.next().unwrap_or_default());
                let mut dlls: Vec<PathBuf> = fs::read_dir(&d)
                    .map_err(|e| anyhow!("--extra-dir {}: {e}", d.display()))?
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("dll")))
                    .collect();
                if dlls.len() > MAX_EXTRA_DIR_DLLS {
                    bail!(
                        "--extra-dir {} holds {} DLLs (at most {MAX_EXTRA_DIR_DLLS}); pass a folder of just the ones to ship",
                        d.display(),
                        dlls.len()
                    );
                }
                dlls.sort();
                extra.extend(dlls);
            }
            "--debug" => release = false,
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            other => bail!("unknown argument {other}\n{USAGE}"),
        }
    }
    if target.is_empty() || version.is_empty() {
        bail!("--target and --version are required\n{USAGE}");
    }
    let (dir, exe, tar) = assemble(&target, &version, &extra, release)?;
    let lines = format!("dir={}\nexe={}\ntar={}", dir.display(), exe.display(), tar.display());
    println!("{lines}");
    for l in lines.lines() {
        if let Some((k, v)) = l.split_once('=') {
            if let Ok(p) = std::env::var("GITHUB_OUTPUT") {
                use std::io::Write;
                if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(p) {
                    let _ = writeln!(f, "{k}={v}");
                }
            }
        }
    }
    Ok(())
}

/// `windows-x86_64`, `linux-aarch64`, … as the updater's platform keys.
fn platform_of(triple: &str) -> Result<String> {
    let arch = if triple.starts_with("aarch64") {
        "aarch64"
    } else {
        "x86_64"
    };
    let os = if triple.contains("windows") {
        "windows"
    } else if triple.contains("linux") {
        "linux"
    } else {
        bail!("{triple}: macOS uses scripts/assemble-macos-app.sh")
    };
    Ok(format!("{os}-{arch}"))
}

fn copy_recursive(from: &Path, to: &Path) -> Result<()> {
    if from.is_dir() {
        fs::create_dir_all(to)?;
        for e in fs::read_dir(from)?.flatten() {
            copy_recursive(&e.path(), &to.join(e.file_name()))?;
        }
    } else {
        if let Some(p) = to.parent() {
            fs::create_dir_all(p)?;
        }
        fs::copy(from, to)?;
    }
    Ok(())
}

fn assemble(target: &str, version: &str, extra: &[PathBuf], release: bool) -> Result<(PathBuf, PathBuf, PathBuf)> {
    let app = read_json("app/app.json")?;
    let folder = app["productName"].as_str().unwrap_or("NeuroSkill").to_string();
    let executable = app["executable"].as_str().unwrap_or("neuroskill").to_string();
    let platform = platform_of(target)?;
    let windows = platform.starts_with("windows");
    let root = util::root();
    let target_dir = root
        .join("target")
        .join(target)
        .join(if release { "release" } else { "debug" });
    let built = target_dir.join(if windows { "skill-app.exe" } else { "skill-app" });
    if !built.exists() {
        bail!("{}: build it first (cargo xtask build)", built.display());
    }
    let out = target_dir.join("bundle").join("native");
    let dir = out.join(&folder);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;

    let exe = dir.join(if windows {
        format!("{executable}.exe")
    } else {
        executable
    });
    fs::copy(&built, &exe)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755))?;
    }

    // The app's resources, under resources/ (as in the macOS bundle).
    for (src, dst) in app["resources"].as_object().into_iter().flatten() {
        let from = root.join("app").join(src);
        if !from.exists() {
            eprintln!("[assemble-native] skipping missing resource {src}");
            continue;
        }
        copy_recursive(&from, &dir.join("resources").join(dst.as_str().unwrap_or(src)))?;
    }
    fs::create_dir_all(dir.join("resources"))?;

    for f in extra {
        if !f.exists() {
            bail!("{}: no such file", f.display());
        }
        fs::copy(f, dir.join(f.file_name().unwrap_or_default()))?;
    }
    if windows {
        check_dlls(&dir, &exe)?;
    }

    // ASCII file name: it ends up in a URL.
    let tar = out.join(format!("{folder}_{version}_{platform}.tar.gz"));
    let _ = fs::remove_file(&tar);
    util::run(&[
        "tar",
        "-czf",
        &tar.to_string_lossy(),
        "-C",
        &out.to_string_lossy(),
        &folder,
    ])?;
    Ok((dir, exe, tar))
}

/// The DLL names a PE file imports, normal and delay-loaded (what
/// `dumpbin /dependents` prints, without needing a VS shell).
pub fn pe_imports(b: &[u8]) -> Result<Vec<String>> {
    let bad = |why: String| anyhow!("not a PE file ({why})");
    let u16_at = |o: usize| b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]));
    let u32_at = |o: usize| b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]));
    if b.len() < 0x40 || &b[..2] != b"MZ" {
        return Err(bad("no MZ header".into()));
    }
    let pe = u32_at(0x3c).unwrap() as usize;
    if b.get(pe..pe + 4) != Some(b"PE\0\0") {
        return Err(bad("no PE signature".into()));
    }
    let sections = u16_at(pe + 6).ok_or_else(|| bad("truncated".into()))? as usize;
    let opt = pe + 24;
    let opt_size = u16_at(pe + 20).ok_or_else(|| bad("truncated".into()))? as usize;
    let magic = u16_at(opt).ok_or_else(|| bad("truncated".into()))?;
    if magic != 0x10b && magic != 0x20b {
        return Err(bad(format!("optional header magic {magic:x}")));
    }
    let plus = magic == 0x20b;
    let dir_count = u32_at(opt + if plus { 108 } else { 92 }).unwrap_or(0) as usize;
    let dirs = opt + if plus { 112 } else { 96 };
    let dir = |i: usize| {
        if i < dir_count {
            u32_at(dirs + i * 8).unwrap_or(0)
        } else {
            0
        }
    };
    let table = opt + opt_size;
    let offset_of = |rva: u32| -> Result<usize> {
        for i in 0..sections {
            let s = table + i * 40;
            let va = u32_at(s + 12).unwrap_or(0);
            let size = u32_at(s + 8).unwrap_or(0).max(u32_at(s + 16).unwrap_or(0));
            if rva >= va && rva < va.saturating_add(size) {
                return Ok((rva - va) as usize + u32_at(s + 20).unwrap_or(0) as usize);
            }
        }
        Err(bad(format!("RVA {rva:x} outside every section")))
    };
    let cstr = |rva: u32| -> Result<String> {
        let at = offset_of(rva)?;
        let rest = b.get(at..).unwrap_or(&[]);
        let end = rest.iter().position(|&c| c == 0).unwrap_or(rest.len());
        Ok(String::from_utf8_lossy(&rest[..end]).into_owned())
    };
    let mut names: Vec<String> = vec![];
    let mut add = |n: String| {
        if !names.contains(&n) {
            names.push(n);
        }
    };
    // IMAGE_IMPORT_DESCRIPTOR: 20 bytes, Name RVA at +12, ends with a zeroed one.
    let imports = dir(1);
    if imports != 0 {
        let mut d = offset_of(imports)?;
        while let Some(name) = u32_at(d + 12).filter(|_| d + 20 <= b.len()) {
            if name == 0 {
                break;
            }
            add(cstr(name)?);
            d += 20;
        }
    }
    // ImgDelayDescr: 32 bytes, DllNameRVA at +4, ends with a zeroed one.
    let delayed = dir(13);
    if delayed != 0 {
        let mut d = offset_of(delayed)?;
        while let Some(name) = u32_at(d + 4).filter(|_| d + 32 <= b.len()) {
            if name == 0 {
                break;
            }
            add(cstr(name)?);
            d += 32;
        }
    }
    Ok(names)
}

/// The imported DLLs that the folder does not provide and Windows may not
/// either. `system(name)` says whether Windows has it; off Windows there is no
/// System32 to ask, so pass None and only redistributables are judged.
pub fn unshipped_dlls(imports: &[String], shipped: &[String], system: Option<&dyn Fn(&str) -> bool>) -> Vec<String> {
    let have: Vec<String> = shipped.iter().map(|f| f.to_lowercase()).collect();
    imports
        .iter()
        .filter(|d| {
            let n = d.to_lowercase();
            if have.contains(&n) {
                return false;
            }
            if must_ship(&n) {
                return true;
            }
            if n.starts_with("api-ms-") || n.starts_with("ext-ms-") {
                return false; // API sets, resolved by the loader
            }
            system.is_some_and(|s| !s(&n))
        })
        .cloned()
        .collect()
}

fn check_dlls(dir: &Path, exe: &Path) -> Result<()> {
    let imports = pe_imports(&fs::read(exe)?)?;
    let shipped: Vec<String> = fs::read_dir(dir)?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let sys32 = cfg!(windows)
        .then(|| PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into())).join("System32"));
    let in_sys32 = |n: &str| sys32.as_ref().is_some_and(|d| d.join(n).exists());
    let missing = unshipped_dlls(
        &imports,
        &shipped,
        sys32.as_ref().map(|_| &in_sys32 as &dyn Fn(&str) -> bool),
    );
    let name = exe.file_name().unwrap_or_default().to_string_lossy();
    if !missing.is_empty() {
        bail!(
            "{name} imports {}, not in {}{}; pass it with --extra / --extra-dir",
            missing.join(", "),
            dir.display(),
            if sys32.is_some() { "" } else { " (a redistributable)" }
        );
    }
    if sys32.is_none() {
        eprintln!("[assemble-native] not on Windows: only redistributable DLLs were checked");
    }
    eprintln!("[assemble-native] {name} imports {}", imports.join(", "));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn dll_rules() {
        let imp = s(&[
            "KERNEL32.dll",
            "libopenblas.dll",
            "VCRUNTIME140.dll",
            "api-ms-win-crt-runtime-l1-1-0.dll",
            "foo.dll",
        ]);
        let sys = |n: &str| ["kernel32.dll", "vcruntime140.dll"].contains(&n);
        let sys: &dyn Fn(&str) -> bool = &sys;
        // #115: the 0.1.3 folder.
        assert_eq!(
            unshipped_dlls(
                &imp,
                &s(&["neuroskill.exe", "openblas.dll", "vcruntime140.dll"]),
                Some(sys)
            ),
            s(&["libopenblas.dll", "foo.dll"])
        );
        assert!(unshipped_dlls(&imp, &s(&["libopenblas.dll", "VCRUNTIME140.dll", "foo.dll"]), Some(sys)).is_empty());
        // In System32 on the build box is not enough for the VC++ runtime.
        assert_eq!(
            unshipped_dlls(&imp, &s(&["libopenblas.dll", "foo.dll"]), Some(sys)),
            s(&["VCRUNTIME140.dll"])
        );
        assert_eq!(
            unshipped_dlls(&imp, &s(&["openblas.dll"]), None),
            s(&["libopenblas.dll", "VCRUNTIME140.dll"])
        );
    }

    /// A minimal PE32+ with one import and one delay-import descriptor.
    #[test]
    fn reads_import_tables() {
        let mut b = vec![0u8; 0x400];
        b[..2].copy_from_slice(b"MZ");
        b[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        let pe = 0x80;
        b[pe..pe + 4].copy_from_slice(b"PE\0\0");
        b[pe + 6..pe + 8].copy_from_slice(&1u16.to_le_bytes()); // one section
        let opt_size = 112 + 16 * 8;
        b[pe + 20..pe + 22].copy_from_slice(&(opt_size as u16).to_le_bytes());
        let opt = pe + 24;
        b[opt..opt + 2].copy_from_slice(&0x20bu16.to_le_bytes());
        b[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());
        let dirs = opt + 112;
        // Section: VA 0x1000, raw at 0x200, size 0x200.
        let sec = opt + opt_size;
        b[sec + 8..sec + 12].copy_from_slice(&0x200u32.to_le_bytes());
        b[sec + 12..sec + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        b[sec + 16..sec + 20].copy_from_slice(&0x200u32.to_le_bytes());
        b[sec + 20..sec + 24].copy_from_slice(&0x200u32.to_le_bytes());
        let rva = |off: usize| (off - 0x200 + 0x1000) as u32;
        // Import directory at 0x200, its name at 0x300; delay at 0x240, name at 0x320.
        b[dirs + 8..dirs + 12].copy_from_slice(&rva(0x200).to_le_bytes());
        b[0x200 + 12..0x200 + 16].copy_from_slice(&rva(0x300).to_le_bytes());
        b[0x300..0x30c].copy_from_slice(b"KERNEL32.dll");
        b[dirs + 13 * 8..dirs + 13 * 8 + 4].copy_from_slice(&rva(0x240).to_le_bytes());
        b[0x240 + 4..0x240 + 8].copy_from_slice(&rva(0x320).to_le_bytes());
        b[0x320..0x32f].copy_from_slice(b"libopenblas.dll");
        assert_eq!(pe_imports(&b).unwrap(), s(&["KERNEL32.dll", "libopenblas.dll"]));
        assert!(pe_imports(b"not a pe at all, definitely not, no no no no no no no no no").is_err());
    }
}
