// SPDX-License-Identifier: GPL-3.0-only
//! `cargo xtask check` — the one list of project checks. The git hooks,
//! `scripts/cli.sh test`, `bump --check` and CI all run steps from here, so a
//! check added once is enforced everywhere.
//!
//!   scripts/cli.sh test                     the `fast` tier (default)
//!   scripts/cli.sh test push                what pre-push runs: scoped to files changed vs upstream
//!   scripts/cli.sh test full                everything, unscoped (bump --check runs this)
//!   scripts/cli.sh test shellcheck clippy   individual steps, in the order given
//!   scripts/cli.sh test full --continue     keep going after a failure, report all at the end
//!   scripts/cli.sh test --list              list tiers and steps
//!
//! Tiers:
//!   commit    pre-commit hook: staged files only, seconds (formats + re-stages Rust)
//!   fast      the inner loop: format, lint, unit tests, clippy, tier-1 Rust tests
//!   push      pre-push hook: like `full`, but only for what the push changes
//!   full      every check CI runs on Linux, plus deny
//!   frontend  CI's rlx-lock/translation/catalog/xtask job (no workspace build needed)
//!
//! Steps whose tool is not installed are skipped with a note (CI runs them).

use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Instant;

use anyhow::Result;
use regex::Regex;

use crate::util::{self, git, have, read, DIM, RESET};

enum Action {
    Cmd(Vec<String>),
    Func(&'static str, fn() -> Result<()>),
}

fn cmd(argv: &[&str]) -> Action {
    Action::Cmd(argv.iter().map(|s| s.to_string()).collect())
}

enum Plan {
    Run(Vec<Action>),
    Skip(&'static str),
}

struct Step {
    name: &'static str,
    desc: &'static str,
    tool: Option<&'static str>,
    opt_in: bool,
    plan: fn(&Scope) -> Plan,
}

/// The tier a run is scoped by, with the changed-file sets it needs (computed
/// once, on first use).
struct Scope {
    tier: &'static str,
    staged: OnceCell<Vec<String>>,
    push_base: OnceCell<String>,
    pushed: OnceCell<Vec<String>>,
}

impl Scope {
    fn new(tier: &'static str) -> Self {
        Scope {
            tier,
            staged: OnceCell::new(),
            push_base: OnceCell::new(),
            pushed: OnceCell::new(),
        }
    }

    fn staged(&self) -> &[String] {
        self.staged
            .get_or_init(|| lines(&git(&["diff", "--cached", "--name-only", "--diff-filter=ACMR"])))
    }

    fn push_base(&self) -> &str {
        self.push_base.get_or_init(|| {
            if !git(&["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}"]).is_empty() {
                git(&["merge-base", "HEAD", "@{upstream}"])
            } else if !git(&["rev-parse", "--verify", "--quiet", "HEAD~1"]).is_empty() {
                "HEAD~1".into()
            } else {
                "HEAD".into()
            }
        })
    }

    fn pushed(&self) -> &[String] {
        self.pushed.get_or_init(|| {
            lines(&git(&[
                "diff",
                "--name-only",
                "--diff-filter=d",
                &format!("{}...HEAD", self.push_base()),
            ]))
            .into_iter()
            .filter(|f| Path::new(f).exists())
            .collect()
        })
    }

