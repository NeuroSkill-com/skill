// SPDX-License-Identifier: GPL-3.0-only
//! Product versions: `x.y.z` (stable) or `x.y.z-rc.N` (release candidate).
//!
//! Source of truth: repo-root `VERSION` (one line, no "v"). `bump` writes it and
//! the Cargo workspace version (root Cargo.toml `[workspace.package]`), which
//! skill-app, skill-daemon and skill-tty inherit; nothing else carries it.

use anyhow::{bail, Result};
use regex::Regex;

use crate::util::{read, write};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub rc: Option<u64>,
}

impl Version {
    pub fn parse(s: &str) -> Result<Self> {
        let re = Regex::new(r"^(\d+)\.(\d+)\.(\d+)(?:-rc\.(\d+))?$").unwrap();
        let Some(c) = re.captures(s) else {
            bail!("Version must be x.y.z or x.y.z-rc.N, got \"{s}\"")
        };
        let n = |i: usize| c[i].parse::<u64>().unwrap_or(0);
        Ok(Self {
            major: n(1),
            minor: n(2),
            patch: n(3),
            rc: c.get(4).map(|m| m.as_str().parse().unwrap_or(0)),
        })
    }

    pub fn base(&self) -> String {
        format!("{}.{}.{}", self.major, self.minor, self.patch)
    }

    pub fn next_patch(&self) -> String {
        format!("{}.{}.{}", self.major, self.minor, self.patch + 1)
    }

    /// 0.5.0 → 0.5.1 (or 0.5.1-rc.1 with `rc`); 0.5.1-rc.1 → 0.5.1-rc.2 with
    /// `rc`, else 0.5.2 (the next stable cycle).
    pub fn bump(&self, rc: bool) -> String {
        match (rc, self.rc) {
            (true, Some(n)) => format!("{}-rc.{}", self.base(), n + 1),
            (true, None) => format!("{}-rc.1", self.next_patch()),
            (false, _) => self.next_patch(),
        }
    }

    /// Newest first: a final release outranks its own candidates
    /// (0.0.131 > 0.0.131-rc.30 > 0.0.131-rc.29).
    pub fn sort_key(&self) -> (u64, u64, u64, u64) {
        (self.major, self.minor, self.patch, self.rc.unwrap_or(u64::MAX))
    }
}

pub fn is_rc(v: &str) -> bool {
    Version::parse(v).is_ok_and(|v| v.rc.is_some())
}

pub fn validate(v: &str) -> Result<String> {
    Version::parse(v)?;
    Ok(v.to_string())
}

/// The version in VERSION.
pub fn read_file() -> Result<String> {
    if !std::path::Path::new("VERSION").exists() {
        bail!("VERSION file missing");
    }
    let raw = read("VERSION")?;
    let line = raw.lines().next().unwrap_or("").trim();
    if line.is_empty() {
        bail!("VERSION file is empty");
    }
    validate(line)
}

pub fn write_file(v: &str) -> Result<()> {
    write("VERSION", format!("{}\n", validate(v)?))
}

/// The Cargo workspace version line, for reading and rewriting.
pub fn workspace_version_re() -> Regex {
    Regex::new(r#"(?m)^(\[workspace\.package\]\s*\nversion\s*=\s*)"([^"]+)""#).unwrap()
}

/// VERSION, checked against every place that must agree with it.
pub fn conf_version() -> Result<String> {
    let version = read_file()?;
    let cargo = read("Cargo.toml")?;
    let Some(ws) = workspace_version_re().captures(&cargo) else {
        bail!("Could not find [workspace.package] version in Cargo.toml");
    };
    if ws[2] != version {
        bail!(
            "Cargo.toml [workspace.package] version ({}) does not match VERSION ({version})",
            &ws[2]
        );
    }
    let inherits = Regex::new(r"(?m)^version\.workspace\s*=\s*true").unwrap();
    for path in [
        "crates/skill-app/Cargo.toml",
        "crates/skill-daemon/Cargo.toml",
        "crates/skill-tty/Cargo.toml",
    ] {
        if !inherits.is_match(&read(path)?) {
            bail!("{path} must inherit the product version (version.workspace = true)");
        }
    }
    let app = crate::util::read_json("app/app.json")?;
    if app.get("version").is_some() {
        bail!("app/app.json must not set a version: it is the Cargo workspace's");
    }
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bumps() {
        let b = |v: &str, rc| Version::parse(v).unwrap().bump(rc);
        assert_eq!(b("0.5.0", false), "0.5.1");
        assert_eq!(b("0.5.0", true), "0.5.1-rc.1");
        assert_eq!(b("0.5.1-rc.1", true), "0.5.1-rc.2");
        assert_eq!(b("0.5.1-rc.3", false), "0.5.2");
        assert!(Version::parse("1.2").is_err());
        assert!(Version::parse("1.2.3-beta.1").is_err());
    }

    #[test]
    fn order() {
        let k = |v: &str| Version::parse(v).unwrap().sort_key();
        assert!(k("0.0.131") > k("0.0.131-rc.30"));
        assert!(k("0.0.131-rc.30") > k("0.0.131-rc.29"));
        assert!(k("0.0.131-rc.2") < k("0.0.131-rc.10"));
        assert!(k("0.0.131-rc.1") > k("0.0.130"));
    }
}
