// SPDX-License-Identifier: GPL-3.0-only
//! The product compile recipe: the app (skill-app, the daemon inside, with the
//! OS umbrella feature) → skill-tty (not on Windows) → optionally the standalone
//! daemon (headless use). Release CI, dry runs and `scripts/cli.sh build` all
//! use it, so feature flags cannot drift.
//!
//! OS umbrellas (exactly one):
//!   apple   — Metal
//!   linux   — CUDA + wgpu (runtime: CUDA → wgpu → CPU)
//!   windows — CUDA + wgpu (runtime: CUDA → wgpu → CPU)
//!
//! rlx-cuda uses cudarc dynamic loading: no CUDA toolkit is needed to compile;
//! missing NVIDIA drivers are a runtime concern, not a build flavour.

use std::process::Command;

use anyhow::{bail, Result};

use crate::util::{self, CommandFailed};

// ── Target triples ───────────────────────────────────────────────────────────

/// (input, canonical triple, macOS hardware profile). MacBook Neo (A18 Pro,
/// 8 GB) uses the M-series triple; its aliases set SKILL_MAC_PROFILE=neo.
const ALIASES: &[(&str, &str, &str)] = &[
    ("mac-neo", "aarch64-apple-darwin", "neo"),
    ("aarch64-apple-darwin-neo", "aarch64-apple-darwin", "neo"),
    ("apple-a18", "aarch64-apple-darwin", "neo"),
    ("mac-arm64", "aarch64-apple-darwin", "default"),
    ("macos-arm64", "aarch64-apple-darwin", "default"),
];

/// Canonical triple + profile for a triple or alias. Unknown inputs pass
/// through unchanged; empty means the host.
pub fn resolve_target(input: &str) -> (String, &'static str) {
    let key = input.trim();
    if key.is_empty() {
        let host = host_triple();
        return (
            if host.is_empty() {
                "aarch64-apple-darwin".into()
            } else {
                host.into()
            },
            "default",
        );
    }
    match ALIASES.iter().find(|(a, _, _)| a.eq_ignore_ascii_case(key)) {
        Some((_, t, p)) => (t.to_string(), p),
        None => (key.to_string(), "default"),
    }
}

pub fn host_triple() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        _ => "",
    }
}

/// The skill-daemon OS umbrella feature for a triple.
pub fn daemon_os_feature(triple: &str) -> Result<&'static str> {
    if triple.contains("apple-darwin") {
        Ok("apple")
    } else if triple.contains("linux") {
        Ok("linux")
    } else if triple.contains("windows") {
        Ok("windows")
    } else {
        bail!(
            "Cannot map target triple \"{}\" to a skill-daemon OS feature (expected *apple-darwin* / *linux* / \
             *windows*). Pass an explicit product target.",
            if triple.is_empty() { "(empty)" } else { triple }
        )
    }
}

// ── compile-product ──────────────────────────────────────────────────────────

const HELP: &str = "
Usage: cargo xtask build [options]       (scripts/cli.sh build)

Build the app (skill-app: the daemon inside, OS umbrella feature) → skill-tty
(non-Windows targets) → optionally the standalone daemon. Linux/Windows
compile CUDA + wgpu; missing NVIDIA drivers fall back at runtime
(CUDA → wgpu → CPU).

Options:
  --target <triple>     Rust target (default: host / CARGO_BUILD_TARGET)
  --release             Release profile (default)
  --debug / --dev       Debug profile
  --locked              Pass --locked to cargo
  --timings             Pass --timings only on the app build
  --skip-app            Do not build the app
  --with-daemon         Also build the standalone skill-daemon (headless use)
  --skip-tty            Do not build skill-tty
  --with-tty            Force skill-tty even on Windows targets
  --zig                 Build with `cargo zigbuild` (cross-compile macOS from
                        Linux; needs zig, cargo-zigbuild and SDKROOT=<MacOSX.sdk>)
  --verify-features     cargo-tree proof of OS backends (default on release)
  --no-verify-features  Skip feature proof
