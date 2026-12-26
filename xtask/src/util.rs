// SPDX-License-Identifier: GPL-3.0-only
//! Process, git, GitHub Actions and JSON helpers shared by every command.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use anyhow::{bail, Context, Result};
use serde_json::Value;

pub const WIN: bool = cfg!(windows);

/// The repository root (xtask/..). `main` makes it the working directory, so
/// relative paths everywhere below are repo-relative.
pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask/ has a parent")
        .to_path_buf()
}

/// Exit with `code`, after the message (if any) was printed. Carried as an
/// error so destructors and `finally`-style cleanup still run.
#[derive(Debug)]
pub struct Exit(pub i32);

impl std::fmt::Display for Exit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "exit {}", self.0)
    }
}

impl std::error::Error for Exit {}

pub fn exit(code: i32) -> anyhow::Error {
    Exit(code).into()
}

// ── Running commands ─────────────────────────────────────────────────────────

fn command(argv: &[&str]) -> Command {
    let mut c = Command::new(argv[0]);
    c.args(&argv[1..]);
    c
}

/// Run with inherited stdio; Err unless it exits 0.
pub fn run(argv: &[&str]) -> Result<()> {
    let status = command(argv)
        .status()
        .with_context(|| format!("could not run {}", argv[0]))?;
    if !status.success() {
        bail!(CommandFailed {
            argv: argv.join(" "),
            code: status.code(),
            signal: signal_of(&status)
        });
    }
    Ok(())
}

/// Run with inherited stdio; true when it exits 0 (false if it cannot start).
pub fn run_ok(argv: &[&str]) -> bool {
    command(argv).status().map(|s| s.success()).unwrap_or(false)
}

/// Run with stdout/stderr captured. Err only if it cannot start.
pub fn capture(argv: &[&str]) -> Result<Output> {
    command(argv)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("could not run {}", argv[0]))
}

/// Trimmed stdout, or "" if the command fails or cannot start.
pub fn out(argv: &[&str]) -> String {
    match capture(argv) {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => String::new(),
    }
}

/// Trimmed stdout of a command that must succeed.
pub fn out_checked(argv: &[&str]) -> Result<String> {
    let o = capture(argv)?;
    if !o.status.success() {
        bail!(
            "{} failed ({}): {}",
            argv.join(" "),
            o.status,
            String::from_utf8_lossy(&o.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

pub fn git(args: &[&str]) -> String {
    let mut argv = vec!["git"];
    argv.extend_from_slice(args);
    out(&argv)
}

/// A command that exited non-zero (or was killed).
#[derive(Debug)]
pub struct CommandFailed {
    pub argv: String,
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

impl std::fmt::Display for CommandFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (self.code, self.signal) {
            (Some(c), _) => write!(f, "Command failed (exit {c}): {}", self.argv),
            (None, Some(s)) => write!(f, "Command killed by signal {s}: {}", self.argv),
            _ => write!(f, "Command failed: {}", self.argv),
        }
    }
}

impl std::error::Error for CommandFailed {}

#[cfg(unix)]
fn signal_of(status: &std::process::ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    status.signal()
}

#[cfg(not(unix))]
fn signal_of(_: &std::process::ExitStatus) -> Option<i32> {
    None
}

/// Is `tool` on PATH?
pub fn have(tool: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    let exts: Vec<String> = if WIN {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into())
            .split(';')
            .map(|e| e.to_ascii_lowercase())
            .chain([String::new()])
            .collect()
    } else {
        vec![String::new()]
    };
    std::env::split_paths(&path).any(|dir| exts.iter().any(|e| dir.join(format!("{tool}{e}")).is_file()))
}

// ── GitHub Actions ───────────────────────────────────────────────────────────

fn append(var: &str, line: &str) {
    if let Ok(p) = std::env::var(var) {
        use std::io::Write;
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{line}");
        }
    }
}

pub fn gh_output(prefix: &str, key: &str, value: &str) {
    append("GITHUB_OUTPUT", &format!("{key}={value}"));
    println!("[{prefix}] output {key}={value}");
}

pub fn gh_env(prefix: &str, key: &str, value: &str) {
    append("GITHUB_ENV", &format!("{key}={value}"));
    println!("[{prefix}] env {key}={value}");
}

pub fn gh_path(prefix: &str, dir: &str) {
    append("GITHUB_PATH", dir);
    println!("[{prefix}] path +={dir}");
}

// ── Files ────────────────────────────────────────────────────────────────────

pub fn read(path: impl AsRef<Path>) -> Result<String> {
    let p = path.as_ref();
    fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))
}

pub fn write(path: impl AsRef<Path>, content: impl AsRef<[u8]>) -> Result<()> {
    let p = path.as_ref();
    fs::write(p, content).with_context(|| format!("writing {}", p.display()))
}

pub fn read_json(path: impl AsRef<Path>) -> Result<Value> {
    let p = path.as_ref();
    serde_json::from_str(&read(p)?).with_context(|| format!("parsing {}", p.display()))
}

