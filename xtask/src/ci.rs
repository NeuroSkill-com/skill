// SPDX-License-Identifier: GPL-3.0-only
//! `cargo xtask ci <command>` — the steps the GitHub workflows run.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use base64::Engine as _;
use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::util::{self, capture, gh_env, gh_output, gh_path, out, read, read_json, run, write};
use crate::version::conf_version;

/// Platforms every release builds — the latest.json platform keys.
pub const RELEASE_PLATFORMS: [&str; 3] = ["darwin-aarch64", "linux-x86_64", "windows-x86_64"];
/// Layout of llm_catalog.json (normalized `families` + `models`). Bump when the
/// app can no longer read an older catalog, or an older app a newer one.
const LLM_CATALOG_SCHEMA: u64 = 1;
/// First release whose app reads schema 1 (catalog normalized in d04cd538).
const LLM_CATALOG_MIN_APP_VERSION: &str = "0.0.131-rc.10";

const COMMANDS: &[(&str, &str)] = &[
    (
        "resolve-version",
        "Resolve version from VERSION, validate tag + derived files",
    ),
    ("verify-secrets", "V1 V2 …  Check env vars are non-empty"),
    ("prepare-changelog", "VER OUT [RANGE]  Generate release notes markdown"),
    (
        "stage-release-assets",
        "Collect one platform's release files + updater entry (build jobs)",
    ),
    (
        "publish-release",
        "Publish every platform's staged assets as one release (publish job)",
    ),
    (
        "publish-llm-catalog",
        "[--tag T --upload] [--mirror-to-rc-latest]  Validate + publish the LLM catalog",
    ),
    ("discord-notify", "Send the Discord webhook notification"),
    ("import-apple-cert", "Import .p12 into a temporary keychain (macOS)"),
    ("setup-widget-signing", "Prepare WidgetKit automatic signing (macOS CI)"),
    ("build-widgets", "Build SkillWidgets.appex with CI signing (macOS)"),
    ("validate-notarization", "Check Apple notarization credentials (macOS)"),
    (
        "validate-apple-signing-identity",
        "Assert APPLE_SIGNING_IDENTITY is a Developer ID Application cert",
    ),
    ("free-disk-space", "Remove unused toolchains on Linux runners"),
    (
        "install-protoc-windows",
        "Install protoc via choco or direct download (Windows)",
    ),
    (
        "fetch-vcredist",
        "DIR  The VC++ runtime DLLs from Microsoft's VS feed (Windows packaging on Linux)",
    ),
    (
        "compile-product",
        "The shared app + tty cargo recipe (same as `cargo xtask build`)",
    ),
    ("self-test", "Validate all commands + workflow references"),
    ("dry-run-release", "Local release dry-run"),
    ("update-cask", "Reconcile Casks/neuroskill.rb to a released build"),
];

/// `--opt value` options; any other `--flag` is boolean, the rest positional.
const VALUE_OPTS: &[&str] = &[
    "--platform",
    "--url",
    "--sig-file",
    "--dir",
    "--updater",
    "--notes",
    "--tag",
    "--version",
    "--status",
    "--title",
    "--release-url",
    "--run-url",
    "--target",
    "--sha256",
    "--dmg",
    "--cask",
    "--repo",
];

#[derive(Default)]
struct Args {
    pos: Vec<String>,
    opts: HashMap<String, String>,
    flags: HashSet<String>,
}

impl Args {
    fn parse(argv: &[String]) -> Self {
        let mut a = Args::default();
        let mut i = 0;
        while i < argv.len() {
            let arg = &argv[i];
            if VALUE_OPTS.contains(&arg.as_str()) {
                if let Some(v) = argv.get(i + 1) {
                    a.opts.insert(arg[2..].to_string(), v.clone());
                }
                i += 2;
            } else if let Some(f) = arg.strip_prefix("--") {
                a.flags.insert(f.to_string());
                i += 1;
            } else {
                a.pos.push(arg.clone());
                i += 1;
            }
        }
        a
    }

    fn opt(&self, k: &str) -> Option<&str> {
        self.opts.get(k).map(String::as_str)
    }

    fn flag(&self, k: &str) -> bool {
        self.flags.contains(k)
    }
}

struct Ctx {
    cmd: &'static str,
}

impl Ctx {
    fn log(&self, m: impl std::fmt::Display) {
        println!("[{}] {m}", self.cmd);
    }
    fn error(&self, m: impl std::fmt::Display) {
        println!("::error::[{}] {m}", self.cmd);
    }
    fn warning(&self, m: impl std::fmt::Display) {
        println!("::warning::[{}] {m}", self.cmd);
    }
    /// Run (logged), inherited stdio; Err unless 0.
    fn run(&self, argv: &[&str]) -> Result<()> {
        self.log(format!("$ {}", argv.join(" ")));
        run(argv)
    }
}

pub fn main(argv: Vec<String>) -> Result<()> {
    let Some(command) = argv.first().map(String::as_str) else {
        return help();
    };
    if command == "--help" || command == "-h" {
        return help();
    }
    let Some(&(name, _)) = COMMANDS.iter().find(|(n, _)| *n == command) else {
        println!("::error::[ci] Unknown command: {command}");
        return Err(util::exit(1));
    };
    let ctx = Ctx { cmd: name };
    let args = Args::parse(&argv[1..]);
    let t0 = Instant::now();
    ctx.log("starting");
    let result = match name {
        "resolve-version" => resolve_version(&ctx),
        "verify-secrets" => verify_secrets(&ctx, &args),
        "prepare-changelog" => prepare_changelog(&ctx, &args),
        "stage-release-assets" => stage_release_assets(&args),
        "publish-release" => publish_release(&ctx, &args),
        "publish-llm-catalog" => publish_llm_catalog(&ctx, &args),
        "discord-notify" => discord_notify(&args),
        "import-apple-cert" => import_apple_cert(&ctx),
        "setup-widget-signing" => setup_widget_signing(&ctx),
        "build-widgets" => build_widgets(&ctx),
        "validate-notarization" => validate_notarization(&ctx),
        "validate-apple-signing-identity" => validate_apple_signing_identity(&ctx),
        "free-disk-space" => free_disk_space(&ctx),
        "install-protoc-windows" => install_protoc_windows(&ctx),
        "fetch-vcredist" => fetch_vcredist(&ctx, &args),
        "compile-product" => crate::build::main(argv[1..].to_vec()),
        "self-test" => self_test(&ctx),
        "dry-run-release" => dry_run_release(&ctx, &args),
        "update-cask" => update_cask(&args),
        _ => unreachable!(),
    };
    let secs = format!("{:.1}", t0.elapsed().as_secs_f64());
    match result {
        Ok(()) => {
            ctx.log(format!("done ({secs}s)"));
            Ok(())
        }
        Err(e) if e.downcast_ref::<util::Exit>().is_some() => Err(e),
        Err(e) => {
            ctx.error(format!("{e:#}"));
            ctx.error(format!("Failed after {secs}s"));
            Err(util::exit(1))
        }
    }
}

