// SPDX-License-Identifier: GPL-3.0-only
//! `/v1/extensions`: which NeuroSkill editor and browser extensions are
//! installed, installing one, and letting Safari load unsigned ones
//! (`skill-extensions`). An editor's extension comes from GitHub — the
//! `.vsix` of the extension repo's latest release, installed with the
//! editor's own CLI, no store — or is built from a source checkout (a
//! developer's, when GitHub has none); each runs off the async runtime.

use axum::{routing::get, routing::post, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/extensions", get(status))
        .route("/extensions/install", post(install))
        .route("/extensions/github", get(github))
        .route("/extensions/safari-unsigned", post(safari_unsigned))
}

#[derive(Deserialize)]
struct Install {
    id: String,
    /// For an editor: `github` (the default; the source build if GitHub
    /// has none and this is a source checkout) or `source`.
    #[serde(default)]
    source: Option<String>,
    /// Another GitHub repo to install from (`owner/name`).
    #[serde(default)]
    repo: Option<String>,
}

#[derive(Deserialize)]
struct Repo {
    #[serde(default)]
    repo: Option<String>,
}

/// Where the editor extension is released.
const VSCODE_REPO: &str = "NeuroSkill-com/vscode-neuroskill";
/// Largest `.vsix` downloaded.
const MAX_VSIX: u64 = 200 << 20;

/// A release's packaged extension.
#[derive(Clone, Debug, PartialEq)]
struct Release {
    repo: String,
    tag: String,
    asset: String,
    url: String,
    size: u64,
}

fn valid_repo(repo: &str) -> bool {
    let mut parts = repo.split('/');
    let ok = |p: Option<&str>| {
        p.is_some_and(|p| {
            !p.is_empty() && p != "." && p != ".." && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        })
    };
    ok(parts.next()) && ok(parts.next()) && parts.next().is_none()
}

fn agent() -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .timeout_global(Some(std::time::Duration::from_secs(120)))
            .http_status_as_error(false)
            .build(),
    )
}

/// The newest release of `repo` (a pre-release if there is nothing else)
/// with a `.vsix`, and which one fits this computer.
fn latest_release(repo: &str) -> Result<Release, String> {
    if !valid_repo(repo) {
        return Err(format!("not a GitHub repo: {repo}"));
    }
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page=10");
    let mut resp = agent()
        .get(&url)
        .header("User-Agent", "NeuroSkill")
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("GitHub: {e}"))?;
    let status = resp.status().as_u16();
    if status != 200 {
        return Err(match status {
            404 => format!("{repo} was not found on GitHub"),
            403 | 429 => "GitHub refused for now (rate limit) — try again in a while".into(),
            s => format!("GitHub answered {s}"),
        });
    }
    let releases: Vec<Value> = resp.body_mut().read_json().map_err(|e| format!("GitHub: {e}"))?;
    pick_release(repo, &releases).ok_or_else(|| format!("{repo} has no release with a .vsix on GitHub yet"))
}

/// The first release (GitHub lists them newest first; full releases before
/// pre-releases) with a `.vsix` for this computer.
fn pick_release(repo: &str, releases: &[Value]) -> Option<Release> {
    let usable = releases.iter().filter(|r| r["draft"] != true);
    let (full, pre): (Vec<&Value>, Vec<&Value>) = usable.partition(|r| r["prerelease"] != true);
    full.into_iter().chain(pre).find_map(|r| {
        let assets = r["assets"].as_array()?;
        let vsix: Vec<&Value> = assets
            .iter()
            .filter(|a| a["name"].as_str().is_some_and(|n| n.ends_with(".vsix")))
            .collect();
        let asset = pick_asset(&vsix)?;
        Some(Release {
            repo: repo.to_string(),
            tag: r["tag_name"].as_str().unwrap_or("").to_string(),
            asset: asset["name"].as_str()?.to_string(),
            url: asset["browser_download_url"].as_str()?.to_string(),
            size: asset["size"].as_u64().unwrap_or(0),
        })
    })
}