/// Total size of the files under `dir` (symlinks not followed), 0 if absent.
pub fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else { return 0 };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_symlink() => 0,
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(_) => e.metadata().map(|m| m.len()).unwrap_or(0),
            Err(_) => 0,
        })
        .sum()
}

/// 1.23 GB / 4.5 MB / 6.7 KB / 89 B (binary units, as the old scripts printed).
pub fn fmt_bytes(b: u64) -> String {
    let f = b as f64;
    const K: f64 = 1024.0;
    if f >= K * K * K {
        format!("{:.2} GB", f / (K * K * K))
    } else if f >= K * K {
        format!("{:.1} MB", f / (K * K))
    } else if f >= K {
        format!("{:.1} KB", f / K)
    } else {
        format!("{b} B")
    }
}

// ── JSON, written the way the files in this repo are ────────────────────────

/// `JSON.stringify(value, null, 2)`: two-space indent, key order kept, and
/// whole-valued floats written without a fraction (`2`, not `2.0`), so files
/// the old Node scripts wrote come out byte-identical.
pub fn to_json_pretty(v: &Value) -> String {
    let mut s = String::new();
    write_json(&mut s, v, 0);
    s
}

fn write_json(s: &mut String, v: &Value, depth: usize) {
    match v {
        Value::Null => s.push_str("null"),
        Value::Bool(b) => s.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if let Some(f) = n.as_f64().filter(|_| n.is_f64()) {
                if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e21 {
                    let _ = write!(s, "{}", f as i128);
                } else {
                    let _ = write!(s, "{f}");
                }
            } else {
                let _ = write!(s, "{n}");
            }
        }
        Value::String(t) => write_json_str(s, t),
        Value::Array(a) if a.is_empty() => s.push_str("[]"),
        Value::Array(a) => {
            s.push('[');
            for (i, x) in a.iter().enumerate() {
                s.push_str(if i == 0 { "\n" } else { ",\n" });
                indent(s, depth + 1);
                write_json(s, x, depth + 1);
            }
            s.push('\n');
            indent(s, depth);
            s.push(']');
        }
        Value::Object(o) if o.is_empty() => s.push_str("{}"),
        Value::Object(o) => {
            s.push('{');
            for (i, (k, x)) in o.iter().enumerate() {
                s.push_str(if i == 0 { "\n" } else { ",\n" });
                indent(s, depth + 1);
                write_json_str(s, k);
                s.push_str(": ");
                write_json(s, x, depth + 1);
            }
            s.push('\n');
            indent(s, depth);
            s.push('}');
        }
    }
}

fn indent(s: &mut String, depth: usize) {
    for _ in 0..depth {
        s.push_str("  ");
    }
}

fn write_json_str(s: &mut String, t: &str) {
    s.push('"');
    for c in t.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            '\n' => s.push_str("\\n"),
            '\r' => s.push_str("\\r"),
            '\t' => s.push_str("\\t"),
            '\u{8}' => s.push_str("\\b"),
            '\u{c}' => s.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(s, "\\u{:04x}", c as u32);
            }
            c => s.push(c),
        }
    }
    s.push('"');
}

// ── Terminal ─────────────────────────────────────────────────────────────────

pub const BOLD: &str = "\x1b[1m";
pub const DIM: &str = "\x1b[2m";
pub const RESET: &str = "\x1b[0m";
pub const RED: &str = "\x1b[31m";
pub const GREEN: &str = "\x1b[32m";
pub const YELLOW: &str = "\x1b[33m";
pub const CYAN: &str = "\x1b[36m";

/// Today's UTC date, YYYY-MM-DD.
pub fn today_utc() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

/// The value after `flag` in `args`, removing both; None if absent.
pub fn take_opt(args: &mut Vec<String>, flag: &str) -> Option<String> {
    let i = args.iter().position(|a| a == flag)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

/// Whether `flag` is in `args`, removing it.
pub fn take_flag(args: &mut Vec<String>, flag: &str) -> bool {
    let before = args.len();
    args.retain(|a| a != flag);
    args.len() != before
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_matches_js_stringify() {
        let v: Value = serde_json::from_str(r#"{"b":2.0,"a":[],"c":{},"d":[1,0.5,"x\u0001\"y"],"e":null}"#).unwrap();
        assert_eq!(
            to_json_pretty(&v),
            "{\n  \"b\": 2,\n  \"a\": [],\n  \"c\": {},\n  \"d\": [\n    1,\n    0.5,\n    \"x\\u0001\\\"y\"\n  ],\n  \"e\": null\n}"
        );
    }

    #[test]
    fn opts() {
        let mut a: Vec<String> = ["x", "--tag", "v1", "--upload", "y"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(take_opt(&mut a, "--tag").as_deref(), Some("v1"));
        assert!(take_flag(&mut a, "--upload"));
        assert_eq!(a, ["x", "y"]);
    }
}