";

#[derive(Default)]
struct Opts {
    target: Option<String>,
    debug: bool,
    locked: bool,
    timings: bool,
    skip_app: bool,
    daemon: bool,
    tty: Option<bool>,
    verify: Option<bool>,
    zig: bool,
}

fn cargo(args: &[String]) -> Result<()> {
    let status = Command::new("cargo").args(args).current_dir(util::root()).status()?;
    if !status.success() {
        bail!(CommandFailed {
            argv: format!("cargo {}", args.join(" ")),
            code: status.code(),
            signal: None
        });
    }
    Ok(())
}

/// Post-build proof that the OS umbrella pulled the expected LLM backends into
/// skill-llm (package names are stable in `cargo tree`; feature names are not).
fn verify_daemon_features(os: &str, triple: &str) -> Result<()> {
    let want: &[&str] = match os {
        "apple" => &["rlx-metal ", "rlx-wgpu "],
        _ => &["rlx-cuda ", "rlx-wgpu "],
    };
    // macOS ships without MLX: the app never bundled mlx.metallib, so MLX could
    // not run, and probing it crashed the daemon (0.1.0-rc.8).
    let forbidden: &[&str] = if os == "apple" {
        &["rlx-mlx ", "rlx-mlx-sys "]
    } else {
        &[]
    };
    // skill-llm alone, so other crates' backends don't mask the LLM umbrella;
    // stdout only (stderr can mention sibling-overlay duplicates).
    let text = util::out_checked(&[
        "cargo",
        "tree",
        "-p",
        "skill-llm",
        "--features",
        os,
        "--prefix",
        "none",
        "--target",
        triple,
    ])?;
    let missing: Vec<&str> = want.iter().filter(|p| !text.contains(*p)).map(|p| p.trim()).collect();
    if !missing.is_empty() {
        bail!(
            "Feature proof failed for skill-llm --features {os}: missing [{}]",
            missing.join(", ")
        );
    }
    let present: Vec<&str> = forbidden
        .iter()
        .filter(|p| text.contains(*p))
        .map(|p| p.trim())
        .collect();
    if !present.is_empty() {
        bail!(
            "Feature proof failed for skill-llm --features {os}: must not include [{}]",
            present.join(", ")
        );
    }
    let names: Vec<&str> = want.iter().map(|p| p.trim()).collect();
    println!("[compile-product] feature proof ok ({os}: {})", names.join(", "));
    Ok(())
}

pub fn main(args: Vec<String>) -> Result<()> {
    let mut o = Opts::default();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--target" => o.target = it.next(),
            "--release" => o.debug = false,
            "--debug" | "--dev" => o.debug = true,
            "--locked" => o.locked = true,
            "--timings" => o.timings = true,
            "--skip-app" => o.skip_app = true,
            "--with-daemon" => o.daemon = true,
            // Before the app took the daemon in: both are what happens anyway.
            "--with-native" | "--skip-daemon" => {}
            "--skip-tty" => o.tty = Some(false),
            "--with-tty" => o.tty = Some(true),
            "--zig" => o.zig = true,
            "--no-verify-features" => o.verify = Some(false),
            "--verify-features" => o.verify = Some(true),
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            other => bail!("Unknown compile-product flag: {other}"),
        }
    }
    compile(o)
}

