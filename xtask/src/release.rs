// SPDX-License-Identifier: GPL-3.0-only
//! `release rc|stable|status`, `bump` and `tag`.
//!
//! A cut runs from main (or a release/* branch, for a hotfix on an older line):
//! bump (version + changelog + commit "<version>"), push the branch, push the
//! tag. The tag starts .github/workflows/release.yml, which builds every
//! platform and publishes the GitHub release only when all of them succeeded.
//! RC tags publish as pre-releases (the rc update channel); a bare version
//! publishes as latest. Every version is its own build; nothing is promoted.

use std::collections::HashSet;
use std::io::{BufRead, IsTerminal, Write as _};
use std::path::Path;

use anyhow::{bail, Result};
use regex::Regex;

use crate::changelog::{self, UNRELEASED_DIR};
use crate::util::{self, git, out, read, run, write, CommandFailed, BOLD, DIM, GREEN, RED, RESET};
use crate::version::{self, is_rc, Version};

// ── bump ─────────────────────────────────────────────────────────────────────

const BUMP_HELP: &str = r#"
Usage: scripts/cli.sh bump [version] [--rc] [--check] [--dry-run] [--clean] [--force]

Writes the new version, compiles the changelog fragments and commits "<version>".
Normally run for you by `scripts/cli.sh release`.

Arguments:
  version       Optional specific version (e.g., 1.2.3 or 1.2.3-rc.1).
                If not provided, derives the next version from VERSION.

Flags:
  --rc          Bump to a release candidate.
                  Stable → next-patch-rc.1   (e.g., 0.5.0 → 0.5.1-rc.1)
                  RC     → next RC iteration (e.g., 0.5.1-rc.1 → 0.5.1-rc.2)
                Without --rc, RC versions advance to the next stable patch.
  --check       Run the full check list first (scripts/cli.sh test full). Off by default:
                CI runs it on the tag before anything is published.
  --dry-run     Run the checks without changing anything
  --clean       Clean Rust build artifacts after a successful bump
  --force       Bypass the "current version is tagged and pushed" check

VERSION is the source of truth. bump writes it and the Cargo workspace version
(root Cargo.toml [workspace.package]), which skill-app, skill-daemon and
skill-tty inherit.
"#;

// `scripts/rlx local` path-patches rlx onto sibling checkouts through
// .cargo/rlx-local.toml and hides the rewritten Cargo.lock with skip-worktree.
// The bump commit must carry the committed GitHub-pinned lock (CI and release
// builds use exactly those pins), so a local session is switched to deployed
// for the bump and switched back afterwards.
const RLX_LOCAL_CONFIG: &str = ".cargo/rlx-local.toml";
const RLX_LOCAL_MARK: &str = "# managed by skill/scripts/ensure-rlx.sh";

fn rlx_local_active() -> bool {
    read(RLX_LOCAL_CONFIG).is_ok_and(|s| s.contains(RLX_LOCAL_MARK))
}

/// Refuse to bump past a version that was never tagged and pushed: that is
/// how a version gets skipped, or bumped twice.
fn check_version_tagged(version: &str) -> Result<()> {
    let tag = format!("v{version}");
    if git(&["rev-parse", "--verify", "--quiet", &format!("refs/tags/{tag}")]).is_empty() {
        bail!(
            "Bump aborted: Current version {version} is not tagged locally.\n\
             Run 'scripts/cli.sh tag' to create and push the tag before bumping to a new version."
        );
    }
    let remotes = git(&["remote"]);
    let on_remote = remotes.lines().map(str::trim).filter(|r| !r.is_empty()).any(|r| {
        util::capture(&[
            "git",
            "ls-remote",
            "--tags",
            "--exit-code",
            r,
            &format!("refs/tags/{tag}"),
        ])
        .is_ok_and(|o| o.status.success())
    });
    if !on_remote {
        bail!(
            "Bump aborted: Tag {tag} exists locally but not on any remote.\n\
             Run 'git push --tags' or 'scripts/cli.sh tag' to push the tag before bumping to a new version."
        );
    }
    Ok(())
}