fn help() -> Result<()> {
    println!("Usage: cargo xtask ci <command> [args...]\n\nCommands:");
    for (n, d) in COMMANDS {
        println!("  {n:<32} {d}");
    }
    Ok(())
}

fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_default()
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn b64_decode(s: &str) -> Result<Vec<u8>> {
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD
        .decode(clean)
        .context("decoding base64")
}

// ── Version / changelog ──────────────────────────────────────────────────────

fn resolve_version(ctx: &Ctx) -> Result<()> {
    let version = conf_version()?;
    let event = env("GITHUB_EVENT_NAME");
    let gref = env("GITHUB_REF");
    let dry_run = std::env::var("DRY_RUN").unwrap_or_else(|_| "false".into());
    let mut is_release = "false";
    let mut tag = String::new();
    if dry_run == "true" {
        tag = format!("v{version}");
        ctx.log(format!("[dry-run] Using version from VERSION: {version}"));
    } else if event == "push" && gref.starts_with("refs/tags/v") {
        is_release = "true";
        tag = env("GITHUB_REF_NAME");
        let tag_ver = tag.trim_start_matches('v');
        if tag_ver != version {
            ctx.error(format!("Tag version ({tag_ver}) does not match VERSION ({version})."));
            ctx.error("Run scripts/cli.sh bump (writes VERSION + derived files), then re-tag.");
            return Err(util::exit(1));
        }
    }
    // A `-rc.N` suffix marks a release candidate: `prerelease` sets the GitHub
    // Release flag; `channel` decides whether latest.json goes to `rc-latest`.
    let rc = crate::version::is_rc(&version);
    let channel = if rc { "rc" } else { "stable" };
    for (k, v) in [
        ("is_release", is_release),
        ("version", &version),
        ("tag", &tag),
        ("dry_run", &dry_run),
        ("channel", channel),
        ("prerelease", if rc { "true" } else { "false" }),
    ] {
        gh_output(ctx.cmd, k, v);
    }
    gh_env(ctx.cmd, "VERSION", &version);
    gh_env(ctx.cmd, "TAG", &tag);
    println!("✓ Version: {version} (release={is_release}, channel={channel}, dry_run={dry_run})");
    Ok(())
}

fn verify_secrets(ctx: &Ctx, args: &Args) -> Result<()> {
    let mut ok = true;
    for name in &args.pos {
        if env(name).is_empty() {
            ctx.error(format!("Secret '{name}' is empty or not set."));
            ok = false;
        }
    }
    if !ok {
        return Err(util::exit(1));
    }
    println!("✓ All required secrets are present ({} checked).", args.pos.len());
    Ok(())
}

fn prepare_changelog(ctx: &Ctx, args: &Args) -> Result<()> {
    let (Some(version), Some(output)) = (args.pos.first(), args.pos.get(1)) else {
        eprintln!("Usage: prepare-changelog <version> <output> [range]");
        return Err(util::exit(1));
    };
    let range = args.pos.get(2).map(String::as_str).unwrap_or("HEAD~50..HEAD");
    write_release_notes(ctx, version, output, range)
}

fn write_release_notes(ctx: &Ctx, version: &str, output: &str, range: &str) -> Result<()> {
    let mut section = String::new();
    if let Ok(changelog) = read("CHANGELOG.md") {
        let re = Regex::new(&format!(r"(?m)^## \[{}\]", regex::escape(version))).unwrap();
        if let Some(m) = re.find(&changelog) {
            let after = changelog[m.start()..]
                .find('\n')
                .map(|i| m.start() + i + 1)
                .unwrap_or(changelog.len());
            let end = changelog[after..]
                .find("\n## [")
                .map(|i| after + i)
                .filter(|&e| e > 0)
                .unwrap_or(changelog.len());
            section = changelog[after..end].trim().to_string();
        }
    }
    ctx.log(format!("$ git log --format=%aN {range}"));
    let mut contributors = String::new();
    let mut seen = HashSet::new();
    for name in util::git(&["log", "--format=%aN", range])
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
    {
        if seen.insert(name.to_string()) {
            contributors.push_str(&format!("- {name}\n"));
        }
    }
    let mut body = String::from("## Changelog\n\n");
    if section.is_empty() {
        body.push_str(&format!(
            "_No changelog section found for version {version} in CHANGELOG.md._"
        ));
    } else {
        body.push_str(&section);
    }
    body.push_str("\n\n## Contributors\n\n");
    if contributors.is_empty() {
        body.push_str(&format!("_No commit contributors found in range {range}._\n"));
    } else {
        body.push_str(&contributors);
    }
    write(output, &body)?;
    println!(
        "✓ Release notes written to {output} ({} lines)",
        body.split('\n').count()
    );
    Ok(())
}

// ── Release assets ───────────────────────────────────────────────────────────

/// Copy one platform's release files into <dir>/<platform>/ and record its
/// updater entry for the publish job (nothing is published from a build job).
///
///   stage-release-assets --platform <key> --dir <dir> --updater <bundle> --sig-file <sig> <file>...
fn stage_release_assets(args: &Args) -> Result<()> {
    let (Some(platform), Some(dir), Some(updater), Some(sig)) = (
        args.opt("platform"),
        args.opt("dir"),
        args.opt("updater"),
        args.opt("sig-file"),
    ) else {
        bail!("Usage: stage-release-assets --platform <key> --dir <dir> --updater <bundle> --sig-file <sig> <file>...");
    };
    let mut files: Vec<&str> = vec![];
    for f in args.pos.iter().map(String::as_str).chain([updater, sig]) {
        if !files.contains(&f) {
            files.push(f);
        }
    }
    let dest = Path::new(dir).join(platform);
    fs::create_dir_all(&dest)?;
    for f in &files {
        if !Path::new(f).exists() {
            bail!("release asset missing: {f}");
        }
        fs::copy(f, dest.join(file_name(f)))?;
    }
    let entry = json!({ "platform": platform, "file": file_name(updater), "signature": read(sig)?.trim() });
    write(dest.join("updater.json"), format!("{}\n", util::to_json_pretty(&entry)))?;
    println!("✓ staged {} file(s) for {platform} in {}", files.len(), dest.display());
    Ok(())
}

