// SPDX-License-Identifier: GPL-3.0-only
//! Updates: a release publishes `latest.json` (`version`, `notes`, and per
//! platform an archive `url` with its minisign `signature`). The archive is
//! checked against the release key (`app/app.json`, read at build time)
//! before anything is unpacked, then swapped in for the running app — its
//! `.app` bundle on macOS, its portable folder laid over file by file on
//! Windows and Linux — and the app restarted.
//!
//! The channel (stable / rc) and the "update automatically" switch are files
//! in the app's local data folder (where the Tauri builds kept them); the
//! check interval is the daemon's setting.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use serde::Deserialize;

/// The release key, as `app/app.json` has it (base64 of minisign's
/// public-key file).
pub const PUBKEY: &str = env!("SKILL_UPDATER_PUBKEY");

/// Manifests are small; an archive is the whole app.
const MAX_MANIFEST: u64 = 1 << 20;
const MAX_ARCHIVE: u64 = 2 << 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Stable,
    Rc,
}

impl Channel {
    pub fn manifest_url(self) -> String {
        let repo = skill_constants::APP_REPO_URL;
        match self {
            // `latest` skips pre-releases; rc-latest is moved by each RC.
            Channel::Stable => format!("{repo}/releases/latest/download/latest.json"),
            Channel::Rc => format!("{repo}/releases/download/rc-latest/latest.json"),
        }
    }
}

/// Where the Tauri app keeps its own preferences (its "app local data" dir).
fn prefs_dir() -> Option<PathBuf> {
    // (a test's presses — the stress test's at random — change nothing of the
    // user's: its own folder, for this run)
    #[cfg(test)]
    return Some(
        std::env::temp_dir()
            .join(format!("skill-app-test-{}", std::process::id()))
            .join("updater"),
    );
    #[cfg(not(test))]
    Some(dirs::data_local_dir()?.join("com.neuroskill.skill"))
}

fn pref(name: &str) -> Option<String> {
    std::fs::read_to_string(prefs_dir()?.join(name))
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
}

/// The update channel (`update-channel.txt`; stable unless it says rc).
pub fn channel() -> Channel {
    match pref("update-channel.txt").as_deref() {
        Some("rc") => Channel::Rc,
        _ => Channel::Stable,
    }
}

fn set_pref(name: &str, value: &str) -> std::io::Result<()> {
    let dir = prefs_dir().ok_or_else(|| std::io::Error::other("no local data folder"))?;
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(name), value)
}

/// Saves the channel, where the Tauri app keeps it too.
pub fn set_channel(c: Channel) -> std::io::Result<()> {
    set_pref("update-channel.txt", if c == Channel::Rc { "rc" } else { "stable" })
}

/// Saves whether to look for updates on a schedule.
pub fn set_automatic(on: bool) -> std::io::Result<()> {
    set_pref("auto-update.txt", if on { "true" } else { "false" })
}

/// Whether to look for updates on a schedule (`auto-update.txt`; on unless "false").
pub fn automatic() -> bool {
    pref("auto-update.txt").as_deref() != Some("false")
}

#[derive(Debug, Deserialize)]
pub struct Manifest {
    pub version: String,
    #[serde(default)]
    pub notes: Option<String>,
    pub platforms: std::collections::HashMap<String, PlatformEntry>,
}

#[derive(Debug, Deserialize)]
pub struct PlatformEntry {
    pub signature: String,
    pub url: String,
}

/// This build's key in a manifest's `platforms` (the Tauri updater's names).
pub fn platform_key() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "darwin-aarch64",
        ("macos", _) => "darwin-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        ("linux", _) => "linux-x86_64",
        ("windows", "aarch64") => "windows-aarch64",
        _ => "windows-x86_64",
    }
}

/// An update this build can install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub version: semver::Version,
    pub notes: Option<String>,
    pub url: String,
    pub signature: String,
}