/// Tracked files that differ from HEAD, staged or not.
fn changed_tracked_paths() -> Vec<String> {
    git(&["diff", "--name-only", "HEAD"])
        .lines()
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

/// The fallback when no fragment was written: commits since the last bump,
/// filed by their conventional-commit prefix.
fn generate_fragment_from_git_log(current: &str) -> Result<()> {
    let mut range = String::new();
    let sha = git(&[
        "log",
        "--all",
        "--format=%H",
        &format!("--grep=^{}$", current.replace('.', "\\.")),
        "-1",
    ]);
    if !sha.is_empty() {
        range = format!("{sha}..HEAD");
    }
    if range.is_empty() {
        let last = git(&["describe", "--tags", "--abbrev=0"]);
        if last.starts_with('v') {
            range = format!("{last}..HEAD");
        }
    }
    let mut argv = vec!["log", "--no-merges", "--format=%B"];
    if !range.is_empty() {
        argv.push(&range);
    }
    let commits = git(&argv);

    // A wrong category tells the reader something false ("fixed glib" filed
    // under Features), so unprefixed commits go to the honest `Refactor`.
    let category_of = |prefix: &str| match prefix {
        "feat" => "Features",
        "perf" => "Performance",
        "fix" | "revert" => "Bugfixes",
        "build" | "ci" | "chore" | "test" => "Build",
        "docs" => "Docs",
        _ => "Refactor",
    };
    let prefix =
        Regex::new(r"^(feat|fix|chore|docs|style|refactor|perf|test|build|ci|revert|WIP)(\(.+?\))?!?:").unwrap();
    let version_only = Regex::new(r"^\d+\.\d+\.\d+(-rc\.\d+)?$").unwrap();
    let spaces = Regex::new(r"\s+").unwrap();
    let mut by_cat: Vec<(&str, Vec<String>)> = vec![];
    let mut seen = HashSet::new();
    for commit in commits.split("\n\n").filter(|c| !c.is_empty()) {
        let Some(subject) = commit.split('\n').find(|l| !l.is_empty()) else {
            continue;
        };
        if version_only.is_match(subject) || !seen.insert(subject.to_string()) {
            continue;
        }
        let (cat, text) = match prefix.captures(subject) {
            Some(m) => (
                category_of(&m[1]),
                spaces.replace_all(&commit.replace('\n', " "), " ").trim().to_string(),
            ),
            None => ("Refactor", subject.to_string()),
        };
        match by_cat.iter_mut().find(|(c, _)| *c == cat) {
            Some((_, b)) => b.push(format!("- {text}")),
            None => by_cat.push((cat, vec![format!("- {text}")])),
        }
    }
    let count: usize = by_cat.iter().map(|(_, b)| b.len()).sum();
    if count == 0 {
        by_cat.push(("Build", vec!["- Minor updates and improvements".into()]));
    }
    // No preamble: anything before the first `### ` fails validation.
    let fragment: Vec<String> = by_cat
        .iter()
        .map(|(c, b)| format!("### {c}\n\n{}\n", b.join("\n")))
        .collect();
    std::fs::create_dir_all(UNRELEASED_DIR)?;
    write(Path::new(UNRELEASED_DIR).join("auto-git-log.md"), fragment.join("\n"))?;
    println!(
        "[bump] Generated changelog fragment with {} entries from git log",
        count.max(1)
    );
    Ok(())
}

pub fn bump(args: Vec<String>) -> Result<()> {
    let mut version_arg = None;
    let (mut dry_run, mut clean, mut force, mut rc, mut check) = (false, false, false, false, false);
    for a in &args {
        match a.as_str() {
            "--dry-run" => dry_run = true,
            "--clean" => clean = true,
            "--force" => force = true,
            "--rc" => rc = true,
            "--check" => check = true,
            "--help" | "-h" => {
                println!("{BUMP_HELP}");
                return Ok(());
            }
            a if !a.starts_with('-') => version_arg = Some(a.to_string()),
            a => bail!("Unknown flag: {a}"),
        }
    }

    let current = version::read_file()?;
    if force {
        println!("[bump] --force flag used: skipping version tag check");
    } else {
        check_version_tagged(&current)?;
    }
    let next = match version_arg {
        Some(v) => version::validate(&v)?,
        None => Version::parse(&current)?.bump(rc),
    };
    let release_file = format!("{}/{next}.md", changelog::RELEASES_DIR);
    if Path::new(&release_file).exists() {
        bail!("Bump aborted: {release_file} already exists.");
    }

    let validated = changelog::validate_unreleased()?;
    if validated.files.is_empty() {
        eprintln!();
        eprintln!("  ⚠  No changelog fragment was written for this release.");
        eprintln!("     Falling back to raw commit subjects, which become user-visible");
        eprintln!("     release notes verbatim — typos, WIP markers and all.");
        eprintln!("     Prefer: scripts/cli.sh changes new <slug> --category <Category>");
        eprintln!();
        if !dry_run {
            generate_fragment_from_git_log(&current)?;
        }
    } else {
        let n = validated.files.len();
        println!(
            "[bump] Found {n} changelog fragment{} — will use these instead of git log",
            if n == 1 { "" } else { "s" }
        );
    }

    if check {
        crate::check::main(vec!["full".into()])?;
    }
    if dry_run {
        return Ok(());
    }

    let was_local = rlx_local_active();
    if was_local {
        run(&["bash", "scripts/rlx", "deployed"])?;
    }
    let head_before = git(&["rev-parse", "HEAD"]);
    // The user's own uncommitted work: a failed bump must not touch it.
    let dirty_before: HashSet<String> = changed_tracked_paths().into_iter().collect();

    // Ctrl-C reaches this process and the child it waits on (cargo). Without a
    // handler this process dies on the spot, before the revert below, and a
    // half-applied bump is left in the tree.
    let guard = interrupt::Guard::install();
    let result = bump_apply(&next, clean);
    let interrupted = guard.interrupted()
        || result
            .as_ref()
            .err()
            .and_then(|e| e.downcast_ref::<CommandFailed>())
            .is_some_and(|c| matches!(c.signal, Some(2 | 15)) || matches!(c.code, Some(130 | 143)));
    drop(guard);

    if let Err(e) = &result {
        eprintln!(
            "\n{BOLD}{RED}[bump] {} — reverting the bump's changes…{RESET}",
            if interrupted { "Interrupted" } else { "Failed" }
        );
        let touched: Vec<String> = changed_tracked_paths()
            .into_iter()
            .filter(|p| !dirty_before.contains(p))
            .collect();
        let mut revert_ok = true;
        if !touched.is_empty() {
            let mut argv = vec!["git", "checkout", "HEAD", "--"];
            argv.extend(touched.iter().map(String::as_str));
            revert_ok &= util::run_ok(&argv);
        }
        let kept: Vec<String> = changed_tracked_paths()
            .into_iter()
            .filter(|p| dirty_before.contains(p))
            .collect();
        if !kept.is_empty() {
            eprintln!("[bump] Left your own uncommitted changes alone: {}", kept.join(", "));
        }
        let _ = util::capture(&["git", "clean", "-fd", changelog::RELEASES_DIR]);
        if !revert_ok {
            eprintln!("{RED}[bump] Revert failed. Manual cleanup may be needed.{RESET}");
            eprintln!("[bump] To restore manually: git reset --hard {head_before}");
        }
        eprintln!("{RED}{e}{RESET}");
    }
    if was_local {
        run(&["bash", "scripts/rlx", "local"])?;
    }
    match result {
        Ok(()) => Ok(()),
        // 130 = 128 + SIGINT, the conventional status for "stopped by Ctrl-C".
        Err(_) => Err(util::exit(if interrupted { 130 } else { 1 })),
    }
}

fn bump_apply(next: &str, clean: bool) -> Result<()> {
    let checkpoint = || -> Result<()> {
        if interrupt::fired() {
            bail!("Interrupted");
        }
        Ok(())
    };
    version::write_file(next)?;
    println!("[bump] Wrote VERSION → {next}");
    let cargo = read("Cargo.toml")?;
    let re = version::workspace_version_re();
    if !re.is_match(&cargo) {
        bail!("Could not find [workspace.package] version in Cargo.toml");
    }
    write("Cargo.toml", re.replace(&cargo, format!("${{1}}\"{next}\"")).as_bytes())?;
    println!("[bump] Wrote Cargo.toml [workspace.package] version → {next}");
    checkpoint()?;

    let r = changelog::compile(next, &util::today_utc())?;
    if r.entries == 0 {
        bail!("Bump aborted: no changelog entries were compiled. Ensure changes/unreleased contains valid markdown fragments.");
    }
    println!(
        "\n[bump] Compiled {} changelog entr{} from {} fragment{}:",
        r.entries,
        if r.entries == 1 { "y" } else { "ies" },
        r.consumed.len(),
        if r.consumed.len() == 1 { "" } else { "s" }
    );
    for f in &r.consumed {
        println!("[bump]   - {f}");
    }
    println!("[bump] Category counts:");
    for (c, n) in &r.counts {
        println!("[bump]   - {c}: {n}");
    }

    // Sync Cargo.lock to the bumped crate versions so CI `--locked` builds
    // pass. `cargo metadata` keeps every git revision (`generate-lockfile`
    // would float rlx to the tip of main).
    checkpoint()?;
    println!("[bump] Refreshing Cargo.lock (cargo metadata, pinned revisions kept)…");
    let status = std::process::Command::new("cargo")
        .args(["metadata", "--format-version=1"])
        .stdout(std::process::Stdio::null())
        .status()?;
    if !status.success() {
        bail!(CommandFailed {
            argv: "cargo metadata".into(),
            code: status.code(),
            signal: None
        });
    }
    checkpoint()?;
    if clean {
        crate::misc::clean_rust(vec![])?;
    }
    run(&["git", "add", "-A"])?;
    run(&["git", "commit", "-m", next])?;
    println!("\n{BOLD}{GREEN}[bump] ✓ {next} committed successfully{RESET}");
    Ok(())
}

/// SIGINT/SIGTERM recorded instead of killing the process, while a guard lives.
mod interrupt {
    use std::sync::atomic::{AtomicBool, Ordering};

    static FIRED: AtomicBool = AtomicBool::new(false);

    pub fn fired() -> bool {
        FIRED.load(Ordering::SeqCst)
    }

    pub struct Guard;

    #[cfg(unix)]
    mod sys {
        extern "C" {
            pub fn signal(sig: i32, handler: usize) -> usize;
        }
        pub const SIGINT: i32 = 2;
        pub const SIGTERM: i32 = 15;
        pub const SIG_DFL: usize = 0;
        pub extern "C" fn on_signal(_: i32) {
            super::FIRED.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl Guard {
        pub fn install() -> Self {
            FIRED.store(false, Ordering::SeqCst);
            #[cfg(unix)]
            for sig in [sys::SIGINT, sys::SIGTERM] {
                // SAFETY: the handler only stores to an atomic, which is
                // async-signal-safe; `signal` is the libc function of that name.
                unsafe {
                    sys::signal(sig, sys::on_signal as *const () as usize);
                }
            }
            Guard
        }

        pub fn interrupted(&self) -> bool {
            fired()
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            #[cfg(unix)]
            for sig in [sys::SIGINT, sys::SIGTERM] {
                // SAFETY: restores the default disposition.
                unsafe {
                    sys::signal(sig, sys::SIG_DFL);
                }
            }
        }
    }
}

// ── tag ──────────────────────────────────────────────────────────────────────

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

/// Tag HEAD as v<VERSION> and push the tag to every remote. Idempotent; a tag
/// that exists elsewhere is never moved. `--no-verify` skips the pre-push hook.
pub fn tag(args: Vec<String>) -> Result<()> {
    let no_verify = args.iter().any(|a| a == "--no-verify");
    let die = |m: String| -> anyhow::Error {
        eprintln!("{RED}[tag] {m}{RESET}");
        util::exit(1)
    };
    let tag = format!("v{}", version::read_file()?);
    let head = util::out_checked(&["git", "rev-parse", "HEAD"])?;
    let remotes: Vec<String> = git(&["remote"])
        .lines()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(String::from)
        .collect();
    if remotes.is_empty() {
        return Err(die(
            "no git remote is configured, so there is nowhere to push the tag.".into()
        ));
    }

    // Look at every remote first, so a collision leaves no stray tag.
    let mut on_remote = vec![];
    for remote in &remotes {
        let o = util::capture(&[
            "git",
            "ls-remote",
            "--tags",
            remote,
            &format!("refs/tags/{tag}"),
            &format!("refs/tags/{tag}^{{}}"),
        ])?;
        if !o.status.success() {
            return Err(die(format!(
                "could not reach '{remote}' to check for {tag}: {}",
                String::from_utf8_lossy(&o.stderr).trim()
            )));
        }
        let text = String::from_utf8_lossy(&o.stdout).trim().to_string();
        let existing = (!text.is_empty()).then(|| {
            let rows: Vec<Vec<&str>> = text.lines().map(|l| l.split_whitespace().collect()).collect();
            // An annotated tag lists itself and, on a `^{}` line, its commit.
            let peeled = rows.iter().find(|r| r.get(1).is_some_and(|x| x.ends_with("^{}")));
            peeled.unwrap_or(&rows[0])[0].to_string()
        });
        if let Some(e) = &existing {
            if *e != head {
                return Err(die(format!(
                    "{remote} already has {tag}, pointing at {}, not HEAD ({}).\n       \
                     A release with this version is already published there, and its tag is never overwritten.\n       \
                     Bump to the next version instead.",
                    short(e),
                    short(&head)
                )));
            }
        }
        on_remote.push((remote.clone(), existing));
    }

    if !git(&["rev-parse", "--verify", "--quiet", &format!("refs/tags/{tag}")]).is_empty() {
        let at = git(&["rev-list", "-n", "1", &tag]);
        if at != head {
            return Err(die(format!(
                "{tag} already exists locally and points at {}, not HEAD ({}).\n       \
                 Tags are not moved. If {tag} was already released, VERSION is stale: bump to the next version.\n       \
                 If that tag was a mistake and never pushed: git tag -d {tag}, then run this again.",
                short(&at),
                short(&head)
            )));
        }
        println!("[tag] {tag} is already on HEAD ({})", short(&head));
    } else {
        util::out_checked(&["git", "tag", &tag])?;
        println!("[tag] created {tag} at {}", short(&head));
    }

    for (remote, existing) in on_remote {
        if existing.is_some() {
            println!("[tag] {remote} already has {tag} on {}", short(&head));
            continue;
        }
        let mut argv = vec!["git", "push"];
        if no_verify {
            argv.push("--no-verify");
        }
        argv.extend([remote.as_str(), tag.as_str()]);
        if !util::run_ok(&argv) {
            return Err(die(format!(
                "pushing {tag} to '{remote}' failed. The tag exists locally, so once the problem is fixed: git push {remote} {tag}"
            )));
        }
        println!("[tag] pushed {tag} to {remote}");
    }
    Ok(())
}

// ── release ──────────────────────────────────────────────────────────────────

const RELEASE_HELP: &str = r#"
Usage: scripts/cli.sh release rc     [--dry-run] [--check] [--cross-check] [--force]
       scripts/cli.sh release stable [--dry-run] [--check] [--cross-check] [--force] [--yes]
       scripts/cli.sh release status

  rc        Cut the next release candidate (pre-release, rc update channel).
  stable    Cut the stable version: the current RC's base version, or the next
            patch if there is no open RC. Asks you to type the version first.
  status    Show VERSION, its tag, the release.yml build and the GitHub release.

Run from main, or from a release/* branch to patch an older line. A cut bumps the
version, compiles changes/unreleased into the changelog, commits "<version>",
pushes the branch and the tag. CI builds all platforms from the tag and publishes
the release only once every platform succeeded.

  --dry-run      Show what would happen; change nothing.
  --check        Run the full check list (scripts/cli.sh test full) before bumping.
  --cross-check  Type-check the Windows build first (scripts/cli.sh check cross).
  --force        Passed to bump: skip its "previous version is tagged" check.
  --yes, -y      stable: skip the confirmation prompt.
"#;

fn fail(msg: impl std::fmt::Display) -> anyhow::Error {
    eprintln!("\x1b[1;31m✗\x1b[0m {msg}");
    util::exit(1)
}

fn log(msg: impl std::fmt::Display) {
    println!("\x1b[1;34m→\x1b[0m {msg}");
}

fn dim(msg: impl std::fmt::Display) {
    println!("{DIM}{msg}{RESET}");
}

fn tag_exists(tag: &str) -> bool {
    !git(&["rev-parse", "--verify", "--quiet", &format!("refs/tags/{tag}")]).is_empty()
}

/// The version a cut produces. A base version whose stable tag exists has
/// shipped, so its RCs are finished and the next cut starts the next patch.
fn plan(kind: &str, current: &str) -> Result<String> {
    let v = Version::parse(current)?;
    let open_rc = v.rc.is_some() && !tag_exists(&format!("v{}", v.base()));
    Ok(match (kind, open_rc) {
        ("rc", true) => v.bump(true),
        ("rc", false) => format!("{}-rc.1", v.next_patch()),
        (_, true) => v.base(),
        (_, false) => v.next_patch(),
    })
}

struct CutOpts {
    dry_run: bool,
    check: bool,
    cross_check: bool,
    force: bool,
    yes: bool,
}

fn cut(kind: &str, o: CutOpts) -> Result<()> {
    let branch = git(&["rev-parse", "--abbrev-ref", "HEAD"]);
    if branch != "main" && !branch.starts_with("release/") {
        return Err(fail(format!(
            "Release from main (or a release/* hotfix branch). You are on '{branch}'."
        )));
    }
    if !git(&["status", "--porcelain", "--untracked-files=no"]).is_empty() {
        if !o.dry_run {
            return Err(fail("Working tree is dirty. Commit or stash first."));
        }
        dim("[dry-run] working tree is dirty; a real cut would stop here");
    }

    // Decide from what is published, not from what this clone last saw.
    log("git fetch --tags origin");
    run(&["git", "fetch", "--quiet", "--tags", "origin"])?;
    let upstream = git(&["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}"]);
    if !upstream.is_empty() {
        let behind: u64 = git(&["rev-list", "--count", &format!("HEAD..{upstream}")])
            .parse()
            .unwrap_or(0);
        if behind > 0 {
            return Err(fail(format!(
                "{branch} is {behind} commit(s) behind {upstream}. Run: git pull --ff-only"
            )));
        }
    }

    let current = version::read_file()?;
    let next = plan(kind, &current)?;
    let tag = format!("v{next}");
    if tag_exists(&tag) {
        return Err(fail(format!(
            "{tag} already exists, and a published tag is never moved."
        )));
    }

    // A run that died between its bump commit and its tag left VERSION
    // untagged; bump refuses to go past that, so finish the tag first.
    if !tag_exists(&format!("v{current}")) && git(&["log", "-1", "--format=%s"]) == current {
        log(format!("v{current} was bumped but never tagged; tagging it first"));
        if !o.dry_run {
            self::tag(vec![])?;
        }
    }

    // A stable release after RCs ships the RCs' combined notes as its own.
    let mut fragment: Option<(String, String)> = None;
    if kind == "stable" && is_rc(&current) && Version::parse(&current)?.base() == next {
        let text = changelog::stable_fragment_from_rc_notes(&next)?;
        let path = format!("{UNRELEASED_DIR}/release-{next}.md");
        if !text.is_empty() {
            if Path::new(&path).exists() {
                return Err(fail(format!("{path} already exists. Remove or commit it first.")));
            }
            fragment = Some((path, text));
        }
    }

    log(format!("{current} → {next}  (branch {branch}, tag {tag})"));
    if o.dry_run {
        dim(format!(
            "[dry-run] would {}run bump {next}{}, push {branch}, push {tag}",
            fragment
                .as_ref()
                .map(|(p, _)| format!("write {p} from the RC notes, "))
                .unwrap_or_default(),
            if o.check { " --check" } else { "" }
        ));
        return Ok(());
    }
    if kind == "stable" && !o.yes {
        if !std::io::stdin().is_terminal() {
            return Err(fail(
                "Refusing to ship stable without a terminal to confirm on. Pass --yes.",
            ));
        }
        print!("Type {next} to build and publish it to every stable user: ");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if answer.trim() != next {
            return Err(fail("Not confirmed. Nothing changed."));
        }
    }

    if o.cross_check {
        log("scripts/cli.sh check cross (Windows type-check, so a platform-only break fails before tagging)");
        crate::check::cross(vec![])?;
    }
    if let Some((path, text)) = &fragment {
        std::fs::create_dir_all(UNRELEASED_DIR)?;
        write(path, text)?;
        log(format!(
            "wrote {path} ({} entries from the RC notes)",
            text.lines().filter(|l| l.starts_with("- ")).count()
        ));
    }

    let mut bump_args = vec![next.clone()];
    if o.check {
        bump_args.push("--check".into());
    }
    if o.force {
        bump_args.push("--force".into());
    }
    log(format!("bump {}", bump_args.join(" ")));
    if let Err(e) = bump(bump_args) {
        // bump reverts its own changes; the notes fragment is ours to remove.
        if let Some((path, _)) = &fragment {
            let _ = std::fs::remove_file(path);
        }
        return Err(e);
    }

    if upstream.is_empty() {
        log(format!("git push -u origin {branch}"));
        run(&["git", "push", "-u", "origin", &branch])?;
    } else {
        log("git push");
        run(&["git", "push"])?;
    }
    self::tag(vec![])?;

    println!();
    println!("\x1b[1;32m✓\x1b[0m {tag} pushed — release.yml is building every platform");
    dim("  watch:  scripts/cli.sh release status");
    dim(format!(
        "  {} gets it once all platforms are built and published.",
        if is_rc(&next) { "RC channel users" } else { "Every user" }
    ));
    if kind == "stable" && branch != "main" {
        dim(format!(
            "  {branch} is a side branch: merge it back into main so main's VERSION moves on."
        ));
    }
    Ok(())
}

fn status() -> Result<()> {
    let version = version::read_file()?;
    let tag = format!("v{version}");
    println!(
        "VERSION  {version}  ({})",
        if is_rc(&version) { "release candidate" } else { "stable" }
    );
    println!("branch   {}", git(&["rev-parse", "--abbrev-ref", "HEAD"]));
    if git(&["ls-remote", "--tags", "origin", &format!("refs/tags/{tag}")]).is_empty() {
        println!("tag      {tag} is not on origin yet — scripts/cli.sh release rc|stable cuts the next one");
        return Ok(());
    }
    println!("tag      {tag} on origin");

    let runs = out(&[
        "gh",
        "run",
        "list",
        "--workflow",
        "release.yml",
        "--branch",
        &tag,
        "--limit",
        "1",
        "--json",
        "status,conclusion,url",
    ]);
    match serde_json::from_str::<serde_json::Value>(if runs.is_empty() { "[]" } else { &runs }) {
        Ok(v) => match v.get(0) {
            Some(r) => {
                let s = |k: &str| r[k].as_str().unwrap_or("").to_string();
                let state = if s("conclusion").is_empty() {
                    s("status")
                } else {
                    s("conclusion")
                };
                println!("build    {state}  {}", s("url"));
            }
            None => println!("build    no release.yml run for this tag"),
        },
        Err(_) => println!("build    (gh unavailable)"),
    }

    let rel = out(&["gh", "release", "view", &tag, "--json", "isDraft,isPrerelease,url"]);
    match serde_json::from_str::<serde_json::Value>(&rel) {
        Ok(r) => {
            let state = if r["isDraft"].as_bool() == Some(true) {
                "draft (not published)"
            } else if r["isPrerelease"].as_bool() == Some(true) {
                "published as pre-release (rc channel)"
            } else {
                "published (stable)"
            };
            println!("release  {state}  {}", r["url"].as_str().unwrap_or(""));
        }
        Err(_) => println!("release  not published yet"),
    }
    Ok(())
}

pub fn release(args: Vec<String>) -> Result<()> {
    let flags: Vec<&str> = args.iter().map(String::as_str).filter(|a| a.starts_with('-')).collect();
    let command = args.iter().find(|a| !a.starts_with('-')).map(String::as_str);
    let known = [
        "--dry-run",
        "--check",
        "--cross-check",
        "--force",
        "--yes",
        "-y",
        "--help",
        "-h",
    ];
    if let Some(f) = flags.iter().find(|f| !known.contains(f)) {
        return Err(fail(format!("Unknown flag: {f}\n{RELEASE_HELP}")));
    }
    let has = |f: &str| flags.contains(&f);
    if command.is_none() || has("--help") || has("-h") {
        println!("{RELEASE_HELP}");
        if command.is_none() {
            status()?;
        }
        return Ok(());
    }
    match command {
        Some("status") => status(),
        Some(kind @ ("rc" | "stable")) => cut(
            kind,
            CutOpts {
                dry_run: has("--dry-run"),
                check: has("--check"),
                cross_check: has("--cross-check"),
                force: has("--force"),
                yes: has("--yes") || has("-y"),
            },
        ),
        Some(other) => Err(fail(format!("Unknown command: {other}\n{RELEASE_HELP}"))),
        None => unreachable!(),
    }
}