fn compile(o: Opts) -> Result<()> {
    let release = !o.debug;
    let verify = o.verify.unwrap_or(o.locked || release);
    let raw = o
        .target
        .clone()
        .or_else(|| std::env::var("CARGO_BUILD_TARGET").ok())
        .filter(|t| !t.is_empty());
    let (triple, profile) = resolve_target(raw.as_deref().unwrap_or(host_triple()));
    if profile != "default" {
        std::env::set_var("SKILL_MAC_PROFILE", profile);
    }
    let os = daemon_os_feature(&triple)?;
    if o.zig && triple.contains("apple-darwin") {
        zig_macos_linker(&triple);
    }
    // An explicit --target means a separate target/<triple>/ tree and a full
    // rebuild; for host debug builds that only duplicates target/debug.
    // Release builds keep it (packaging expects target/<triple>/release).
    let use_target = release || raw.is_some() || triple != host_triple();
    let tty = o.tty.unwrap_or(!triple.contains("windows"));
    let base = |extra: &[&str], timings: bool| -> Vec<String> {
        let sub = if o.zig { "zigbuild" } else { "build" };
        let mut a: Vec<String> = std::iter::once(sub)
            .chain(extra.iter().copied())
            .map(String::from)
            .collect();
        if release {
            a.push("--release".into());
        }
        if o.locked {
            a.push("--locked".into());
        }
        if timings {
            a.push("--timings".into());
        }
        if use_target {
            a.extend(["--target".into(), triple.clone()]);
        }
        a
    };
    println!(
        "[compile-product] target={triple} os={os} release={release} locked={} timings={}(app-only) app={} tty={tty} \
         daemon={} zig={}",
        o.locked, o.timings, !o.skip_app, o.daemon, o.zig
    );
    if !o.skip_app {
        // Never --no-default-features: the OS umbrellas include `product`.
        cargo(&base(&["-p", "skill-app", "--features", os], o.timings))?;
        if verify {
            verify_daemon_features(os, &triple)?;
        }
    }
    if tty {
        cargo(&base(&["-p", "skill-tty"], false))?;
    }
    if o.daemon {
        cargo(&base(&["-p", "skill-daemon", "--features", os], false))?;
    }
    Ok(())
}

/// cargo-zigbuild keeps a linker that is already set, so put
/// scripts/zig-macos-linker.sh in front of its `zig cc` (see the script for
/// the `-force_load` rewrite it works around).
fn zig_macos_linker(triple: &str) {
    let var = format!("CARGO_TARGET_{}_LINKER", triple.to_uppercase().replace('-', "_"));
    if std::env::var_os(&var).is_some() {
        return;
    }
    let script = util::root().join("scripts/zig-macos-linker.sh");
    let arch = triple.split('-').next().unwrap_or("aarch64");
    std::env::set_var(&var, &script);
    std::env::set_var("ZIG_MACOS_TARGET", format!("{arch}-macos-none"));
    println!("[compile-product] {var}={}", script.display());
}

/// `cargo xtask target resolve|profile|detect <input>`.
pub fn target_cmd(args: Vec<String>) -> Result<()> {
    let input = args.get(1).map(String::as_str).unwrap_or("");
    match args.first().map(String::as_str) {
        Some("resolve") => println!("{}", resolve_target(input).0),
        Some("profile") => println!("{}", resolve_target(input).1),
        Some("detect") => println!("{}", host_triple()),
        _ => {
            eprintln!("Usage: cargo xtask target <resolve|profile|detect> [input]");
            return Err(util::exit(1));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets() {
        assert_eq!(resolve_target("mac-neo"), ("aarch64-apple-darwin".into(), "neo"));
        assert_eq!(resolve_target("MAC-ARM64"), ("aarch64-apple-darwin".into(), "default"));
        assert_eq!(
            resolve_target("x86_64-pc-windows-msvc"),
            ("x86_64-pc-windows-msvc".into(), "default")
        );
        assert_eq!(
            resolve_target("riscv64gc-unknown-linux-gnu").0,
            "riscv64gc-unknown-linux-gnu"
        );
        assert_eq!(daemon_os_feature("aarch64-apple-darwin").unwrap(), "apple");
        assert_eq!(daemon_os_feature("aarch64-unknown-linux-gnu").unwrap(), "linux");
        assert_eq!(daemon_os_feature("x86_64-pc-windows-msvc").unwrap(), "windows");
        assert!(daemon_os_feature("wasm32-unknown-unknown").is_err());
    }
}