fn file_name(p: &str) -> String {
    Path::new(p)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string())
}

/// Publish one release from every platform's staged assets: latest.json from
/// the updater entries plus the LLM catalog, created as a DRAFT with all assets,
/// then published (a pre-release for -rc.N, the new latest otherwise). A
/// missing platform fails before anything is public. Then mirrors latest.json
/// and the catalog to `rc-latest` (the rc update channel follows both).
///
///   publish-release --dir <dir> --tag <tag> --version <ver> --notes <file>
fn publish_release(ctx: &Ctx, args: &Args) -> Result<()> {
    let (Some(dir), Some(tag), Some(version), Some(notes)) =
        (args.opt("dir"), args.opt("tag"), args.opt("version"), args.opt("notes"))
    else {
        bail!("Usage: publish-release --dir <dir> --tag <tag> --version <ver> --notes <file>");
    };
    let repo = env("GITHUB_REPOSITORY");
    if repo.is_empty() {
        bail!("GITHUB_REPOSITORY is not set");
    }
    let rc = crate::version::is_rc(version);

    let mut assets: Vec<String> = vec![];
    let mut platforms = Map::new();
    let mut subs: Vec<PathBuf> = fs::read_dir(dir)?.flatten().map(|e| e.path()).collect();
    subs.sort();
    for platform_dir in subs.iter().filter(|p| p.is_dir()) {
        let entry_path = platform_dir.join("updater.json");
        if !entry_path.exists() {
            bail!("{} has no updater.json", platform_dir.display());
        }
        let entry = read_json(&entry_path)?;
        let (p, f) = (
            entry["platform"].as_str().unwrap_or(""),
            entry["file"].as_str().unwrap_or(""),
        );
        platforms.insert(
            p.to_string(),
            json!({
                "url": format!("https://github.com/{repo}/releases/download/{tag}/{f}"),
                "signature": entry["signature"],
            }),
        );
        let mut files: Vec<PathBuf> = fs::read_dir(platform_dir)?.flatten().map(|e| e.path()).collect();
        files.sort();
        for f in files {
            if f.file_name().is_some_and(|n| n != "updater.json") {
                assets.push(f.to_string_lossy().into_owned());
            }
        }
    }
    let missing: Vec<&str> = RELEASE_PLATFORMS
        .iter()
        .copied()
        .filter(|p| !platforms.contains_key(*p))
        .collect();
    if !missing.is_empty() {
        bail!(
            "no build staged for {} — refusing to publish a partial release",
            missing.join(", ")
        );
    }

    let tag_notes = out(&["git", "tag", "-l", "--format=%(contents)", tag]);
    let mut keys: Vec<&String> = platforms.keys().collect();
    keys.sort();
    let keys: Vec<String> = keys.into_iter().cloned().collect();
    let manifest = json!({
        "version": version,
        "notes": if tag_notes.is_empty() { format!("NeuroSkill\u{2122} v{version}") } else { tag_notes },
        "pub_date": chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        "platforms": platforms,
    });
    write("latest.json", format!("{}\n", util::to_json_pretty(&manifest)))?;
    println!("✓ latest.json: {}", keys.join(", "));

    publish_llm_catalog(ctx, &Args::default())?;
    let shared = ["latest.json", "llm_catalog.json", "llm_catalog.json.sha256"];

    // draft → publish
    let existing = capture(&["gh", "release", "view", tag, "--json", "isDraft"])?;
    if existing.status.success() {
        let v: Value = serde_json::from_slice(&existing.stdout).unwrap_or(Value::Null);
        if v["isDraft"].as_bool() != Some(true) {
            bail!("{tag} is already published; a published release is never replaced");
        }
        ctx.log("removing the unpublished draft left by an earlier attempt");
        ctx.run(&["gh", "release", "delete", tag, "--yes"])?;
    }
    let title = format!("Skill v{version}");
    let mut create: Vec<&str> = vec!["gh", "release", "create", tag];
    create.extend(assets.iter().map(String::as_str));
    create.extend(shared);
    create.extend(["--draft", "--verify-tag", "--title", &title, "--notes-file", notes]);
    if rc {
        create.push("--prerelease");
    }
    ctx.run(&create)?;
    let mut edit = vec!["gh", "release", "edit", tag, "--draft=false"];
    edit.extend(if rc {
        &["--prerelease", "--latest=false"][..]
    } else {
        &["--latest"][..]
    });
    ctx.run(&edit)?;
    println!(
        "✓ published {tag} ({}) with {} assets",
        if rc {
            "pre-release, rc channel"
        } else {
            "latest, stable channel"
        },
        assets.len() + shared.len()
    );

    ensure_rc_latest_release(ctx)?;
    let mut upload = vec!["gh", "release", "upload", "rc-latest"];
    upload.extend(shared);
    upload.push("--clobber");
    ctx.run(&upload)?;
    println!("✓ latest.json + llm_catalog.json mirrored to rc-latest");
    Ok(())
}

/// The `rc-latest` release: a mutable pointer whose assets (not its tag) rc
/// clients read. Pre-release, so it never becomes GitHub's "latest".
fn ensure_rc_latest_release(ctx: &Ctx) -> Result<()> {
    if capture(&["gh", "release", "view", "rc-latest"])?.status.success() {
        return Ok(());
    }
    ctx.log("rc-latest release does not exist — creating");
    ctx.run(&[
        "gh", "release", "create", "rc-latest", "--prerelease", "--title", "RC channel pointer", "--notes",
        "Mutable release that always carries the latest latest.json (RC or stable build). Used by users opted into the rc update channel. Do not delete.",
    ])
}