    fn pushed_matching(&self, re: &str) -> bool {
        let re = Regex::new(re).unwrap();
        self.pushed().iter().any(|f| re.is_match(f))
    }
}

fn lines(s: &str) -> Vec<String> {
    s.lines().filter(|l| !l.is_empty()).map(String::from).collect()
}

const RUST_FILES: &str = r"\.rs$|(^|/)Cargo\.(toml|lock)$";
const XTASK: &[&str] = &["--manifest-path", "xtask/Cargo.toml"];
const TIER1_CRATES: [&str; 5] = ["skill-constants", "skill-eeg", "skill-tools", "skill-exg", "skill-gpu"];

/// `-p` flags for the workspace crates a push touches, the standalone crates
/// (own [workspace], e.g. skill-viz3d), and whether the root manifest/lock is.
/// The desktop app: its pages and what they share, and the app itself.
const APP_CRATES: [&str; 4] = ["skill-app-core", "skill-app-settings", "skill-app-pages", "skill-app"];

fn pushed_crates(s: &Scope) -> (Vec<String>, Vec<String>, bool) {
    let re = Regex::new(r"^crates/(skill-[^/]+)/").unwrap();
    let ws = Regex::new(r"(?m)^\[workspace\]").unwrap();
    let (mut crates, mut standalone, mut app) = (BTreeSet::new(), BTreeSet::new(), false);
    for f in s.pushed() {
        if let Some(c) = re.captures(f) {
            let manifest = format!("crates/{}/Cargo.toml", &c[1]);
            if read(&manifest).is_ok_and(|m| ws.is_match(&m)) {
                standalone.insert(manifest);
            } else {
                crates.insert(c[1].to_string());
            }
        } else if f == "Cargo.toml" || f == "Cargo.lock" {
            app = true;
        }
    }
    // The app's crates test each other: its shell tests drive every page.
    if crates.iter().any(|c| c.starts_with("skill-app")) {
        crates.extend(APP_CRATES.iter().map(|c| c.to_string()));
    }
    (
        crates.into_iter().flat_map(|c| ["-p".to_string(), c]).collect(),
        standalone.into_iter().collect(),
        app,
    )
}

/// `-p` for each of [`APP_CRATES`].
fn app_flags() -> Vec<String> {
    APP_CRATES
        .iter()
        .flat_map(|c| ["-p".to_string(), c.to_string()])
        .collect()
}

fn with(base: &[&str], extra: &[String], tail: &[&str]) -> Action {
    Action::Cmd(
        base.iter()
            .map(|s| s.to_string())
            .chain(extra.iter().cloned())
            .chain(tail.iter().map(|s| s.to_string()))
            .collect(),
    )
}

fn steps() -> Vec<Step> {
    vec![
        // ── commit tier ──
        Step {
            name: "rlx-lock",
            desc: "Cargo.toml / Cargo.lock pin rlx to GitHub, never a local path",
            tool: None,
            opt_in: false,
            plan: |_| Plan::Run(vec![Action::Func("rlx lock guard", rlx_lock_guard)]),
        },
        Step {
            name: "catalog-json",
            desc: "catalogs/llm_catalog.json parses",
            tool: None,
            opt_in: false,
            plan: |s| {
                if s.tier == "commit" && !s.staged().iter().any(|f| f.ends_with("llm_catalog.json")) {
                    return Plan::Run(vec![]);
                }
                Plan::Run(vec![Action::Func("parse catalogs/llm_catalog.json", || {
                    util::read_json("catalogs/llm_catalog.json").map(|_| ())
                })])
            },
        },
        Step {
            name: "i18n-locales",
            desc: "no locale has untranslated fallback markers",
            tool: None,
            opt_in: false,
            plan: |s| {
                let re = Regex::new(r"^crates/skill-i18n/i18n/.*\.ts$").unwrap();
                if s.tier == "commit" && !s.staged().iter().any(|f| re.is_match(f)) {
                    return Plan::Run(vec![]);
                }
                Plan::Run(vec![Action::Func("i18n locales", crate::i18n::check_locales)])
            },
        },
        Step {
            name: "rustfmt-staged",
            desc: "cargo fmt, then re-stage the formatted .rs files",
            tool: Some("cargo"),
            opt_in: false,
            plan: |s| {
                let rs: Vec<String> = s
                    .staged()
                    .iter()
                    .filter(|f| f.ends_with(".rs") && Path::new(f).exists())
                    .cloned()
                    .collect();
                if rs.is_empty() {
                    return Plan::Run(vec![]);
                }
                let mut acts = vec![cmd(&["cargo", "fmt"])];
                if rs.iter().any(|f| f.starts_with("xtask/")) {
                    acts.push(with(&["cargo", "fmt"], &[], XTASK));
                }
                acts.push(with(&["git", "add", "--"], &rs, &[]));
                Plan::Run(acts)
            },
        },
        // ── formatting / lint ──
        Step {
            name: "fmt",
            desc: "cargo fmt --check",
            tool: None,
            opt_in: false,
            plan: |s| {
                let mut acts = vec![];
                if s.tier == "push" {
                    if s.pushed_matching(RUST_FILES) {
                        acts.push(cmd(&["cargo", "fmt", "--check"]));
                        for m in pushed_crates(s).1 {
                            acts.push(cmd(&["cargo", "fmt", "--check", "--manifest-path", &m]));
                        }
                    }
                    if s.pushed_matching("^xtask/") {
                        acts.push(with(&["cargo", "fmt", "--check"], &[], XTASK));
                    }
                } else {
                    acts.push(cmd(&["cargo", "fmt", "--check"]));
                    acts.push(with(&["cargo", "fmt", "--check"], &[], XTASK));
                }
                Plan::Run(acts)
            },
        },
        Step {
            name: "shellcheck",
            desc: "shell scripts (push: changed files only)",
            tool: Some("shellcheck"),
            opt_in: false,
            plan: |s| {
                if s.tier != "push" {
                    return Plan::Run(vec![cmd(&["bash", "scripts/lint-shell.sh"])]);
                }
                let re = Regex::new(r"\.sh$|^\.githooks/|^scripts/rlx$|^scripts/pkg-scripts/").unwrap();
                let files: Vec<String> = s
                    .pushed()
                    .iter()
                    .filter(|f| re.is_match(f) && !f.starts_with("patches/"))
                    .cloned()
                    .collect();
                if files.is_empty() {
                    return Plan::Run(vec![]);
                }
                Plan::Run(vec![with(&["shellcheck", "--severity=warning"], &files, &[])])
            },
        },
        Step {
            name: "ruff",
            desc: "Python scripts",
            tool: Some("ruff"),
            opt_in: false,
            plan: |_| Plan::Run(vec![cmd(&["ruff", "check", "."])]),
        },
        Step {
            name: "pwsh",
            desc: "PowerShell scripts (PSScriptAnalyzer)",
            tool: Some("pwsh"),
            opt_in: false,
            plan: |_| {
                Plan::Run(vec![cmd(&[
                    "pwsh",
                    "-NoProfile",
                    "-File",
                    "scripts/lint-powershell.ps1",
                ])])
            },
        },
        // ── translations and catalogs ──
        Step {
            name: "i18n",
            desc: "every locale has every English key",
            tool: None,
            opt_in: false,
            plan: |_| {
                Plan::Run(vec![Action::Func("i18n --check", || {
                    crate::i18n::sync(vec!["--check".into()])
                })])
            },
        },
        Step {
            name: "catalogs",
            desc: "LLM catalog, README supported list, HF downloads cache",
            tool: None,
            opt_in: false,
            plan: |_| {
                Plan::Run(vec![
                    Action::Func("sync llm-catalog --check", || {
                        crate::sync::llm_catalog(vec!["--check".into()])
                    }),
                    Action::Func("sync readme --check", || crate::sync::readme(vec!["--check".into()])),
                    Action::Func("sync hf-downloads --check", || {
                        crate::sync::hf_downloads(vec!["--check".into()])
                    }),
                ])
            },
        },
        // ── repo meta ──
        Step {
            name: "changelog",
            desc: "changelog fragments are well-formed",
            tool: None,
            opt_in: false,
            plan: |s| {
                if s.tier == "push" {
                    let base = s.push_base().to_string();
                    return Plan::Run(vec![self_cmd(&["changes", "check", "--base", &base, "--head", "HEAD"])]);
                }
                Plan::Run(vec![Action::Func("changes check", || {
                    crate::changelog::cmd_check(vec![])
                })])
            },
        },
        Step {
            name: "ci",
            desc: "ci self-test + VERSION sync + test-target wiring + xtask tests",
            tool: None,
            opt_in: false,
            plan: |s| {
                if s.tier == "push" && !s.pushed_matching(r"^xtask/|^\.github/|^VERSION$|Cargo\.toml$") {
                    return Plan::Run(vec![]);
                }
                Plan::Run(vec![
                    Action::Func("ci self-test", || crate::ci::main(vec!["self-test".into()])),
                    Action::Func("test targets", test_targets),
                    with(&["cargo", "test", "--locked", "--quiet"], &[], XTASK),
                ])
            },
        },
        // ── Rust ──
        Step {
            name: "deny",
            desc: "cargo deny (licenses, advisories, bans)",
            tool: Some("cargo-deny"),
            opt_in: false,
            plan: |s| {
                if s.tier == "push" && !s.pushed_matching(RUST_FILES) {
                    return Plan::Run(vec![]);
                }
                Plan::Run(vec![cmd(&[
                    "cargo",
                    "deny",
                    "check",
                    "-A",
                    "no-license-field",
                    "-A",
                    "parse-error",
                    "-A",
                    "license-not-encountered",
                ])])
            },
        },
        Step {
            name: "clippy",
            desc: "cargo clippy -D warnings (push: changed crates only)",
            tool: Some("cargo"),
            opt_in: false,
            plan: |s| {
                let xtask = with(
                    &["cargo", "clippy", "--locked"],
                    &[],
                    &["--manifest-path", "xtask/Cargo.toml", "--", "-D", "warnings"],
                );
                if s.tier == "push" {
                    let mut acts = vec![];
                    if s.pushed_matching(RUST_FILES) {
                        let (flags, _, app) = pushed_crates(s);
                        if !flags.is_empty() {
                            acts.push(with(
                                &["cargo", "clippy", "--locked"],
                                &flags,
                                &["--", "-D", "warnings"],
                            ));
                        }
                        if app {
                            acts.push(with(
                                &["cargo", "clippy", "--locked"],
                                &app_flags(),
                                &["--", "-D", "warnings"],
                            ));
                        }
                    }
                    if s.pushed_matching("^xtask/") {
                        acts.push(xtask);
                    }
                    return Plan::Run(acts);
                }
                Plan::Run(vec![
                    Action::Func("rust version", || rust_version(vec![])),
                    cmd(&["cargo", "clippy", "--locked", "--workspace", "--", "-D", "warnings"]),
                    xtask,
                ])
            },
        },
        Step {
            name: "rust",
            desc: "cargo test (fast: tier-1 crates; push: changed crates; full: workspace)",
            tool: Some("cargo"),
            opt_in: false,
            plan: |s| {
                let tier1: Vec<String> = TIER1_CRATES
                    .iter()
                    .flat_map(|c| ["-p".to_string(), c.to_string()])
                    .collect();
                match s.tier {
                    "fast" => Plan::Run(vec![with(&["cargo", "test", "--locked"], &tier1, &[])]),
                    "push" => {
                        if !s.pushed_matching(RUST_FILES) {
                            return Plan::Run(vec![]);
                        }
                        let (flags, _, app) = pushed_crates(s);
                        let mut acts = vec![];
                        if !flags.is_empty() {
                            acts.push(with(&["cargo", "test", "--locked"], &flags, &[]));
                        }
                        if app {
                            acts.push(with(&["cargo", "test", "--locked"], &app_flags(), &[]));
                        }
                        Plan::Run(acts)
                    }
                    _ => Plan::Run(vec![cmd(&["cargo", "test", "--locked", "--workspace"])]),
                }
            },
        },
        // ── opt-in (by name only; need builds, models or hardware) ──
        Step {
            name: "daemon-e2e",
            desc: "daemon service installer E2E (needs a daemon build)",
            tool: None,
            opt_in: true,
            plan: |_| Plan::Run(vec![cmd(&["bash", "scripts/test-daemon-e2e.sh"])]),
        },
        Step {
            name: "llm-e2e",
            desc: "LLM end-to-end (downloads a model)",
            tool: None,
            opt_in: true,
            plan: |_| {
                // Asked for by name: a run with no model cached fails, not passes.
                std::env::set_var("SKILL_E2E_REQUIRE", "1");
                // (`llm` alone is a marker: the test only compiles with a backend)
                let backend = if cfg!(target_os = "macos") {
                    "llm-rlx-metal"
                } else {
                    "llm-rlx-cpu"
                };
                Plan::Run(vec![cmd(&[
                    "cargo",
                    "test",
                    "-p",
                    "skill-llm",
                    "--features",
                    backend,
                    "--test",
                    "llm_e2e",
                    "--",
                    "--nocapture",
                ])])
            },
        },
        Step {
            name: "mlx-e2e",
            desc: "UMAP GPU + FFT Metal E2E (macOS)",
            tool: None,
            opt_in: true,
            plan: |_| {
                if !cfg!(target_os = "macos") {
                    return Plan::Skip("requires macOS");
                }
                Plan::Run(vec![
                    cmd(&[
                        "cargo",
                        "test",
                        "-p",
                        "skill-router",
                        "--features",
                        "gpu",
                        "--",
                        "umap_e2e",
                        "--nocapture",
                        "--test-threads=1",
                        "--include-ignored",
                    ]),
                    cmd(&[
                        "cargo",
                        "test",
                        "-p",
                        "skill-eeg",
                        "--features",
                        "rlx-fft-metal",
                        "--",
                        "--nocapture",
                    ]),
                ])
            },
        },
        Step {
            name: "widgets",
            desc: "WidgetKit extension build + tests (macOS + Xcode)",
            tool: Some("xcodebuild"),
            opt_in: true,
            plan: |_| Plan::Run(vec![cmd(&["bash", "extensions/widgets/build-widgets.sh", "--test"])]),
        },
    ]
}

/// This program again, with `args` (for steps that need their own process).
fn self_cmd(args: &[&str]) -> Action {
    let exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "xtask".into());
    Action::Cmd(std::iter::once(exe).chain(args.iter().map(|s| s.to_string())).collect())
}

const TIERS: &[(&str, &[&str])] = &[
    (
        "commit",
        &["rlx-lock", "catalog-json", "i18n-locales", "rustfmt-staged"],
    ),
    ("fast", &["fmt", "ci", "clippy", "rust"]),
    (
        "push",
        &[
            "rlx-lock",
            "changelog",
            "fmt",
            "shellcheck",
            "ci",
            "deny",
            "clippy",
            "rust",
        ],
    ),
    (
        "full",
        &[
            "rlx-lock",
            "changelog",
            "fmt",
            "shellcheck",
            "ruff",
            "pwsh",
            "i18n",
            "i18n-locales",
            "catalogs",
            "ci",
            "deny",
            "clippy",
            "rust",
        ],
    ),
    ("frontend", &["rlx-lock", "i18n", "i18n-locales", "catalogs", "ci"]),
];

fn list() {
    println!("Tiers:");
    for (t, s) in TIERS {
        println!("  {t:<9} {}", s.join(" "));
    }
    println!("\nSteps:");
    for s in steps() {
        println!(
            "  {:<17} {}{}",
            s.name,
            s.desc,
            if s.opt_in { "  (opt-in)" } else { "" }
        );
    }
}

fn run_action(a: &Action) -> bool {
    match a {
        Action::Cmd(argv) => {
            println!("{DIM}$ {}{RESET}", argv.join(" "));
            let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
            util::run_ok(&refs)
        }
        Action::Func(label, f) => {
            println!("{DIM}$ ({label}){RESET}");
            match f() {
                Ok(()) => true,
                Err(e) => {
                    if e.downcast_ref::<util::Exit>().is_none() {
                        eprintln!("{e:#}");
                    }
                    false
                }
            }
        }
    }
}

pub fn main(args: Vec<String>) -> Result<()> {
    if args.iter().any(|a| a == "--list" || a == "-h" || a == "--help") {
        list();
        return Ok(());
    }
    // A compile cache speeds every cargo step; kache is preferred (an exported
    // RUSTC_WRAPPER overrides ~/.cargo/config.toml); a caller-set one is kept.
    if std::env::var_os("RUSTC_WRAPPER").is_none() {
        if let Some(c) = ["kache", "sccache"].into_iter().find(|t| have(t)) {
            std::env::set_var("RUSTC_WRAPPER", c);
            for k in ["CMAKE_C_COMPILER_LAUNCHER", "CMAKE_CXX_COMPILER_LAUNCHER"] {
                if std::env::var_os(k).is_none() {
                    std::env::set_var(k, c);
                }
            }
        }
    }
    let keep_going = args.iter().any(|a| a == "--continue");
    let names: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| !a.starts_with('-'))
        .collect();
    let tier: Option<&'static str> = match names.as_slice() {
        [] => Some("fast"),
        [one] => TIERS.iter().find(|(t, _)| t == one).map(|(t, _)| *t),
        _ => None,
    };
    let plan: Vec<&str> = match tier {
        Some(t) => TIERS
            .iter()
            .find(|(n, _)| *n == t)
            .map(|(_, s)| s.to_vec())
            .unwrap_or_default(),
        None => names.clone(),
    };
    // Steps named one by one run unscoped, like `full`.
    let scope = Scope::new(tier.unwrap_or("full"));
    let all = steps();
    for n in &plan {
        if !all.iter().any(|s| s.name == *n) {
            eprintln!("Unknown tier or step: {n}\n");
            list();
            return Err(util::exit(2));
        }
    }

    let t0 = Instant::now();
    let mut results: Vec<(&str, &str)> = vec![];
    for name in plan {
        let step = all.iter().find(|s| s.name == name).unwrap();
        let label = format!("\x1b[1;36m▸ {name}{RESET} {DIM}{}{RESET}", step.desc);
        if let Some(tool) = step.tool.filter(|t| !have(t)) {
            if scope.tier != "commit" {
                println!("{label}\n  \x1b[33m⊘ skipped: {tool} not installed (CI runs it){RESET}");
            }
            results.push((name, "skip"));
            continue;
        }
        let actions = match (step.plan)(&scope) {
            Plan::Skip(why) => {
                println!("{label}\n  \x1b[33m⊘ skipped: {why}{RESET}");
                results.push((name, "skip"));
                continue;
            }
            Plan::Run(a) if a.is_empty() => {
                results.push((name, "n/a"));
                continue;
            }
            Plan::Run(a) => a,
        };
        println!("{label}");
        let s0 = Instant::now();
        let ok = actions.iter().all(run_action);
        let secs = s0.elapsed().as_secs();
        println!(
            "{}",
            if ok {
                format!("  \x1b[32m✓ {name} ({secs}s){RESET}")
            } else {
                format!("  \x1b[31m✗ {name} ({secs}s){RESET}")
            }
        );
        results.push((name, if ok { "pass" } else { "fail" }));
        if !ok && !keep_going {
            break;
        }
    }
    let count = |r: &str| results.iter().filter(|(_, x)| *x == r).count();
    let failed: Vec<&str> = results.iter().filter(|(_, r)| *r == "fail").map(|(n, _)| *n).collect();
    let summary = format!(
        "{} passed, {} failed, {} skipped ({}s)",
        count("pass"),
        failed.len(),
        count("skip"),
        t0.elapsed().as_secs()
    );
    let who = tier.unwrap_or("check");
    if !failed.is_empty() {
        println!("\n\x1b[1;31m{who}: {summary} — failed: {}{RESET}", failed.join(", "));
        return Err(util::exit(1));
    }
    println!("\n\x1b[1;32m{who}: {summary}{RESET}");
    Ok(())
}