/// The update in `m` for `platform`, if newer than `current`.
pub fn pick(m: &Manifest, current: &semver::Version, platform: &str) -> Result<Option<Update>, String> {
    let version = semver::Version::parse(m.version.trim_start_matches('v'))
        .map_err(|e| format!("version {:?}: {e}", m.version))?;
    if version <= *current {
        return Ok(None);
    }
    let Some(p) = m.platforms.get(platform) else {
        return Ok(None);
    };
    if !p.url.starts_with("https://") {
        return Err(format!("refusing a non-HTTPS archive URL: {}", p.url));
    }
    Ok(Some(Update {
        version,
        notes: m.notes.clone(),
        url: p.url.clone(),
        signature: p.signature.clone(),
    }))
}

/// `data` against a Tauri-style signature (base64 of minisign's `.sig`
/// file) and public key (base64 of minisign's `.pub` file).
pub fn verify(data: &[u8], signature: &str, pubkey: &str) -> Result<(), String> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let text = |s: &str, what: &str| {
        b64.decode(s.trim())
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .ok_or_else(|| format!("{what} is not base64 text"))
    };
    let key =
        minisign_verify::PublicKey::decode(&text(pubkey, "the public key")?).map_err(|e| format!("public key: {e}"))?;
    let sig = minisign_verify::Signature::decode(&text(signature, "the signature")?)
        .map_err(|e| format!("signature: {e}"))?;
    key.verify(data, &sig, false).map_err(|e| format!("bad signature: {e}"))
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::config::Config::builder()
        .timeout_global(Some(timeout))
        .build()
        .new_agent()
}

fn fetch(url: &str, timeout: Duration, max: u64) -> Result<Vec<u8>, String> {
    let mut body = agent(timeout)
        .get(url)
        .call()
        .map_err(|e| format!("{url}: {e}"))?
        .into_body();
    let mut out = Vec::new();
    body.as_reader()
        .take(max + 1)
        .read_to_end(&mut out)
        .map_err(|e| format!("{url}: {e}"))?;
    if out.len() as u64 > max {
        return Err(format!("{url}: larger than {max} bytes"));
    }
    Ok(out)
}

/// Asks the channel's manifest whether there is a newer build.
pub fn check(channel: Channel) -> Result<Option<Update>, String> {
    let bytes = fetch(&channel.manifest_url(), Duration::from_secs(30), MAX_MANIFEST)?;
    let m: Manifest = serde_json::from_slice(&bytes).map_err(|e| format!("manifest: {e}"))?;
    let current = semver::Version::parse(env!("CARGO_PKG_VERSION")).map_err(|e| e.to_string())?;
    pick(&m, &current, platform_key())
}

/// What an update replaces: the `.app` bundle the executable is in, else
/// the executable itself.
pub fn install_root(exe: &Path) -> PathBuf {
    exe.ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .unwrap_or(exe)
        .to_path_buf()
}

/// What an update came as.
#[derive(Debug, PartialEq)]
pub enum Installed {
    /// The new app is in place: restart into it.
    Swapped,
    /// An installer (Windows: the app lives in Program Files, which only an
    /// elevated installer may write): run it once this app has quit; it
    /// puts the new app in and starts it.
    Installer(PathBuf),
}

/// Downloads `u`, checks it against the release key, and swaps it in for
/// the app at `exe` — or, for a zip holding an installer, sets that out to
/// run. Nothing is unpacked before the signature checks out.
pub fn download_and_install(u: &Update, exe: &Path) -> Result<Installed, String> {
    let archive = fetch(&u.url, Duration::from_secs(1800), MAX_ARCHIVE)?;
    verify(&archive, &u.signature, PUBKEY)?;
    if archive.starts_with(b"PK") {
        return extract_installer(&archive, &std::env::temp_dir()).map(Installed::Installer);
    }
    install(&archive, &install_root(exe)).map(|()| Installed::Swapped)
}

/// The one `.exe` in a zip, written into a folder of its own under `dir`.
pub fn extract_installer(archive: &[u8], dir: &Path) -> Result<PathBuf, String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive)).map_err(|e| format!("update zip: {e}"))?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        // `enclosed_name` refuses names that climb out of the folder.
        let Some(name) = entry.enclosed_name().and_then(|p| p.file_name().map(PathBuf::from)) else {
            continue;
        };
        if !name.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
            continue;
        }
        let out_dir = dir.join(format!("neuroskill-update-{}", std::process::id()));
        std::fs::create_dir_all(&out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
        let path = out_dir.join(name);
        let mut out = std::fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        std::io::copy(&mut entry, &mut out).map_err(|e| format!("{}: {e}", path.display()))?;
        return Ok(path);
    }
    Err("the update zip holds no installer".into())
}