/// Problems with an LLM catalog that would mislead users or break the app; empty
/// if none. Curated quirks the app tolerates are not errors.
pub fn validate_llm_catalog(cat: &Value) -> Vec<String> {
    let mut errors = vec![];
    let Some(obj) = cat.as_object() else {
        return vec!["catalog is not a JSON object".into()];
    };
    let empty = Map::new();
    let families = obj.get("families").and_then(Value::as_object).unwrap_or(&empty);
    let models: &[Value] = obj
        .get("models")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if models.is_empty() {
        errors.push("no models".into());
    }
    let gguf = Regex::new(r"(?i)\.gguf$").unwrap();
    let mut seen = HashSet::new();
    for m in models {
        let fam = m["family"].as_str().unwrap_or("undefined");
        let file = m["filename"].as_str().unwrap_or("");
        let id = format!("{fam}/{}", if m["filename"].is_null() { "undefined" } else { file });
        if !families.contains_key(fam) {
            errors.push(format!("{id}: unknown family"));
        }
        // GGUF files, or multi-file packs (mlx-community) listing their files.
        let is_pack = m["shard_files"]
            .as_array()
            .is_some_and(|s| s.iter().any(|x| x.as_str() == Some(file)));
        if !gguf.is_match(file) && !is_pack {
            errors.push(format!("{id}: not a .gguf file or a listed pack file"));
        }
        if !m["size_gb"].as_f64().is_some_and(|s| s > 0.0) {
            errors.push(format!("{id}: size_gb must be > 0"));
        }
        if !seen.insert(id.clone()) {
            errors.push(format!("{id}: duplicate entry"));
        }
    }
    for (id, f) in families {
        if f["repo"].as_str().is_none_or(str::is_empty) {
            errors.push(format!("family {id}: no repo"));
        }
    }
    let mmproj = Regex::new("(?i)mmproj").unwrap();
    let is_mmproj = |m: &Value| mmproj.is_match(m["filename"].as_str().unwrap_or(""));
    let active = obj.get("active_model").and_then(Value::as_str).unwrap_or("");
    match models.iter().find(|m| m["filename"].as_str() == Some(active)) {
        None => errors.push(format!(
            "active_model {} is not in the catalog",
            or_undefined(obj.get("active_model"))
        )),
        Some(m) if is_mmproj(m) => errors.push(format!("active_model {active} is a vision projector")),
        Some(_) => {}
    }
    if let Some(p) = obj
        .get("active_mmproj")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
    {
        if !models.iter().any(|m| is_mmproj(m) && m["filename"].as_str() == Some(p)) {
            errors.push(format!("active_mmproj {p} is not a projector in the catalog"));
        }
    }
    errors
}

fn or_undefined(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
        None => "undefined".into(),
    }
}

/// The rlx git revision this build runs models on, from Cargo.lock.
fn locked_rlx_revision() -> Result<Value> {
    let lock = read("Cargo.lock")?;
    let re = Regex::new(r#"\[\[package\]\]\nname = "rlx"\nversion = "([^"]+)"\nsource = "([^"]+)""#).unwrap();
    let Some(c) = re.captures(&lock) else {
        return Ok(Value::Null);
    };
    let source = &c[2];
    Ok(json!({
        "version": &c[1],
        "source": source.split('#').next().unwrap_or(source),
        "rev": source.contains('#').then(|| source.rsplit('#').next().unwrap_or("")),
    }))
}

/// Validate catalogs/llm_catalog.json (the catalog compiled into this build)
/// and write it as release assets with a `compatibility` block first, plus a
/// SHA-256. `--upload --tag T` uploads; `--mirror-to-rc-latest` mirrors.
fn publish_llm_catalog(ctx: &Ctx, args: &Args) -> Result<()> {
    let src = "catalogs/llm_catalog.json";
    let cat = read_json(src)?;
    let errors = validate_llm_catalog(&cat);
    if !errors.is_empty() {
        bail!("{src} is not publishable:\n  {}", errors.join("\n  "));
    }
    let version = conf_version()?;
    let commit = std::env::var("GITHUB_SHA")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| util::git(&["rev-parse", "HEAD"]));
    let compatibility = json!({
        "schema": LLM_CATALOG_SCHEMA,
        "min_app_version": LLM_CATALOG_MIN_APP_VERSION,
        "bundled_in": { "version": version, "tag": format!("v{version}"), "commit": commit, "platforms": RELEASE_PLATFORMS },
        "runtime": { "rlx": locked_rlx_revision()? },
    });
    // The app ignores unknown top-level fields, so any schema-1 app reads this.
    let mut published = Map::new();
    published.insert("compatibility".into(), compatibility.clone());
    for (k, v) in cat.as_object().into_iter().flatten() {
        if k != "compatibility" {
            published.insert(k.clone(), v.clone());
        }
    }
    let raw = format!("{}\n", util::to_json_pretty(&Value::Object(published)));
    let files = ["llm_catalog.json", "llm_catalog.json.sha256"];
    write(files[0], &raw)?;
    write(files[1], format!("{}  llm_catalog.json\n", sha256_hex(raw.as_bytes())))?;
    println!(
        "✓ llm_catalog.json valid ({} models, {} families, default {})",
        cat["models"].as_array().map_or(0, Vec::len),
        cat["families"].as_object().map_or(0, Map::len),
        cat["active_model"].as_str().unwrap_or("")
    );
    let rev = compatibility["runtime"]["rlx"]["rev"]
        .as_str()
        .map(|r| &r[..r.len().min(8)])
        .unwrap_or("?")
        .to_string();
    println!(
        "  compatible: app >= {LLM_CATALOG_MIN_APP_VERSION} (schema {LLM_CATALOG_SCHEMA}); bundled in v{version}, rlx {rev}"
    );
    if args.flag("upload") {
        let Some(tag) = args.opt("tag") else {
            bail!("--upload needs --tag")
        };
        ctx.run(&["gh", "release", "upload", tag, files[0], files[1], "--clobber"])?;
        println!("✓ llm_catalog.json uploaded to release {tag}");
    }
    if args.flag("mirror-to-rc-latest") {
        ensure_rc_latest_release(ctx)?;
        ctx.run(&["gh", "release", "upload", "rc-latest", files[0], files[1], "--clobber"])?;
        println!("✓ llm_catalog.json mirrored to rc-latest");
    }
    Ok(())
}