// ── rlx lock guard ───────────────────────────────────────────────────────────
//
// Local development path-patches rlx onto sibling checkouts (scripts/rlx local),
// which must never reach a commit: CI and releases build the GitHub pins.

fn rlx_lock_guard() -> Result<()> {
    let fail = |m: String| -> Result<()> {
        eprintln!("❌ {m}");
        Err(util::exit(1))
    };
    let indexed = |p: &str| git(&["show", &format!(":{p}")]);
    let toml = Some(indexed("Cargo.toml"))
        .filter(|s| !s.is_empty())
        .map_or_else(|| read("Cargo.toml"), Ok)?;
    if Regex::new(r#"(?m)^[^#\n]*path\s*=\s*"\.\./rlx"#)
        .unwrap()
        .is_match(&toml)
    {
        return fail(
            "Cargo.toml has a ../rlx path dependency. Local rlx belongs in `scripts/rlx local`, not in Cargo.toml."
                .into(),
        );
    }
    let lock = Some(indexed("Cargo.lock"))
        .filter(|s| !s.is_empty())
        .map_or_else(|| read("Cargo.lock"), Ok)?;
    let rlx = Regex::new(r#"\[\[package\]\]\nname = "rlx"\nversion = "[^"]+"\n(source = "[^"]+")?"#).unwrap();
    let source = rlx
        .captures(&lock)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .unwrap_or_default();
    if !Regex::new(r#"source = "git\+https://github\.com/MIT-RLX/rlx(\.git)?"#)
        .unwrap()
        .is_match(&source)
    {
        return fail(format!(
            "Cargo.lock does not pin rlx to git+https://github.com/MIT-RLX/rlx ({}).\n   \
             Fix: scripts/rlx deployed   (restores the GitHub-pinned lock; `scripts/rlx local` afterwards)",
            if source.is_empty() { "path source" } else { &source }
        ));
    }
    // One revision per repo: two revisions of rlx in one build do not compile.
    for repo in ["rlx", "rlx-models"] {
        let re = Regex::new(&format!(
            r##"source = "git\+https://github\.com/MIT-RLX/{}\.git[^"#]*#([0-9a-f]{{40}})""##,
            regex::escape(repo)
        ))
        .unwrap();
        let revs: BTreeSet<&str> = re.captures_iter(&lock).map(|c| c.get(1).unwrap().as_str()).collect();
        if revs.len() > 1 {
            let short: Vec<&str> = revs.iter().map(|r| &r[..7]).collect();
            return fail(format!(
                "Cargo.lock pins {repo} at {} revisions ({}).\n   \
                 Fix: put them back on one: cargo update --offline -p <a {repo} crate> --precise <rev>,\n   \
                 or move them all together with scripts/rlx bump",
                revs.len(),
                short.join(", ")
            ));
        }
    }
    // A package with no `source = ` line is built from a local path.
    let local = |name: &str| {
        let pat = format!("[[package]]\nname = \"{name}\"\nversion = \"");
        lock.match_indices(&pat).any(|(i, _)| {
            let rest = &lock[i + pat.len()..];
            rest.find("\"\n")
                .is_some_and(|end| !rest[end + 2..].starts_with("source = "))
        })
    };
    // .cargo/rlsl-local.toml builds rlsl from ../rlsl, which CI does not have.
    for name in ["rlsl", "rlsl-iroh"] {
        if local(name) {
            return fail(format!(
                "Cargo.lock builds {name} from a local checkout (.cargo/rlsl-local.toml).\n   \
                 Fix: publish rlsl and bump it here, or move .cargo/rlsl-local.toml aside and re-lock: cargo update --offline -p rlsl"
            ));
        }
    }
    // A vendored patch is named for the version it replaces. When `cargo update`
    // moves that crate on, Cargo drops the patch with only a warning (the DuckDB
    // link fix was lost this way four times), so each one must still be locked.
    let vendored = Regex::new(r#"(?m)^([\w-]+)\s*=\s*\{\s*path\s*=\s*"patches/[^"]+""#).unwrap();
    for c in vendored.captures_iter(&toml) {
        let name = &c[1];
        if !local(name) {
            return fail(format!(
                "The vendored patch for {name} is not used: Cargo.lock has moved {name} to another version.\n   \
                 Fix: re-vendor the locked version into patches/ with the same change (see the comment above it in Cargo.toml),\n   \
                 or put {name} back: cargo update -p {name} --precise <the patch's version>"
            ));
        }
    }
    // One webbluetooth: two copies mean two CoreBluetooth managers.
    let wb: Vec<String> = Regex::new(r#"\[\[package\]\]\nname = "webbluetooth"\nversion = "([^"]+)""#)
        .unwrap()
        .captures_iter(&lock)
        .map(|c| c[1].to_string())
        .collect();
    if wb.len() > 1 {
        return fail(format!(
            "Cargo.lock has {} webbluetooth versions ({}).\n   \
             Fix: cargo tree -i webbluetooth@<newer> --target all, then cargo update -p <that crate> --precise <its previous version>",
            wb.len(),
            wb.join(", ")
        ));
    }
    Ok(())
}

// ── test targets ─────────────────────────────────────────────────────────────

/// Fail if an integration-test file would never run: crates with
/// `autotests = false` only build what tests/it.rs (or a `[[test]]`) names,
/// so an unregistered tests/foo.rs is silently skipped.
pub fn test_targets() -> Result<()> {
    let mut problems = vec![];
    let autotests_off = Regex::new(r"(?m)^\s*autotests\s*=\s*false\b").unwrap();
    let roots_re = Regex::new(r#"(?m)^\s*path\s*=\s*"tests/([^"/]+\.rs)""#).unwrap();
    let path_attr = Regex::new(r#"#\[path\s*=\s*"([^"/]+\.rs)"\]"#).unwrap();
    let mod_decl = Regex::new(r"(?m)^\s*(?:pub\s+)?mod\s+(\w+)\s*;").unwrap();
    let mut crates: Vec<_> = fs::read_dir("crates")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    crates.sort();
    for dir in crates {
        let Ok(text) = read(dir.join("Cargo.toml")) else {
            continue;
        };
        if !autotests_off.is_match(&text) {
            continue;
        }
        let tests = dir.join("tests");
        if !tests.exists() {
            continue;
        }
        let roots: Vec<String> = roots_re.captures_iter(&text).map(|c| c[1].to_string()).collect();
        let mut registered: BTreeSet<String> = roots.iter().cloned().collect();
        for r in &roots {
            let Ok(src) = read(tests.join(r)) else { continue };
            registered.extend(path_attr.captures_iter(&src).map(|c| c[1].to_string()));
            registered.extend(mod_decl.captures_iter(&src).map(|c| format!("{}.rs", &c[1])));
        }
        let mut files: Vec<String> = fs::read_dir(&tests)?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|f| f.ends_with(".rs"))
            .collect();
        files.sort();
        for f in files {
            if !registered.contains(&f) {
                problems.push(format!("{}/tests/{f}", dir.display()));
            }
        }
    }
    if problems.is_empty() {
        println!("[check:test-targets] OK: every integration-test file is registered.");
        return Ok(());
    }
    eprintln!("[check:test-targets] These test files are never compiled or run:\n");
    for p in problems {
        eprintln!("  {p}");
    }
    eprintln!(
        "\nThose crates set `autotests = false`. Add each file as a `mod` line in the crate's\n\
         `tests/it.rs` (`#[path = \"<file>\"] mod <name>;`), or declare it as a `[[test]]` in Cargo.toml."
    );
    Err(util::exit(1))
}

// ── Rust version ─────────────────────────────────────────────────────────────

const MIN_RUST: (u32, u32) = (1, 95);

/// Fail on a toolchain older than CI's (clippy lints differ); quiet on success
/// unless --verbose.
pub fn rust_version(args: Vec<String>) -> Result<()> {
    let output = util::out(&["rustc", "--version"]);
    if output.is_empty() {
        eprintln!("\x1b[33m⚠ rustc not found — install Rust: https://rustup.rs{RESET}");
        return Ok(());
    }
    let Some(c) = Regex::new(r"rustc (\d+)\.(\d+)").unwrap().captures(&output) else {
        eprintln!("\x1b[33m⚠ Could not parse Rust version from: {output}{RESET}");
        return Ok(());
    };
    let (major, minor): (u32, u32) = (c[1].parse()?, c[2].parse()?);
    if (major, minor) < MIN_RUST {
        eprintln!(
            "\x1b[31m✗ Rust {major}.{minor} is below minimum {}.{}{RESET}",
            MIN_RUST.0, MIN_RUST.1
        );
        eprintln!("  Run: rustup update stable");
        eprintln!(
            "  CI uses the latest stable (currently {}.{}+) — clippy lints may differ.",
            MIN_RUST.0, MIN_RUST.1
        );
        return Err(util::exit(1));
    }
    if args.iter().any(|a| a == "--verbose") {
        println!("✓ Rust {major}.{minor} (>= {}.{})", MIN_RUST.0, MIN_RUST.1);
    }
    Ok(())
}

// ── Windows cross-check ──────────────────────────────────────────────────────

/// Type-check the Windows builds a macOS `cargo check` cannot see (code behind
/// `cfg(windows)` broke there before, after the tag was pushed), via cargo-xwin.
/// Linux is not covered: its daemon needs system libraries a Mac lacks.
pub fn cross(args: Vec<String>) -> Result<()> {
    const TARGET: &str = "x86_64-pc-windows-msvc";
    let checks: [(&str, &str, &[&str]); 2] = [
        (
            "daemon",
            "Windows daemon",
            &["-p", "skill-daemon", "--features", "windows"],
        ),
        (
            "app",
            "Windows app",
            &[
                "-p",
                "skill-app",
                "-p",
                "skill-app-core",
                "-p",
                "skill-app-settings",
                "-p",
                "skill-app-pages",
                "--features",
                "skill-app/windows",
            ],
        ),
    ];
    let only = match args.as_slice() {
        [] => None,
        [flag, which] if flag == "--only" && checks.iter().any(|(n, _, _)| n == which) => Some(which.clone()),
        _ => {
            eprintln!("Usage: scripts/cli.sh check cross [--only daemon|app]");
            return Err(util::exit(1));
        }
    };
    let on_windows = cfg!(windows);
    if !on_windows && !util::capture(&["cargo", "xwin", "--version"]).is_ok_and(|o| o.status.success()) {
        eprintln!(
            "[check:cross] cargo-xwin is not installed. Install it once:\n  cargo install cargo-xwin --locked\n  rustup target add {TARGET}"
        );
        return Err(util::exit(2));
    }
    let mut failed = false;
    for (name, label, cargo_args) in checks {
        if only.as_deref().is_some_and(|o| o != name) {
            continue;
        }
        let mut full: Vec<&str> = if on_windows {
            vec!["check"]
        } else {
            vec!["xwin", "check"]
        };
        full.push("--locked");
        full.extend_from_slice(cargo_args);
        full.extend(["--target", TARGET]);
        println!("\n[check:cross] {label}: cargo {}", full.join(" "));
        let mut argv = vec!["cargo"];
        argv.extend(full);
        if util::run_ok(&argv) {
            println!("[check:cross] {label} ok");
        } else {
            eprintln!("[check:cross] {label} FAILED");
            failed = true;
        }
    }
    if failed {
        return Err(util::exit(1));
    }
    Ok(())
}

// ── Windows manifest ─────────────────────────────────────────────────────────

/// Validate app/manifest.xml for Windows SxS safety and BLE compatibility.
pub fn windows_manifest(args: Vec<String>) -> Result<()> {
    let path = args.first().map(String::as_str).unwrap_or("app/manifest.xml");
    let fail = |m: &str| -> Result<()> {
        eprintln!("[error] {m}");
        Err(util::exit(1))
    };
    let Ok(xml) = read(path) else {
        return fail(&format!("Manifest not found: {path}"));
    };
    check_manifest(&xml).or_else(|m| fail(&m))?;
    println!("[ok] Windows manifest validated: {path}");
    Ok(())
}

fn check_manifest(xml: &str) -> std::result::Result<(), String> {
    const NS_ASM_V1: &str = "urn:schemas-microsoft-com:asm.v1";
    const NS_COMPAT_V1: &str = "urn:schemas-microsoft-com:compatibility.v1";
    const NS_WIN_2005: &str = "http://schemas.microsoft.com/SMI/2005/WindowsSettings";
    const NS_WIN_2016: &str = "http://schemas.microsoft.com/SMI/2016/WindowsSettings";
    const WIN10_11: &str = "{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}";
    const CC_TOKEN: &str = "6595b64144ccf1df";

    let attr = |tag: &str, name: &str| -> Option<String> {
        Regex::new(&format!(r#"{name}\s*=\s*["']([^"']*)["']"#))
            .unwrap()
            .captures(tag)
            .map(|c| c[1].to_string())
    };
    // The first element named `local` declaring `ns`, else the first named `local`.
    let find_tag = |local: &str, ns: &str| -> Option<String> {
        let a = Regex::new(&format!(
            r#"(?s)<[^>]*?{local}[^>]*xmlns(?::\w+)?\s*=\s*["']{}["'][^>]*>"#,
            regex::escape(ns)
        ))
        .unwrap();
        let b = Regex::new(&format!(r"(?s)<(?:\w+:)?{local}[^>]*>")).unwrap();
        a.find(xml).or_else(|| b.find(xml)).map(|m| m.as_str().to_string())
    };
    let text = |local: &str, ns: &str| -> Option<String> {
        Regex::new(&format!(
            r#"(?s)<(?:\w+:)?{local}[^>]*xmlns(?::\w+)?\s*=\s*["']{}["'][^>]*>([^<]*)<"#,
            regex::escape(ns)
        ))
        .unwrap()
        .captures(xml)
        .map(|c| c[1].trim().to_string())
    };
    let quad = Regex::new(r"^\d+\.\d+\.\d+\.\d+$").unwrap();

    if !xml.contains(NS_ASM_V1) {
        return Err("Root element must reference urn:schemas-microsoft-com:asm.v1".into());
    }
    let asm = find_tag("assemblyIdentity", NS_ASM_V1).ok_or("Missing required element: assemblyIdentity")?;
    if attr(&asm, "type").as_deref() != Some("win32") {
        return Err("assemblyIdentity@type must be 'win32'".into());
    }
    if attr(&asm, "name").is_none_or(|n| n.is_empty()) {
        return Err("assemblyIdentity@name must be non-empty".into());
    }
    if !quad.is_match(&attr(&asm, "version").unwrap_or_default()) {
        return Err("assemblyIdentity@version must match 'A.B.C.D'".into());
    }
    let os = find_tag("supportedOS", NS_COMPAT_V1)
        .ok_or("Missing required element: compatibility/application/supportedOS")?;
    if attr(&os, "Id").as_deref() != Some(WIN10_11) {
        return Err("supportedOS@Id must be the Windows 10/11 GUID".into());
    }
    let max = find_tag("maxversiontested", NS_COMPAT_V1)
        .ok_or("Missing required element: compatibility/application/maxversiontested")?;
    if !quad.is_match(&attr(&max, "Id").unwrap_or_default()) {
        return Err("maxversiontested@Id must match 'A.B.C.D'".into());
    }
    let cc = Regex::new(r"<assemblyIdentity[^>]*>")
        .unwrap()
        .find_iter(xml)
        .map(|m| m.as_str().to_string())
        .find(|b| attr(b, "name").unwrap_or_default().contains("Common-Controls"))
        .ok_or("Missing dependency assemblyIdentity for Microsoft.Windows.Common-Controls")?;
    if attr(&cc, "name").as_deref() != Some("Microsoft.Windows.Common-Controls") {
        return Err("dependency assemblyIdentity@name must be 'Microsoft.Windows.Common-Controls'".into());
    }
    if attr(&cc, "version").as_deref() != Some("6.0.0.0") {
        return Err("dependency assemblyIdentity@version must be '6.0.0.0'".into());
    }
    if attr(&cc, "publicKeyToken").as_deref() != Some(CC_TOKEN) {
        return Err("dependency assemblyIdentity@publicKeyToken must match Microsoft Common-Controls token".into());
    }
    if !text("dpiAware", NS_WIN_2005).is_some_and(|t| ["true", "true/pm"].contains(&t.to_lowercase().as_str())) {
        return Err("dpiAware text must be 'true' or 'true/pm'".into());
    }
    if text("dpiAwareness", NS_WIN_2016).as_deref() != Some("PerMonitorV2") {
        return Err("dpiAwareness text must be 'PerMonitorV2'".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_manifest_is_valid() {
        let xml = read(util::root().join("app/manifest.xml")).unwrap();
        assert_eq!(check_manifest(&xml), Ok(()));
        assert!(check_manifest(&xml.replace("PerMonitorV2", "System")).is_err());
    }

    #[test]
    fn tiers_name_real_steps() {
        let names: Vec<&str> = steps().iter().map(|s| s.name).collect();
        for (t, s) in TIERS {
            for n in *s {
                assert!(names.contains(n), "tier {t} names unknown step {n}");
            }
        }
    }
}