/// Of a release's `.vsix` files: the one built for this platform
/// (`…-darwin-arm64.vsix`), else one built for none.
fn pick_asset<'a>(vsix: &[&'a Value]) -> Option<&'a Value> {
    const PLATFORMS: [&str; 6] = ["darwin", "linux", "win32", "alpine", "web", "armhf"];
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        o => o,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        a => a,
    };
    let name = |a: &Value| a["name"].as_str().unwrap_or("").to_ascii_lowercase();
    vsix.iter()
        .find(|a| name(a).ends_with(&format!("-{os}-{arch}.vsix")))
        .or_else(|| {
            vsix.iter()
                .find(|a| !PLATFORMS.iter().any(|p| name(a).contains(&format!("-{p}-"))))
        })
        .copied()
}

/// Downloads `release`'s `.vsix` into a folder of its own: its path.
fn download(release: &Release) -> Result<(std::path::PathBuf, std::path::PathBuf), String> {
    let host_ok = release.url.starts_with("https://github.com/")
        || release.url.starts_with("https://objects.githubusercontent.com/");
    if !host_ok || release.size > MAX_VSIX {
        return Err(format!("not downloading {} ({})", release.asset, release.url));
    }
    let mut resp = agent()
        .get(&release.url)
        .header("User-Agent", "NeuroSkill")
        .call()
        .map_err(|e| format!("downloading {}: {e}", release.asset))?;
    if resp.status().as_u16() != 200 {
        return Err(format!("downloading {}: {}", release.asset, resp.status()));
    }
    let bytes = resp
        .body_mut()
        .with_config()
        .limit(MAX_VSIX)
        .read_to_vec()
        .map_err(|e| format!("downloading {}: {e}", release.asset))?;
    // A .vsix is a zip.
    if !bytes.starts_with(b"PK\x03\x04") {
        return Err(format!("{} is not a VS Code extension package", release.asset));
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("neuroskill-vsix-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // (its own name, not the server's: no path in it)
    let path = dir.join("extension.vsix");
    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
    Ok((dir, path))
}

/// Installs the editor extension from GitHub in editor `id`.
fn install_from_github(id: &str, repo: &str) -> Result<Value, String> {
    let release = latest_release(repo)?;
    let (dir, path) = download(&release)?;
    let what = format!("{} {}", release.asset.trim_end_matches(".vsix"), release.tag);
    let out = skill_extensions::install_vsix(id, &path, &what);
    let _ = std::fs::remove_dir_all(dir);
    Ok(out)
}

/// The latest release on GitHub: `{ ok, repo, tag, version, asset, size }`
/// (cached for ten minutes, GitHub limits how often it is asked).
async fn github(axum::extract::Query(q): axum::extract::Query<Repo>) -> Json<Value> {
    static CACHE: std::sync::Mutex<Vec<(String, std::time::Instant, Value)>> = std::sync::Mutex::new(Vec::new());
    let repo = q.repo.unwrap_or_else(|| VSCODE_REPO.to_string());
    if let Ok(c) = CACHE.lock() {
        if let Some((_, _, v)) = c
            .iter()
            .find(|(r, at, _)| *r == repo && at.elapsed() < std::time::Duration::from_secs(600))
        {
            return Json(v.clone());
        }
    }
    let r = repo.clone();
    let answer = blocking(move || match latest_release(&r) {
        Ok(rel) => json!({
            "ok": true,
            "repo": rel.repo,
            "tag": rel.tag,
            "version": rel.tag.trim_start_matches('v'),
            "asset": rel.asset,
            "size": rel.size,
        }),
        Err(e) => json!({ "ok": false, "repo": r, "message": e }),
    })
    .await;
    if let Ok(mut c) = CACHE.lock() {
        c.retain(|(r, _, _)| *r != repo);
        c.push((repo, std::time::Instant::now(), answer.0.clone()));
    }
    answer
}

/// Runs `f` on a blocking thread; a panic there is an error answer.
async fn blocking(f: impl FnOnce() -> Value + Send + 'static) -> Json<Value> {
    Json(
        tokio::task::spawn_blocking(f)
            .await
            .unwrap_or_else(|e| json!({ "ok": false, "message": e.to_string() })),
    )
}

async fn status() -> Json<Value> {
    blocking(skill_extensions::status).await
}

async fn install(Json(req): Json<Install>) -> Json<Value> {
    blocking(move || {
        if !skill_extensions::is_editor(&req.id) || req.source.as_deref() == Some("source") {
            return skill_extensions::install(&req.id);
        }
        let repo = req.repo.as_deref().unwrap_or(VSCODE_REPO);
        match install_from_github(&req.id, repo) {
            Ok(out) => out,
            // Nothing on GitHub (yet): a developer's checkout builds it.
            Err(why) if req.repo.is_none() && skill_extensions::has_source_checkout() => {
                let mut out = skill_extensions::install(&req.id);
                if let Some(m) = out["message"].as_str().map(str::to_string) {
                    out["message"] = json!(format!("{m} (built from source: {why})"));
                }
                out
            }
            Err(why) => json!({ "ok": false, "message": why }),
        }
    })
    .await
}

async fn safari_unsigned() -> Json<Value> {
    blocking(skill_extensions::enable_safari_unsigned).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str) -> Value {
        json!({ "name": name, "browser_download_url": format!("https://github.com/o/r/releases/download/v1/{name}"), "size": 1 })
    }

    /// Live: GitHub's newest rust-analyzer build for this computer,
    /// downloaded and checked (`cargo test -- --ignored live_github`).
    #[test]
    #[ignore = "network"]
    fn live_github_download() {
        let r = latest_release("rust-lang/rust-analyzer").unwrap();
        let (dir, path) = download(&r).unwrap();
        println!("{} {} {} bytes -> {}", r.tag, r.asset, r.size, path.display());
        assert_eq!(std::fs::metadata(&path).unwrap().len(), r.size);
        if let Ok(keep) = std::env::var("KEEP_VSIX") {
            std::fs::copy(&path, keep).unwrap();
        }
        std::fs::remove_dir_all(dir).unwrap();
        assert!(latest_release("NeuroSkill-com/no-such-repo-xyz")
            .unwrap_err()
            .contains("not found"));
    }

    #[test]
    fn repos_are_owner_and_name_only() {
        assert!(valid_repo("NeuroSkill-com/vscode-neuroskill"));
        for bad in ["", "a", "a/b/c", "../x", "a/..", "a/b?x=1", "a b/c"] {
            assert!(!valid_repo(bad), "{bad}");
        }
    }

    #[test]
    fn the_newest_full_release_with_a_vsix_is_picked() {
        let releases = [
            json!({ "tag_name": "v0.0.9", "prerelease": true, "assets": [asset("neuroskill-0.0.9.vsix")] }),
            json!({ "tag_name": "v0.0.8", "draft": true, "assets": [asset("neuroskill-0.0.8.vsix")] }),
            json!({ "tag_name": "v0.0.7", "assets": [asset("notes.txt")] }),
            json!({ "tag_name": "v0.0.6", "assets": [asset("neuroskill-0.0.6.vsix")] }),
        ];
        let r = pick_release("o/r", &releases).unwrap();
        assert_eq!((r.tag.as_str(), r.asset.as_str()), ("v0.0.6", "neuroskill-0.0.6.vsix"));
        // Only pre-releases: the newest of them.
        let r = pick_release("o/r", &releases[..2]).unwrap();
        assert_eq!(r.tag, "v0.0.9");
        assert!(pick_release("o/r", &releases[1..3]).is_none());
    }

    #[test]
    fn a_platform_build_for_this_computer_is_preferred() {
        let os = match std::env::consts::OS {
            "macos" => "darwin",
            "windows" => "win32",
            o => o,
        };
        let arch = if std::env::consts::ARCH == "aarch64" {
            "arm64"
        } else {
            "x64"
        };
        let mine = format!("ra-{os}-{arch}.vsix");
        let all = [asset("ra-alpine-x64.vsix"), asset(&mine), asset("ra-no-server.vsix")];
        let refs: Vec<&Value> = all.iter().collect();
        assert_eq!(pick_asset(&refs).unwrap()["name"], mine.as_str());
        let generic = [asset("ra-alpine-x64.vsix"), asset("neuroskill-1.0.0.vsix")];
        let refs: Vec<&Value> = generic.iter().collect();
        assert_eq!(pick_asset(&refs).unwrap()["name"], "neuroskill-1.0.0.vsix");
    }
}