/// Reconcile Casks/neuroskill.rb to a released build: only its `version` and
/// `sha256` lines change; a no-op when already current.
///
///   update-cask [--version V] [--sha256 HEX] [--dmg PATH] [--cask PATH] [--repo OWNER/NAME]
///
/// version: given, else the latest stable GitHub release. sha256: given, else
/// from --dmg, else the release asset's digest via `gh api` (no download).
fn update_cask(args: &Args) -> Result<()> {
    let repo = args
        .opt("repo")
        .map(String::from)
        .or_else(|| std::env::var("GITHUB_REPOSITORY").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "NeuroSkill-com/skill".into());
    let cask = args.opt("cask").unwrap_or("Casks/neuroskill.rb");
    let version = match args.opt("version") {
        Some(v) => v.trim_start_matches('v').to_string(),
        None => {
            let v = util::out_checked(&["gh", "api", &format!("repos/{repo}/releases/latest"), "-q", ".tag_name"])?;
            let v = v.trim_start_matches('v').to_string();
            if v.is_empty() {
                bail!("could not resolve the latest stable release");
            }
            v
        }
    };
    let dmg = format!("NeuroSkill_{version}_aarch64.dmg");
    let sha = match (args.opt("sha256"), args.opt("dmg")) {
        (Some(s), _) => s.to_string(),
        (None, Some(path)) => sha256_hex(&fs::read(path)?),
        (None, None) => {
            let q = format!(".assets[] | select(.name==\"{dmg}\") | .digest");
            let d = util::out_checked(&["gh", "api", &format!("repos/{repo}/releases/tags/v{version}"), "-q", &q])?;
            if d.is_empty() {
                bail!("release v{version} has no asset named {dmg}");
            }
            d.trim_start_matches("sha256:").to_string()
        }
    };
    if !Regex::new("^[0-9a-f]{64}$").unwrap().is_match(&sha) {
        bail!("invalid sha256: {sha}");
    }
    let before = read(cask)?;
    let ver_re = Regex::new(r#"(?m)^(\s*version\s+)"[^"]*""#).unwrap();
    let sha_re = Regex::new(r#"(?m)^(\s*sha256\s+)"[^"]*""#).unwrap();
    if !ver_re.is_match(&before) || !sha_re.is_match(&before) {
        bail!("{cask} is missing a version or sha256 stanza");
    }
    let after = ver_re.replace(&before, format!("${{1}}\"{version}\"")).into_owned();
    let after = sha_re.replace(&after, format!("${{1}}\"{sha}\"")).into_owned();
    if after == before {
        println!("Cask already current: version {version}, sha256 {}…", &sha[..12]);
        return Ok(());
    }
    write(cask, after)?;
    println!("Updated {cask} → version {version}, sha256 {}…", &sha[..12]);
    Ok(())
}

fn discord_notify(args: &Args) -> Result<()> {
    let webhook = env("DISCORD_WEBHOOK_URL");
    if webhook.is_empty() {
        println!("⚠ DISCORD_WEBHOOK_URL not set, skipping.");
        return Ok(());
    }
    // The full message, capped for the embed field (limit 1024).
    let full = util::git(&["log", "-1", "--format=%B"]);
    let commit = if full.chars().count() > 500 {
        format!("{}…", full.chars().take(500).collect::<String>())
    } else {
        full
    };
    let o = |k: &str| args.opt(k).unwrap_or("").to_string();
    let (status, version, run_url, release_url) = (o("status"), o("version"), o("run-url"), o("release-url"));
    let success = status == "success";
    let desc = if success {
        format!(
            "Build published and ready to download.\n\n**[Download v{version}]({})**",
            if release_url.is_empty() { &run_url } else { &release_url }
        )
    } else {
        format!("The build failed. Check the run for details.\n\n**[View failed run]({run_url})**")
    };
    let actor = std::env::var("GITHUB_ACTOR")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "ci".into());
    let payload = json!({ "embeds": [{
        "title": o("title"), "description": desc, "url": run_url,
        "color": if success { 3066993 } else { 15158332 },
        "fields": [
            { "name": "Tag", "value": format!("`{}`", o("tag")), "inline": true },
            { "name": "Version", "value": format!("`{version}`"), "inline": true },
            { "name": "Platform", "value": o("platform"), "inline": true },
            { "name": "Actor", "value": actor, "inline": true },
            { "name": "Commit", "value": commit, "inline": false },
        ],
        "footer": { "text": env("GITHUB_REPOSITORY") },
    }]});
    // curl reads the body from stdin: no shell, so no quoting trouble anywhere.
    let sent = Command::new("curl")
        .args([
            "-sS",
            "-f",
            "-X",
            "POST",
            "-H",
            "Content-Type: application/json",
            "--data-binary",
            "@-",
            &webhook,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .and_then(|mut c| {
            c.stdin
                .take()
                .expect("piped")
                .write_all(payload.to_string().as_bytes())?;
            c.wait()
        });
    if !sent.is_ok_and(|s| s.success()) {
        println!("⚠ Discord notification failed (non-fatal).");
    }
    Ok(())
}

// ── macOS signing ────────────────────────────────────────────────────────────

// Only `Developer ID Application` certificates produce binaries Gatekeeper
// trusts for distribution, and Safari only loads the app's extension when the
// app clears Gatekeeper. Catch the wrong identity before a 15-minute build.
fn validate_apple_signing_identity(ctx: &Ctx) -> Result<()> {
    let id = env("APPLE_SIGNING_IDENTITY");
    if id.is_empty() {
        ctx.error("APPLE_SIGNING_IDENTITY is empty.");
        return Err(util::exit(1));
    }
    if !id.starts_with("Developer ID Application") {
        let redacted = Regex::new(r"\(.+\)").unwrap().replace(&id, "(…)").into_owned();
        for line in [
            "APPLE_SIGNING_IDENTITY must be a 'Developer ID Application' certificate.".to_string(),
            format!("  Got: {redacted}"),
            "  Why: only Developer ID Application certs pass Gatekeeper for distribution.".into(),
            "       Apple Development / Mac Developer certs only work for the signing".into(),
            "       developer's own Mac via Xcode — Safari refuses to load extensions".into(),
            "       from apps Gatekeeper rejects on end-user machines.".into(),
            "  Fix: regenerate the cert at https://developer.apple.com/account/resources/certificates".into(),
            "       choosing 'Developer ID Application', export to .p12, and update both".into(),
            "       APPLE_CERTIFICATE and APPLE_SIGNING_IDENTITY secrets.".into(),
        ] {
            ctx.error(line);
        }
        return Err(util::exit(1));
    }
    println!("✓ APPLE_SIGNING_IDENTITY is a Developer ID Application certificate.");
    Ok(())
}

fn import_apple_cert(ctx: &Ctx) -> Result<()> {
    let tmp = PathBuf::from(env("RUNNER_TEMP"));
    let keychain = tmp.join("app-signing.keychain-db").to_string_lossy().into_owned();
    let mut random = [0u8; 32];
    fs::File::open("/dev/urandom").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut random))?;
    let password = base64::engine::general_purpose::STANDARD.encode(random);
    gh_env(ctx.cmd, "KEYCHAIN_PATH", &keychain);
    gh_env(ctx.cmd, "KEYCHAIN_PASSWORD", &password);
    ctx.run(&["security", "create-keychain", "-p", &password, &keychain])?;
    ctx.run(&["security", "set-keychain-settings", "-lut", "21600", &keychain])?;
    ctx.run(&["security", "unlock-keychain", "-p", &password, &keychain])?;
    let cert = tmp.join("cert.p12");
    write(&cert, b64_decode(&env("APPLE_CERTIFICATE"))?)?;
    let cert_s = cert.to_string_lossy().into_owned();
    let pw = env("APPLE_CERTIFICATE_PASSWORD");
    let imported = ctx.run(&[
        "security",
        "import",
        &cert_s,
        "-k",
        &keychain,
        "-P",
        &pw,
        "-T",
        "/usr/bin/codesign",
        "-T",
        "/usr/bin/security",
    ]);
    let _ = fs::remove_file(&cert);
    imported?;
    ctx.run(&[
        "security",
        "set-key-partition-list",
        "-S",
        "apple-tool:,apple:",
        "-s",
        "-k",
        &password,
        &keychain,
    ])?;
    ctx.run(&[
        "security",
        "list-keychains",
        "-d",
        "user",
        "-s",
        &keychain,
        "login.keychain",
    ])?;
    println!("✓ Apple Developer certificate imported into {keychain}");
    Ok(())
}

/// Prepare WidgetKit automatic signing on GitHub Actions runners.
fn setup_widget_signing(ctx: &Ctx) -> Result<()> {
    let team = env("APPLE_TEAM_ID");
    if team.is_empty() {
        ctx.warning("APPLE_TEAM_ID not set — skipping widget signing setup");
        return Ok(());
    }
    gh_env(ctx.cmd, "WIDGET_CODE_SIGN_STYLE", "Automatic");
    let home = PathBuf::from(env("HOME"));
    // Optional: App Store Connect API key for -allowProvisioningUpdates.
    let (key_id, issuer, key_b64) = (
        env("APPLE_ASC_KEY_ID"),
        env("APPLE_ASC_KEY_ISSUER_ID"),
        env("APPLE_ASC_KEY_BASE64"),
    );
    if !key_id.is_empty() && !issuer.is_empty() && !key_b64.is_empty() {
        let dir = home.join(".private_keys");
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("AuthKey_{key_id}.p8"));
        write(&path, b64_decode(&key_b64)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        }
        gh_env(ctx.cmd, "AUTH_KEY_PATH", &path.to_string_lossy());
        gh_env(ctx.cmd, "AUTH_KEY_ID", &key_id);
        gh_env(ctx.cmd, "AUTH_KEY_ISSUER_ID", &issuer);
        println!("✓ App Store Connect API key installed for widget provisioning ({key_id})");
    } else {
        println!("ℹ No APPLE_ASC_KEY_* secrets — relying on portal profiles + -allowProvisioningUpdates");
    }
    // Optional: a pre-downloaded macOS provisioning profile.
    let profile = env("APPLE_WIDGET_PROVISIONING_PROFILE_BASE64");
    if !profile.is_empty() {
        let dir = home.join("Library/MobileDevice/Provisioning Profiles");
        fs::create_dir_all(&dir)?;
        let path = dir.join("SkillWidgetsWidgetExtension.provisionprofile");
        write(&path, b64_decode(&profile)?)?;
        println!("✓ Widget provisioning profile installed ({})", path.display());
    }
    println!("✓ Widget signing ready (team {team}, automatic)");
    Ok(())
}

