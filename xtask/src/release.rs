// SPDX-License-Identifier: GPL-3.0-only
//! `release rc|stable|status`, `bump` and `tag`.
//!
//! A cut runs from main (or a release/* branch, for a hotfix on an older line):
//! bump (version + changelog + commit "<version>"), push the branch, push the
//! tag. Work not yet committed is committed first (after a confirmation), and
//! a version already bumped in the tree but not committed (bumped by hand, or
//! with `changes compile`) is released as it is, not bumped again. The tag starts .github/workflows/release.yml, which builds every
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

Run from main, or from a release/* branch to patch an older line (a version of
another line goes on its own release/<version> branch, made from where you are,
and that branch is pushed). A cut bumps the
version, compiles changes/unreleased into the changelog, commits "<version>",
pushes the branch and the tag. CI builds all platforms from the tag and publishes
the release only once every platform succeeded.

Work not yet committed (untracked files too) is shown and, once you confirm,
committed first as "Prepare <version>" (or -m). If VERSION in the tree is already
the next version (bumped but not committed, e.g. by `changes compile`), the cut
commits everything as "<version>" and pushes and tags it, without bumping again.

  --dry-run      Show what would happen; change nothing.
  --check        Run the full check list (scripts/cli.sh test full) before bumping.
  --cross-check  Type-check the Windows build first (scripts/cli.sh check cross).
  --force        Passed to bump: skip its "previous version is tagged" check.
  --yes, -y      Skip the confirmations (committing work, and stable's version prompt).
  -m, --message  The commit message for work not yet committed (default "Prepare <version>").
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
    /// The message for committing work not yet committed (`-m`).
    message: Option<String>,
}

/// What a cut does, from where the tree stands.
#[derive(Debug, PartialEq)]
enum Plan {
    /// VERSION is already `next` in the tree (not committed, not tagged):
    /// commit everything as `next`, push, tag. No bump.
    Prepared { next: String },
    /// Bump to `next` (commit "<next>"), push, tag; any work not yet
    /// committed is committed first, on its own.
    Bump { next: String, commit_pending: bool },
}

/// The cut's plan: `current` is VERSION in the tree, `committed` VERSION at
/// HEAD, `tagged` whether v`current` exists, `pending` whether anything is not
/// committed. A tree whose VERSION moved past HEAD's, untagged, to a version
/// of the kind cut (an RC for `rc`, a bare version for `stable`) is that
/// release prepared by hand.
fn decide(kind: &str, current: &str, committed: &str, tagged: bool, pending: bool) -> Result<Plan> {
    let prepared = current != committed && !tagged && (kind == "rc") == is_rc(current);
    if prepared {
        return Ok(Plan::Prepared {
            next: current.to_string(),
        });
    }
    // (moved, but to the other kind, or to a version already out: not ours to guess)
    if current != committed {
        bail!(
            "VERSION in the tree is {current} but {committed} at HEAD, and it is not a {kind} \
             still to release. Restore it (git checkout HEAD -- VERSION) or set it to the {kind} \
             you mean to cut."
        );
    }
    Ok(Plan::Bump {
        next: plan(kind, current)?,
        commit_pending: pending,
    })
}

/// The branch `next` belongs on when cut from `branch`: `release/<base>` if
/// `branch` is another line's release branch (`None`: stay where it is; main
/// stays main).
fn line_branch(branch: &str, next: &str) -> Option<String> {
    let base = Version::parse(next).ok()?.base();
    let line = format!("release/{base}");
    (branch.starts_with("release/") && branch != line).then_some(line)
}

/// What is not committed (untracked files too; a submodule's own unsaved
/// work is its own business), as `git status --porcelain` lines.
fn pending_changes() -> Vec<String> {
    git(&["status", "--porcelain", "--ignore-submodules=dirty"])
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(String::from)
        .collect()
}

/// Shows what will be committed and asks to go on (or `--yes`). Without a
/// terminal to ask on, `--yes` is needed.
fn confirm_commit(pending: &[String], what: &str, yes: bool) -> Result<()> {
    println!(
        "{BOLD}{} file{} not committed:{RESET}",
        pending.len(),
        if pending.len() == 1 { "" } else { "s" }
    );
    // (each `XY path` as git gives it, left-aligned: the first line's
    // leading space is lost to the output's trim)
    for l in pending.iter().take(40) {
        println!("  {}", l.trim_start());
    }
    if pending.len() > 40 {
        dim(format!("  … and {} more", pending.len() - 40));
    }
    if yes {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        return Err(fail(format!(
            "Refusing to commit {what} without a terminal to confirm on. Pass --yes."
        )));
    }
    print!("Commit them {what}? [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    if !matches!(answer.trim(), "y" | "Y" | "yes") {
        return Err(fail("Not confirmed. Nothing changed."));
    }
    Ok(())
}

/// Stages everything and commits it as `message`. The lock is checked as CI
/// builds it (`--locked`), and a local rlx overlay is switched to the
/// deployed pins for the commit, as `bump` does.
fn commit_all(message: &str) -> Result<()> {
    let was_local = rlx_local_active();
    if was_local {
        run(&["bash", "scripts/rlx", "deployed"])?;
    }
    let result = (|| -> Result<()> {
        let status = std::process::Command::new("cargo")
            .args(["metadata", "--locked", "--offline", "--format-version=1"])
            .stdout(std::process::Stdio::null())
            .status()?;
        if !status.success() {
            bail!("Cargo.lock does not match Cargo.toml (cargo metadata --locked failed): update it before releasing.");
        }
        run(&["git", "add", "-A"])?;
        run(&["git", "commit", "-m", message])?;
        Ok(())
    })();
    if was_local {
        run(&["bash", "scripts/rlx", "local"])?;
    }
    result
}

fn cut(kind: &str, o: CutOpts) -> Result<()> {
    let branch = git(&["rev-parse", "--abbrev-ref", "HEAD"]);
    if branch != "main" && !branch.starts_with("release/") {
        return Err(fail(format!(
            "Release from main (or a release/* hotfix branch). You are on '{branch}'."
        )));
    }
    let pending = pending_changes();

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
    let committed = git(&["show", "HEAD:VERSION"]).trim().to_string();
    let decided = decide(
        kind,
        &current,
        &committed,
        tag_exists(&format!("v{current}")),
        !pending.is_empty(),
    )
    .map_err(fail)?;
    let next = match &decided {
        Plan::Prepared { next } | Plan::Bump { next, .. } => next.clone(),
    };
    let tag = format!("v{next}");
    if tag_exists(&tag) {
        return Err(fail(format!(
            "{tag} already exists, and a published tag is never moved."
        )));
    }

    // Each version line has its own branch (release/0.1.5): a version of
    // another line cut from a release branch goes on its own, made from HEAD
    // (what is not committed comes along), not on the branch it was cut from.
    let (branch, upstream) = match line_branch(&branch, &next) {
        Some(line) => {
            let here = !git(&["rev-parse", "--verify", "--quiet", &format!("refs/heads/{line}")]).is_empty();
            let there = !git(&["ls-remote", "--heads", "origin", &line]).is_empty();
            if here || there {
                return Err(fail(format!(
                    "{next} belongs on {line}, which already exists. Switch to it (git checkout {line}) and cut from there."
                )));
            }
            log(format!("{next} goes on its own branch, {line} (made from {branch})"));
            if !o.dry_run {
                run(&["git", "switch", "-c", &line])?;
            }
            (line, String::new())
        }
        None => (branch, upstream),
    };

    // A run that died between its bump commit and its tag left VERSION
    // untagged; bump refuses to go past that, so finish the tag first.
    if matches!(decided, Plan::Bump { .. })
        && !tag_exists(&format!("v{current}"))
        && git(&["log", "-1", "--format=%s"]) == current
    {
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

    let pending_message = o.message.clone().unwrap_or_else(|| format!("Prepare {next}"));
    match &decided {
        Plan::Prepared { .. } => log(format!(
            "{committed} → {next}, already in the tree: committing it as it is (branch {branch}, tag {tag})"
        )),
        Plan::Bump { .. } => log(format!("{current} → {next}  (branch {branch}, tag {tag})")),
    }
    if o.dry_run {
        if !pending.is_empty() {
            dim(format!("[dry-run] {} file(s) not committed:", pending.len()));
            for l in pending.iter().take(40) {
                dim(format!("  {}", l.trim_start()));
            }
        }
        let steps = match &decided {
            Plan::Prepared { .. } => format!("commit everything as \"{next}\""),
            Plan::Bump { commit_pending, .. } => format!(
                "{}{}run bump {next}{}",
                if *commit_pending {
                    format!("commit the work as \"{pending_message}\", ")
                } else {
                    String::new()
                },
                fragment
                    .as_ref()
                    .map(|(p, _)| format!("write {p} from the RC notes, "))
                    .unwrap_or_default(),
                if o.check { " --check" } else { "" }
            ),
        };
        dim(format!("[dry-run] would {steps}, push {branch}, push {tag}"));
        return Ok(());
    }
    if !pending.is_empty() {
        let what = match &decided {
            Plan::Prepared { .. } => format!("as the release \"{next}\""),
            Plan::Bump { .. } => format!("as \"{pending_message}\" before the bump"),
        };
        confirm_commit(&pending, &what, o.yes)?;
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
    if let Plan::Prepared { .. } = &decided {
        // Prepared by hand: checked (if asked), committed as the release.
        if o.check {
            crate::check::main(vec!["full".into()])?;
        }
        log(format!("commit \"{next}\""));
        commit_all(&next)?;
        return push_and_tag(kind, &branch, &upstream, &tag, &next);
    }
    // Work not committed goes in a commit of its own, before the bump's.
    if !pending.is_empty() {
        log(format!("commit \"{pending_message}\""));
        commit_all(&pending_message)?;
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

    push_and_tag(kind, &branch, &upstream, &tag, &next)
}

/// Pushes the branch (setting its upstream the first time) and the tag.
fn push_and_tag(kind: &str, branch: &str, upstream: &str, tag: &str, next: &str) -> Result<()> {
    if upstream.is_empty() {
        log(format!("git push -u origin {branch}"));
        run(&["git", "push", "-u", "origin", branch])?;
    } else if only_bumped_since_upstream() {
        // The pre-push hook passed on the parent when it was pushed; for a
        // version string and changelog it would rebuild and test the changed
        // crates again (about a minute).
        log("git push --no-verify (only the version and changelog changed since the last push)");
        run(&["git", "push", "--no-verify"])?;
        self::tag(vec!["--no-verify".into()])?;
        return pushed(kind, branch, tag, next);
    } else {
        log("git push");
        run(&["git", "push"])?;
    }
    self::tag(vec![])?;
    pushed(kind, branch, tag, next)
}

/// HEAD is one commit past its upstream, and that commit only bumps the
/// version and moves changelog text.
fn only_bumped_since_upstream() -> bool {
    let parent = git(&["rev-parse", "HEAD^"]);
    if parent.is_empty() || parent != git(&["rev-parse", "@{u}"]) {
        return false;
    }
    let files = git(&["diff", "--name-only", "HEAD^", "HEAD"]);
    let lines = git(&["diff", "-U0", "HEAD^", "HEAD", "--", "Cargo.toml", "Cargo.lock"]);
    is_version_bump(&files, &lines)
}

/// `files`: the paths a commit changes; `cargo_diff`: its `git diff -U0` of
/// Cargo.toml and Cargo.lock. True when nothing but the version moved.
fn is_version_bump(files: &str, cargo_diff: &str) -> bool {
    let paths_ok = files
        .lines()
        .all(|f| matches!(f, "VERSION" | "Cargo.toml" | "Cargo.lock" | "CHANGELOG.md") || f.starts_with("changes/"));
    let lines_ok = cargo_diff
        .lines()
        .filter(|l| (l.starts_with('+') || l.starts_with('-')) && !l.starts_with("+++") && !l.starts_with("---"))
        .all(|l| l[1..].starts_with("version = \""));
    !files.trim().is_empty() && paths_ok && lines_ok
}

/// What to say once the branch and tag are pushed.
fn pushed(kind: &str, branch: &str, tag: &str, next: &str) -> Result<()> {
    println!();
    println!("\x1b[1;32m✓\x1b[0m {tag} pushed — release.yml is building every platform");
    dim("  watch:  scripts/cli.sh release status");
    dim(format!(
        "  {} gets it once all platforms are built and published.",
        if is_rc(next) { "RC channel users" } else { "Every user" }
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
    let known = [
        "--dry-run",
        "--check",
        "--cross-check",
        "--force",
        "--yes",
        "-y",
        "--help",
        "-h",
        "-m",
        "--message",
    ];
    // (-m takes the next word: the message for committing work first)
    let message = args
        .iter()
        .position(|a| a == "-m" || a == "--message")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let args: Vec<String> = match args.iter().position(|a| a == "-m" || a == "--message") {
        Some(i) => args
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i + 1)
            .map(|(_, a)| a.clone())
            .collect(),
        None => args,
    };
    let flags: Vec<&str> = args.iter().map(String::as_str).filter(|a| a.starts_with('-')).collect();
    let command = args.iter().find(|a| !a.starts_with('-')).map(String::as_str);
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
                message: message.clone(),
            },
        ),
        Some(other) => Err(fail(format!("Unknown command: {other}\n{RELEASE_HELP}"))),
        None => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The release commit (VERSION, the workspace version, the changelog) is
    /// pushed without re-running the pre-push checks; anything else is not.
    #[test]
    fn only_a_version_bump_skips_the_push_checks() {
        let files =
            "CHANGELOG.md\nCargo.lock\nCargo.toml\nVERSION\nchanges/releases/0.1.5-rc.6.md\nchanges/unreleased/x.md\n";
        let bump = "diff --git a/Cargo.toml b/Cargo.toml\n--- a/Cargo.toml\n+++ b/Cargo.toml\n@@ -3 +3 @@\n-version = \"0.1.5-rc.5\"\n+version = \"0.1.5-rc.6\"\n";
        assert!(is_version_bump(files, bump));
        let dep = format!("{bump}@@ -9 +9 @@\n-serde = \"1.0.1\"\n+serde = \"1.0.2\"\n");
        assert!(!is_version_bump(files, &dep));
        assert!(!is_version_bump("VERSION\ncrates/skill-app/src/main.rs\n", bump));
        assert!(!is_version_bump("", ""));
    }

    /// A version bumped in the tree, not committed and not tagged, is
    /// released as it is; a clean tree (or one with only other work) bumps;
    /// a VERSION moved to the other kind is refused.
    #[test]
    fn a_cut_plans_from_where_the_tree_stands() {
        let prepared = decide("rc", "0.1.5-rc.1", "0.1.4", false, true).unwrap();
        assert_eq!(
            prepared,
            Plan::Prepared {
                next: "0.1.5-rc.1".into()
            }
        );
        let stable = decide("stable", "0.1.5", "0.1.5-rc.3", false, true).unwrap();
        assert_eq!(stable, Plan::Prepared { next: "0.1.5".into() });
        // (same VERSION as HEAD: bump, the work committed first if any)
        match decide("rc", "0.1.4", "0.1.4", true, true).unwrap() {
            Plan::Bump { commit_pending, .. } => assert!(commit_pending),
            other => panic!("{other:?}"),
        }
        match decide("rc", "0.1.4", "0.1.4", true, false).unwrap() {
            Plan::Bump { commit_pending, .. } => assert!(!commit_pending),
            other => panic!("{other:?}"),
        }
        // (moved to a stable while cutting an RC, or to one already tagged)
        assert!(decide("rc", "0.1.5", "0.1.4", false, true).is_err());
        assert!(decide("rc", "0.1.5-rc.1", "0.1.4", true, true).is_err());
    }

    /// A version goes on its line's branch: 0.1.5's on release/0.1.5, even
    /// cut from release/0.1.4; main stays main.
    #[test]
    fn a_version_goes_on_its_lines_branch() {
        assert_eq!(
            line_branch("release/0.1.4", "0.1.5-rc.1").as_deref(),
            Some("release/0.1.5")
        );
        assert_eq!(
            line_branch("release/0.1.4", "0.1.4-rc.7"),
            None,
            "a hotfix on its own line"
        );
        assert_eq!(line_branch("release/0.1.5", "0.1.5"), None);
        assert_eq!(line_branch("main", "0.1.6-rc.1"), None);
    }
}