/// Unpacks a `.tar.gz` holding the new bundle (or executable) beside
/// `root` and swaps it in: the old one moved aside, the new one renamed
/// into place, the old one removed (left for `cleanup` where the OS keeps a
/// running executable).
pub fn install(archive: &[u8], root: &Path) -> Result<(), String> {
    let parent = root.parent().ok_or("the app has no parent folder")?;
    let name = root.file_name().ok_or("the app has no name")?;
    let staging = parent.join(format!(".skill-app-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
    let result = (|| {
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
        // `unpack` refuses entries that climb out of `staging`.
        tar.unpack(&staging).map_err(|e| format!("unpacking: {e}"))?;
        // A portable folder (Windows, Linux: the executable and its
        // resources): laid over the folder the executable is in.
        if root.extension().is_none_or(|e| e != "app")
            && let Some(folder) = single_folder(&staging)
        {
            return overlay(&folder, parent);
        }
        let new = payload(&staging, root)?;
        let old = parent.join(format!(".{}.old", name.to_string_lossy()));
        remove(&old);
        std::fs::rename(root, &old).map_err(|e| format!("moving the old app aside: {e}"))?;
        if let Err(e) = std::fs::rename(&new, root) {
            // Put the old one back rather than leave no app at all.
            let _ = std::fs::rename(&old, root);
            return Err(format!("moving the new app in: {e}"));
        }
        remove(&old);
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// The new bundle or executable in `staging`: the one entry of the same
/// kind as `root` (a `.app` for a bundle; for an executable, its name).
fn payload(staging: &Path, root: &Path) -> Result<PathBuf, String> {
    let entries: Vec<PathBuf> = std::fs::read_dir(staging)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    let found = if root.extension().is_some_and(|e| e == "app") {
        let apps: Vec<_> = entries
            .into_iter()
            .filter(|p| p.extension().is_some_and(|e| e == "app") && p.is_dir())
            .collect();
        match &apps[..] {
            [one] => one.clone(),
            _ => return Err(format!("the archive holds {} app bundles, not one", apps.len())),
        }
    } else {
        let name = root.file_name().ok_or("no name")?;
        entries
            .into_iter()
            .find(|p| p.file_name() == Some(name) && p.is_file())
            .ok_or_else(|| format!("the archive has no {}", name.to_string_lossy()))?
    };
    #[cfg(unix)]
    if found.is_file() {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&found, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    Ok(found)
}

/// The one entry in `dir`, if it is a folder.
fn single_folder(dir: &Path) -> Option<PathBuf> {
    let entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    match &entries[..] {
        [one] if one.is_dir() => Some(one.clone()),
        _ => None,
    }
}

/// What an old file is renamed to while its new one moves in.
const OLD: &str = "skill-old";

/// Every file under `dir`, as paths relative to it.
fn files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = vec![];
    let mut todo = vec![PathBuf::new()];
    while let Some(rel) = todo.pop() {
        for e in std::fs::read_dir(dir.join(&rel)).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            let r = rel.join(e.file_name());
            if e.file_type().map_err(|e| e.to_string())?.is_dir() {
                todo.push(r);
            } else {
                out.push(r);
            }
        }
    }
    Ok(out)
}

/// Moves each file of `from` to the same place under `into`, the one there
/// renamed `*.skill-old` first (a running Windows executable can be renamed,
/// not replaced). On a failure the files already moved are put back.
fn overlay(from: &Path, into: &Path) -> Result<(), String> {
    let mut done: Vec<(PathBuf, Option<PathBuf>)> = vec![];
    let result = (|| {
        for rel in files(from)? {
            let (new, dest) = (from.join(&rel), into.join(&rel));
            if let Some(dir) = dest.parent() {
                std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            let old = dest.exists().then(|| {
                dest.with_file_name(format!(
                    "{}.{OLD}",
                    dest.file_name().unwrap_or_default().to_string_lossy()
                ))
            });
            if let Some(old) = &old {
                remove(old);
                std::fs::rename(&dest, old).map_err(|e| format!("moving {} aside: {e}", dest.display()))?;
            }
            done.push((dest.clone(), old));
            std::fs::rename(&new, &dest).map_err(|e| format!("moving {} in: {e}", dest.display()))?;
            #[cfg(unix)]
            if rel.parent().is_none_or(|p| p.as_os_str().is_empty()) {
                use std::os::unix::fs::PermissionsExt;
                // The executable at the top keeps being one.
                let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755));
            }
        }
        Ok(())
    })();
    if result.is_err() {
        for (dest, old) in done.into_iter().rev() {
            match old {
                Some(old) => {
                    let _ = std::fs::rename(&old, &dest);
                }
                None => remove(&dest),
            }
        }
    }
    result
}

fn remove(p: &Path) {
    if p.is_dir() {
        let _ = std::fs::remove_dir_all(p);
    } else {
        let _ = std::fs::remove_file(p);
    }
}

/// Removes what an update left behind (a Windows executable can't be
/// deleted while it runs, so the old one goes on the next start).
pub fn cleanup(exe: &Path) {
    let root = install_root(exe);
    if let (Some(parent), Some(name)) = (root.parent(), root.file_name()) {
        remove(&parent.join(format!(".{}.old", name.to_string_lossy())));
        // What an overlay moved aside (a portable folder's update).
        if root.extension().is_none_or(|e| e != "app") && parent.join("resources").is_dir() {
            for rel in files(parent).unwrap_or_default() {
                if rel.extension().is_some_and(|e| e == OLD) {
                    remove(&parent.join(rel));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = include_str!("updater_fixtures/test.key.pub");
    const DATA: &[u8] = include_bytes!("updater_fixtures/payload.bin");
    const SIG: &str = include_str!("updater_fixtures/payload.bin.sig");

    #[test]
    fn signatures_are_checked() {
        verify(DATA, SIG, KEY).expect("the fixture's own signature");
        assert!(verify(b"tampered", SIG, KEY).is_err());
        assert!(verify(DATA, SIG, PUBKEY).is_err(), "not signed with the release key");
        assert!(verify(DATA, "not base64!", KEY).is_err());
        assert!(PUBKEY.len() > 40, "the release key is built in");
    }

    fn manifest(version: &str, url: &str) -> Manifest {
        serde_json::from_value(serde_json::json!({
            "version": version, "notes": "n",
            "platforms": { "darwin-aarch64": { "signature": "s", "url": url } }
        }))
        .unwrap()
    }

    #[test]
    fn only_newer_https_builds_for_this_platform_are_picked() {
        let cur = semver::Version::parse("0.1.3").unwrap();
        let m = manifest("v0.1.4", "https://x/a.tar.gz");
        assert_eq!(
            pick(&m, &cur, "darwin-aarch64").unwrap().unwrap().version.to_string(),
            "0.1.4"
        );
        assert_eq!(pick(&m, &cur, "linux-x86_64").unwrap(), None);
        assert_eq!(
            pick(&manifest("0.1.3", "https://x"), &cur, "darwin-aarch64").unwrap(),
            None
        );
        assert_eq!(
            pick(&manifest("0.1.4-rc.1", "https://x"), &cur, "darwin-aarch64")
                .unwrap()
                .is_some(),
            true
        );
        assert!(pick(&manifest("0.1.4", "http://x"), &cur, "darwin-aarch64").is_err());
        assert!(Channel::Rc.manifest_url().ends_with("/rc-latest/latest.json"));
    }

    /// Over the network: the Tauri app's published manifest (the native one
    /// is not released yet) parses, and its signatures are made with the
    /// release key this build carries.
    #[test]
    #[ignore = "reaches GitHub"]
    fn live_release_manifest() {
        let url = format!("{}/releases/latest/download/latest.json", skill_constants::APP_REPO_URL);
        let m: Manifest = serde_json::from_slice(&fetch(&url, Duration::from_secs(30), MAX_MANIFEST).unwrap()).unwrap();
        let key_id = |b64: &str| {
            let text =
                String::from_utf8(base64::engine::general_purpose::STANDARD.decode(b64.trim()).unwrap()).unwrap();
            text.lines()
                .nth(1)
                .map(|l| base64::engine::general_purpose::STANDARD.decode(l).unwrap()[2..10].to_vec())
                .unwrap()
        };
        let ours = key_id(PUBKEY);
        assert!(!m.platforms.is_empty(), "{}", m.version);
        for (p, e) in &m.platforms {
            assert_eq!(key_id(&e.signature), ours, "{p} signed with another key");
        }
        eprintln!("latest {} for {:?}", m.version, m.platforms.keys().collect::<Vec<_>>());
    }

    fn tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut b = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
        for (path, data) in entries {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, path, *data).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap()
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("skill-app-upd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_bundle_is_swapped_whole() {
        let d = tmp("bundle");
        let app = d.join("NeuroSkill.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::write(app.join("Contents/MacOS/skill-app"), "old").unwrap();
        std::fs::write(app.join("Contents/stale"), "gone after").unwrap();
        let exe = app.join("Contents/MacOS/skill-app");
        assert_eq!(install_root(&exe), app);
        install(&tar_gz(&[("NeuroSkill.app/Contents/MacOS/skill-app", b"new")]), &app).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        assert!(
            !app.join("Contents/stale").exists(),
            "the old bundle is gone, not merged"
        );
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1, "no staging or .old left");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_portable_folder_is_laid_over_file_by_file() {
        let d = tmp("portable");
        let exe = d.join("neuroskill");
        std::fs::create_dir_all(d.join("resources/neutts-samples")).unwrap();
        std::fs::write(&exe, "old").unwrap();
        std::fs::write(d.join("resources/neutts-samples/a.wav"), "old a").unwrap();
        std::fs::write(d.join("resources/kept"), "not in the update").unwrap();
        install(
            &tar_gz(&[
                ("NeuroSkill/neuroskill", b"new"),
                ("NeuroSkill/resources/neutts-samples/a.wav", b"new a"),
                ("NeuroSkill/resources/tts/b.bin", b"new b"),
            ]),
            &install_root(&exe),
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        assert_eq!(
            std::fs::read_to_string(d.join("resources/neutts-samples/a.wav")).unwrap(),
            "new a"
        );
        assert_eq!(std::fs::read_to_string(d.join("resources/tts/b.bin")).unwrap(), "new b");
        assert!(d.join("resources/kept").exists(), "laid over, not replaced");
        assert!(
            d.join("neuroskill.skill-old").exists(),
            "the old one, until the next start"
        );
        cleanup(&exe);
        assert!(!d.join("neuroskill.skill-old").exists());
        assert!(!d.join("resources/neutts-samples/a.wav.skill-old").exists());
        assert!(
            std::fs::read_dir(&d).unwrap().all(|e| !e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".skill-app-update")),
            "no staging left"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_installer_is_taken_out_of_its_zip() {
        let d = tmp("installer");
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        z.start_file("readme.txt", opts).unwrap();
        std::io::Write::write_all(&mut z, b"not this").unwrap();
        z.start_file("NeuroSkill_0.1.4_x64-setup.exe", opts).unwrap();
        std::io::Write::write_all(&mut z, b"MZ installer").unwrap();
        let bytes = z.finish().unwrap().into_inner();
        assert!(bytes.starts_with(b"PK"));
        let exe = extract_installer(&bytes, &d).unwrap();
        assert_eq!(exe.file_name().unwrap(), "NeuroSkill_0.1.4_x64-setup.exe");
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZ installer");
        assert!(extract_installer(b"PK not a zip", &d).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_bad_archive_leaves_the_app_alone() {
        let d = tmp("bad");
        let exe = d.join("skill-app");
        std::fs::write(&exe, "old").unwrap();
        assert!(install(&tar_gz(&[("something-else", b"x")]), &exe).is_err());
        assert!(install(b"not a tar.gz", &exe).is_err());
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "old");
        install(&tar_gz(&[("skill-app", b"new")]), &exe).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        let _ = std::fs::remove_dir_all(&d);
    }
}