fn build_widgets(ctx: &Ctx) -> Result<()> {
    let script = Path::new("extensions").join("widgets").join("build-widgets.sh");
    if !script.exists() {
        bail!("Missing {}", script.display());
    }
    ctx.run(&["bash", &script.to_string_lossy(), "--release", "--ci"])
}

fn validate_notarization(ctx: &Ctx) -> Result<()> {
    println!("Checking notarization credentials …");
    ctx.log("$ xcrun notarytool history …");
    let o = capture(&[
        "xcrun",
        "notarytool",
        "history",
        "--apple-id",
        &env("APPLE_ID"),
        "--password",
        &env("APPLE_PASSWORD"),
        "--team-id",
        &env("APPLE_TEAM_ID"),
        "--output-format",
        "json",
    ])?;
    let output = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    if output.contains("\"history\"") {
        println!("✓ Notarization credentials are valid.");
    } else if Regex::new(r"(?i)unauthorized|invalid.*credentials|401")
        .unwrap()
        .is_match(&output)
    {
        ctx.error("Apple notarization credentials are invalid.");
        ctx.error("Generate a new app-specific password at https://appleid.apple.com");
        ctx.error("Then update APPLE_PASSWORD in: GitHub → Settings → Environments → Release → Secrets");
        return Err(util::exit(1));
    } else {
        ctx.warning("Could not verify notarization credentials (Apple API may be intermittent).");
        ctx.warning(format!("Output: {}", output.chars().take(500).collect::<String>()));
        println!("Proceeding — actual notarization will fail later if credentials are invalid.");
    }
    Ok(())
}

// ── Runners ──────────────────────────────────────────────────────────────────

fn free_disk_space(ctx: &Ctx) -> Result<()> {
    for d in [
        "/usr/local/lib/android",
        "/usr/share/dotnet",
        "/opt/ghc",
        "/usr/local/.ghcup",
        "/usr/local/share/powershell",
        "/usr/local/share/chromium",
        "/usr/share/swift",
        "/opt/hostedtoolcache/CodeQL",
    ] {
        if Path::new(d).exists() {
            let _ = ctx.run(&["sudo", "rm", "-rf", d]);
        }
    }
    let _ = capture(&["sudo", "docker", "image", "prune", "-af"]);
    let _ = ctx.run(&["df", "-h", "/"]);
    Ok(())
}

