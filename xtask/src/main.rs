// SPDX-License-Identifier: GPL-3.0-only
//! `cargo xtask <command>` — the project's build, check, release, packaging and
//! sync commands. `scripts/cli.sh` is the friendlier front end; CI and the git
//! hooks call this directly. Every command runs from the repository root.

mod assemble;
mod build;
mod changelog;
mod check;
mod ci;
mod i18n;
mod misc;
mod release;
mod sync;
mod util;
mod version;

use anyhow::Result;

const HELP: &str = "\
Usage: cargo xtask <command> [args]

  check [tier|step…]       The check list (tiers: commit fast push full frontend; --list)
  ci <command>             CI steps (resolve-version, publish-release, …; `ci --help`)
  build [--target T] …     Compile the product: app + tty (+ daemon) with the OS umbrella
  assemble --target T …    Portable app folder + archive (Windows / Linux)
  release rc|stable|status Cut a release / show where one stands
  bump [version] …         Write VERSION + Cargo version, compile the changelog, commit
  tag                      Tag HEAD as v<VERSION> and push it
  changes new|check|fix|compile|rebuild|rc-notes
                           Changelog fragments
  i18n [--check|--fix]     Missing translation keys
  i18n-locales             No locale ships untranslated fallbacks
  sync readme|llm-catalog|hf-downloads [--check|--write]
  cross [--only daemon|app]  Type-check the Windows build via cargo-xwin
  manifest [path]          Validate app/manifest.xml
  rust-version [--verbose] The toolchain is new enough
  test-targets             Every integration-test file is compiled
  target resolve|profile|detect [input]
  stop                     Stop every running skill-daemon
  health                   Inspect ~/.skill
  icons <image>            Regenerate app/icons/ from one image
  clean deps|rust|rust-debug";

fn main() {
    // Exit quietly when stdout closes early (`cargo xtask check --list | head`),
    // as a shell tool does, instead of panicking on the broken pipe.
    #[cfg(unix)]
    {
        extern "C" {
            fn signal(sig: i32, handler: usize) -> usize;
        }
        // SAFETY: restores SIGPIPE's default disposition before any thread starts.
        unsafe {
            signal(13, 0);
        }
    }
    if let Err(e) = std::env::set_current_dir(util::root()) {
        eprintln!("xtask: cannot enter the repository root: {e}");
        std::process::exit(1);
    }
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let command = if args.is_empty() {
        String::from("help")
    } else {
        args.remove(0)
    };
    match dispatch(&command, args) {
        Ok(()) => {}
        Err(e) => {
            let code = match e.downcast_ref::<util::Exit>() {
                Some(util::Exit(c)) => *c,
                None => {
                    eprintln!("{}xtask {command}: {e:#}{}", util::RED, util::RESET);
                    1
                }
            };
            std::process::exit(code);
        }
    }
}

fn sub(args: &mut Vec<String>) -> String {
    if args.is_empty() {
        String::new()
    } else {
        args.remove(0)
    }
}

fn dispatch(command: &str, mut args: Vec<String>) -> Result<()> {
    match command {
        "help" | "-h" | "--help" => {
            println!("{HELP}");
            Ok(())
        }
        "check" => check::main(args),
        "ci" => ci::main(args),
        "build" | "compile-product" => build::main(args),
        "assemble" => assemble::main(args),
        "release" => release::release(args),
        "bump" => release::bump(args),
        "tag" => release::tag(args),
        "changes" => match sub(&mut args).as_str() {
            "new" => changelog::cmd_new(args),
            "check" => changelog::cmd_check(args),
            "fix" => changelog::cmd_check([vec!["--fix".to_string()], args].concat()),
            "compile" => changelog::cmd_compile(args),
            "rc-notes" => changelog::stable_fragment_from_rc_notes(&sub(&mut args)).map(|t| print!("{t}")),
            "rebuild" => changelog::rebuild().map(|n| println!("[changelog] CHANGELOG.md rebuilt from {n} releases")),
            other => unknown(&format!("changes {other}")),
        },
        "i18n" => i18n::sync(args),
        "i18n-locales" => i18n::check_locales(),
        "sync" => match sub(&mut args).as_str() {
            "readme" => sync::readme(args),
            "llm-catalog" => sync::llm_catalog(args),
            "hf-downloads" => sync::hf_downloads(args),
            other => unknown(&format!("sync {other}")),
        },
        "cross" => check::cross(args),
        "manifest" => check::windows_manifest(args),
        "rust-version" => check::rust_version(args),
        "test-targets" => check::test_targets(),
        "target" => build::target_cmd(args),
        "stop" => misc::stop(args),
        "health" => misc::health(args),
        "icons" => misc::icons(args),
        "clean" => match sub(&mut args).as_str() {
            "deps" => misc::clean_deps(args),
            "rust" => misc::clean_rust(args),
            "rust-debug" => misc::slim_target(args),
            other => unknown(&format!("clean {other}")),
        },
        other => unknown(other),
    }
}

fn unknown(what: &str) -> Result<()> {
    eprintln!("xtask: unknown command: {what}\n\n{HELP}");
    Err(util::exit(2))
}