fn install_protoc_windows(ctx: &Ctx) -> Result<()> {
    let found = || capture(&["where", "protoc"]).is_ok_and(|o| o.status.success());
    if found() {
        return ctx.run(&["protoc", "--version"]);
    }
    let mut installed = false;
    for i in 1..=3u64 {
        ctx.log("$ choco install protoc --no-progress -y");
        let _ = capture(&["choco", "install", "protoc", "--no-progress", "-y"]);
        if found() {
            installed = true;
            break;
        }
        ctx.log(format!("choco attempt {i} failed, retrying in {}s...", 5 * i));
        std::thread::sleep(std::time::Duration::from_secs(5 * i));
    }
    if !installed {
        println!("[warn] Chocolatey unavailable; falling back to direct download");
        let ver = "25.3";
        let url =
            format!("https://github.com/protocolbuffers/protobuf/releases/download/v{ver}/protoc-{ver}-win64.zip");
        let tmp = std::env::var("RUNNER_TEMP")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir());
        let zip = tmp.join(format!("protoc-{ver}-win64.zip"));
        let dest = tmp.join(format!("protoc-{ver}"));
        fs::create_dir_all(&dest)?;
        ctx.run(&["curl", "-fSL", &url, "-o", &zip.to_string_lossy()])?;
        ctx.run(&["tar", "-xf", &zip.to_string_lossy(), "-C", &dest.to_string_lossy()])?;
        let bin = dest.join("bin");
        if !bin.join("protoc.exe").exists() {
            bail!("protoc fallback install failed: protoc.exe not found");
        }
        let bin_s = bin.to_string_lossy().into_owned();
        gh_path(ctx.cmd, &bin_s);
        std::env::set_var("PATH", format!("{bin_s};{}", env("PATH")));
        println!("[ok] Installed protoc via direct download");
    }
    ctx.run(&["protoc", "--version"])
}

// ── VC++ runtime from the VS feed ────────────────────────────────────────────

/// The VC++ runtime the app ships beside its exe (the exe is built with the
/// dynamic CRT, and vcomp140 is OpenMP's). scripts/ensure-vcredist.ps1 takes
/// the same five from a Windows runner's Visual Studio.
const VCREDIST_DLLS: &[&str] = &[
    "vcruntime140.dll",
    "vcruntime140_1.dll",
    "msvcp140.dll",
    "msvcp140_1.dll",
    "vcomp140.dll",
];

/// The newest MSVC toolset's x64 redistributable, from the Visual Studio
/// package feed cargo-xwin takes the CRT libraries from: the channel names
/// the package manifest, which lists each package's URL and SHA-256. Its
/// five DLLs go into DIR, and CRT_REDIST_DIR names it (as on Windows).
fn fetch_vcredist(ctx: &Ctx, args: &Args) -> Result<()> {
    let dir = PathBuf::from(args.pos.first().context("usage: cargo xtask ci fetch-vcredist DIR")?);
    let channel: Value = serde_json::from_str(&util::out_checked(&[
        "curl",
        "-fsSL",
        "https://aka.ms/vs/17/release/channel",
    ])?)?;
    let manifest_url = channel["channelItems"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|i| i["id"] == "Microsoft.VisualStudio.Manifests.VisualStudio")
        .and_then(|i| i["payloads"][0]["url"].as_str())
        .context("the VS channel names no package manifest")?
        .to_string();
    let manifest: Value = serde_json::from_str(&util::out_checked(&["curl", "-fsSL", &manifest_url])?)?;
    let re = Regex::new(r"^Microsoft\.VC\.([\d.]+)\.CRT\.Redist\.X64\.base$").unwrap();
    let version = |id: &str| -> Option<Vec<u32>> {
        let v = re.captures(id)?.get(1)?.as_str();
        v.split('.').map(|n| n.parse().ok()).collect()
    };
    let package = manifest["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((version(p["id"].as_str()?)?, p)))
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, p)| p)
        .context("the VS manifest lists no x64 CRT redistributable")?;
    let id = package["id"].as_str().unwrap_or_default();
    let payload = &package["payloads"][0];
    let (url, sha) = (
        payload["url"].as_str().context("no payload URL")?,
        payload["sha256"].as_str().context("no payload SHA-256")?.to_lowercase(),
    );
    ctx.log(format!("{id} ({})", package["version"].as_str().unwrap_or("?")));

    let tmp = std::env::var("RUNNER_TEMP")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let vsix = tmp.join(format!("{id}.vsix"));
    let vsix_s = vsix.to_string_lossy().into_owned();
    ctx.run(&["curl", "-fsSL", "--retry", "5", url, "-o", &vsix_s])?;
    let got = sha256_hex(&fs::read(&vsix)?);
    if got != sha {
        bail!("{id}: SHA-256 {got}, the manifest says {sha}");
    }

    // x64/Microsoft.VC143.CRT/… and x64/Microsoft.VC143.OpenMP/vcomp140.dll,
    // not the debug or spectre copies beside them.
    let names = util::out_checked(&["unzip", "-Z1", &vsix_s])?;
    fs::create_dir_all(&dir)?;
    let dir_s = dir.to_string_lossy().into_owned();
    for dll in VCREDIST_DLLS {
        let entry = names
            .lines()
            .find(|n| {
                let parts: Vec<&str> = n.split('/').collect();
                parts.len() >= 3
                    && parts[parts.len() - 1].eq_ignore_ascii_case(dll)
                    && parts[parts.len() - 3] == "x64"
                    && Regex::new(r"^Microsoft\.VC\d+\.(CRT|OpenMP)$")
                        .unwrap()
                        .is_match(parts[parts.len() - 2])
            })
            .with_context(|| format!("{id} has no x64 {dll}"))?;
        ctx.run(&["unzip", "-q", "-j", "-o", &vsix_s, entry, "-d", &dir_s])?;
    }
    let _ = fs::remove_file(&vsix);
    gh_env(ctx.cmd, "CRT_REDIST_DIR", &dir_s);
    println!("[ok] {} VC++ runtime DLLs in {dir_s}", VCREDIST_DLLS.len());
    Ok(())
}

// ── Self-test / dry run ──────────────────────────────────────────────────────

fn self_test(ctx: &Ctx) -> Result<()> {
    let mut errors = vec![];
    let known: HashSet<&str> = COMMANDS.iter().map(|(n, _)| *n).collect();
    let re = Regex::new(r"xtask ci\s+([a-z][-a-z]*)").unwrap();
    let mut ymls: Vec<PathBuf> = fs::read_dir(".github/workflows")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .chain(
            fs::read_dir(".github/actions")
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path().join("action.yml")),
        )
        .filter(|p| p.extension().is_some_and(|e| e == "yml") && p.exists())
        .collect();
    ymls.sort();
    for yml in &ymls {
        let content = read(yml)?;
        for c in re.captures_iter(&content) {
            if !known.contains(&c[1]) {
                errors.push(format!("  {}: unknown command '{}'", yml.display(), &c[1]));
            }
        }
    }
    ctx.log(format!("✓ workflow references ({} files)", ymls.len()));

    match read_json("catalogs/llm_catalog.json") {
        Ok(cat) => {
            let e = validate_llm_catalog(&cat);
            if e.is_empty() {
                ctx.log("✓ llm_catalog.json publishable");
            }
            errors.extend(e.into_iter().map(|e| format!("  llm_catalog.json: {e}")));
        }
        Err(e) => errors.push(format!("  llm_catalog.json: {e:#}")),
    }
    match conf_version() {
        Ok(v) => ctx.log(format!("✓ conf_version() = {v}")),
        Err(e) => errors.push(format!("  conf_version(): {e:#}")),
    }
    for (triple, want) in [
        ("aarch64-apple-darwin", "apple"),
        ("x86_64-unknown-linux-gnu", "linux"),
        ("x86_64-pc-windows-msvc", "windows"),
    ] {
        match crate::build::daemon_os_feature(triple) {
            Ok(got) if got == want => {}
            Ok(got) => errors.push(format!("  daemon_os_feature({triple}): got {got}, want {want}")),
            Err(e) => errors.push(format!("  daemon_os_feature({triple}): {e}")),
        }
    }
    ctx.log("✓ daemon_os_feature OS mapping");
    if !errors.is_empty() {
        ctx.error("self-test failed:");
        for e in errors {
            println!("{e}");
        }
        return Err(util::exit(1));
    }
    ctx.log(format!("✓ all {} commands OK", COMMANDS.len()));
    Ok(())
}

fn dry_run_release(ctx: &Ctx, args: &Args) -> Result<()> {
    let target = args.opt("target").unwrap_or("aarch64-apple-darwin");
    let skip_compile = args.flag("skip-compile");
    ctx.log("Step 1/5: resolve version");
    let version = conf_version()?;
    ctx.log(format!("version = {version}"));

    ctx.log("Step 2/5: cargo build (compile-product)");
    if skip_compile {
        ctx.log("(skipped)");
    } else {
        crate::build::main(vec!["--target".into(), target.into(), "--release".into()])?;
    }

    ctx.log("Step 3/5: assemble .app bundle");
    let binary = format!("target/{target}/release/skill-app");
    if !Path::new(&binary).exists() {
        if skip_compile {
            ctx.warning(format!(
                "Binary not found at {binary} — run without --skip-compile first"
            ));
        } else {
            ctx.error(format!("Binary not found at {binary} after build"));
            return Err(util::exit(1));
        }
    } else {
        ctx.run(&["bash", "scripts/assemble-macos-app.sh", target])?;
    }

    ctx.log("Step 4/5: prepare changelog");
    let tag = format!("v{version}");
    let prev = out(&["git", "describe", "--tags", "--abbrev=0", &format!("{tag}^")]);
    let range = if prev.is_empty() {
        "HEAD~20..HEAD".to_string()
    } else {
        format!("{prev}..HEAD")
    };
    write_release_notes(ctx, &version, "dry-run-release-notes.md", &range)?;

    ctx.log("Step 5/5: summary");
    let app = format!("target/{target}/release/bundle/macos/NeuroSkill.app");
    let bar = "=".repeat(60);
    println!("\n{bar}\n  Dry-run release: v{version} ({target})\n{bar}");
    if Path::new(&app).exists() {
        let mb = util::dir_size(Path::new(&app)) as f64 / 1_048_576.0;
        println!("  .app bundle:  {app}  ({mb:.1} MB)");
    } else {
        println!("  .app bundle:  (not found)");
    }
    println!("  changelog:    dry-run-release-notes.md");
    println!("\n  To run:   open '{app}'");
    println!("  To sign:  APPLE_SIGNING_IDENTITY=... bash scripts/assemble-macos-app.sh {target}");
    println!("{bar}\n");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_validation() {
        let ok = json!({
            "active_model": "a-Q4_K_M.gguf", "active_mmproj": "mmproj-a-BF16.gguf",
            "families": { "a": { "repo": "x/a" } },
            "models": [
                { "family": "a", "filename": "a-Q4_K_M.gguf", "size_gb": 1.2 },
                { "family": "a", "filename": "mmproj-a-BF16.gguf", "size_gb": 0.6 },
                { "family": "a", "filename": "config.json", "size_gb": 0.1, "shard_files": ["config.json"] },
            ],
        });
        assert!(validate_llm_catalog(&ok).is_empty(), "{:?}", validate_llm_catalog(&ok));
        let bad = json!({
            "active_model": "mmproj-a-BF16.gguf",
            "families": { "a": {} },
            "models": [
                { "family": "b", "filename": "x.bin", "size_gb": 0 },
                { "family": "a", "filename": "mmproj-a-BF16.gguf", "size_gb": 1 },
                { "family": "a", "filename": "mmproj-a-BF16.gguf", "size_gb": 1 },
            ],
        });
        let e = validate_llm_catalog(&bad);
        for want in [
            "b/x.bin: unknown family",
            "b/x.bin: not a .gguf file or a listed pack file",
            "b/x.bin: size_gb must be > 0",
            "a/mmproj-a-BF16.gguf: duplicate entry",
            "family a: no repo",
            "active_model mmproj-a-BF16.gguf is a vision projector",
        ] {
            assert!(e.iter().any(|x| x == want), "missing {want:?} in {e:?}");
        }
    }

    #[test]
    fn args() {
        let a = Args::parse(&["--tag".into(), "v1".into(), "--upload".into(), "x".into()]);
        assert_eq!(a.opt("tag"), Some("v1"));
        assert!(a.flag("upload"));
        assert_eq!(a.pos, ["x"]);
    }
}
