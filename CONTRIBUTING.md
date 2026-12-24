# Contributing to NeuroSkill

## Prerequisites

- **Rust** (latest stable) via [rustup](https://rustup.rs/). The project's commands are Rust too: `xtask/`, run as `cargo xtask <command>` (`scripts/cli.sh` is the friendlier front end), so nothing else is needed for them
- **Platform SDKs**: Xcode (macOS), Visual Studio Build Tools + LLVM (Windows), build-essential (Linux)
- **CMake** and **protoc** (`brew install cmake protobuf` on macOS); `scripts/cli.sh setup` checks for both
- **Vulkan SDK** (optional Linux tooling; LLM GPU backends use OS umbrellas `apple` / `linux` / `windows`)

## Quick Start

```bash
# Clone
git clone https://github.com/NeuroSkill-com/skill.git
cd skill

# Install all platform dependencies + JS deps (interactive)
scripts/cli.sh setup

# Ensure Rust is up to date (CI uses latest stable; clippy needs >= 1.95)
rustup update stable

# Default EEG model (Hugging Face CLI: https://huggingface.co/docs/huggingface_hub/guides/cli)
hf download Zyphra/ZUNA

# Run the app (debug build; the daemon runs inside it)
scripts/cli.sh dev

# Or build a release bundle
scripts/cli.sh dist mac    # dist:linux, dist:win
```

`scripts/cli.sh setup` auto-detects your platform and installs everything needed
(protobuf, OpenMP, GNU ar, sccache, etc.).  Pass `--yes` to skip prompts.
`scripts/cli.sh setup build-cache` adds optional build acceleration (see
[Build acceleration](#build-acceleration)). A local [RLX](https://github.com/MIT-RLX/rlx)
checkout is **not** needed; see [RLX](#rlx) if you work on rlx itself.

## Project Structure

```
├── crates/                  # Rust workspace crates
│   ├── skill-app/           # The app: window (threers UI), tray, updater; the daemon inside
│   │   ├── i18n/            # Translations (one folder per language)
│   │   └── help/content/    # Help pages (markdown, per language)
│   ├── skill-daemon/        # The daemon, as a library (and a standalone binary for headless use)
│   ├── skill-daemon-routes/ # Extracted daemon HTTP routes (iroh first; more pending)
│   ├── skill-daemon-state/  # Daemon shared state + DB
│   ├── skill-daemon-common/ # Shared daemon types
│   ├── skill-eeg/           # EEG signal processing
│   ├── skill-exg/           # ExG (multi-modal biosignal) inference
│   ├── skill-gpu/           # GPU FFT / UMAP backends (MLX, CUDA, Vulkan)
│   ├── skill-llm/           # Local LLM inference (RLX runtime)
│   ├── skill-tools/         # LLM function-calling
│   ├── skill-vision/        # Screen content + camera vision
│   ├── skill-screenshots/   # Screenshot capture + encoding
│   ├── skill-history/       # Activity / conversation history
│   ├── skill-skills/        # Pluggable "skill" runtime
│   ├── skill-commands/      # Shell command tracking + categorization
│   ├── skill-tts/           # Text-to-speech (NeuTTS)
│   ├── skill-headless/      # Headless daemon entrypoint
│   ├── skill-iroh/          # P2P sync (iroh)
│   ├── skill-lsl/           # Lab Streaming Layer
│   ├── skill-oura/          # Oura ring integration
│   ├── skill-calendar/      # Calendar/meeting sync
│   ├── skill-location/      # Location context
│   ├── skill-autostart/     # OS-level autostart
│   ├── skill-data/          # Data layer (DuckDB stores, embeddings)
│   ├── skill-db/            # DuckDB instance registry + one-time SQLite import
│   ├── skill-bids/          # BIDS-EEG export over a time range
│   ├── skill-router/        # Request router
│   ├── skill-health/        # Health checks
│   ├── skill-settings/      # Settings store + keychain
│   ├── skill-label-index/   # HNSW semantic label index
│   ├── skill-devices/       # EEG/biosignal device drivers
│   └── skill-constants/     # Shared constants
├── app/                     # Packaging: app.json (name, id, resources, update key), icons, Info.plist, manifest.xml
├── catalogs/                # LLM / EXG model catalogs, HF download counts
├── neuroskill/              # `neuroskill` CLI (TypeScript)
├── neuroloop/               # `neuroloop` CLI (TypeScript)
├── extensions/              # External integrations
│   ├── vscode/              # VS Code / VSCodium / Cursor extension (submodule)
│   ├── browser/             # Browser extension
│   └── widgets/             # macOS WidgetKit extension
├── skills/                  # Pluggable skill definitions (markdown + manifests)
├── xtask/                   # `cargo xtask`: build, check, release, CI steps (Rust; own workspace)
│   └── src/check.rs         # The one list of checks (scripts/cli.sh test, git hooks, CI)
├── scripts/                 # cli.sh (the command list) + bash/PowerShell packaging scripts
│   └── shell-hooks/         # zsh/bash/fish/PowerShell preexec hooks
├── docs/                    # Architecture + coverage docs
├── Casks/                   # Generated Homebrew cask
└── changes/                 # Changelog fragments
```

See `AGENTS.md` for the authoritative crate inventory and architecture rules.

## Development Workflow

### Checks and tests

Every check lives in one list, `xtask/src/check.rs` (`cargo xtask check`).
`scripts/cli.sh test`, both git hooks, `scripts/cli.sh bump --check` and CI's
frontend job all run steps from it, so a check added there is enforced everywhere.

```bash
scripts/cli.sh test                     # fast tier: fmt, ci, clippy, tier-1 Rust tests
scripts/cli.sh test push                # what pre-push runs: everything, scoped to what your push changes
scripts/cli.sh test full                # every check, unscoped (deny, shellcheck, ruff, catalogs, all Rust tests, …)
scripts/cli.sh test shellcheck clippy   # individual steps, in the order given
scripts/cli.sh test full --continue     # don't stop at the first failure
scripts/cli.sh test --list              # every tier and step

scripts/cli.sh test llm-e2e             # opt-in steps need models, builds or hardware:
scripts/cli.sh test mlx-e2e             #   llm-e2e, mlx-e2e, daemon-e2e,
scripts/cli.sh test widgets             #   widgets
```

Steps whose tool is not installed (shellcheck, ruff, pwsh, cargo-deny) are
skipped with a note; CI runs them.

> **Tip:** Install [kache](https://github.com/kunobi-ninja/kache)
> (`brew install kunobi-ninja/kunobi/kache && kache init`) for faster clean rebuilds and
> cache reuse across worktrees. `scripts/cli.sh test` and the build scripts prefer kache, then sccache.

See [docs/TEST-COVERAGE.md](docs/TEST-COVERAGE.md) for a detailed coverage analysis and gaps.

### Git hooks

`scripts/cli.sh setup` points git at `.githooks/` (or run `scripts/cli.sh hooks`):

- **pre-commit** — `scripts/cli.sh test commit`: rlx pin guard, `llm_catalog.json`
  parses, i18n locales (when staged), `cargo fmt` (formats and re-stages staged `.rs`). Seconds.
- **pre-push** — `scripts/cli.sh test push`: changelog fragments, plus fmt /
  shellcheck / ci self-test / deny / clippy / cargo test for what the
  push changes. `PREPUSH_FULL=1 git push` runs the unscoped `full` tier;
  `git push --no-verify` skips it.

### Fixing and formatting

```bash
cargo fmt
scripts/cli.sh sync i18n --fix         # add missing translation keys
scripts/cli.sh sync llm-catalog      # refresh GGUF file lists from the Hub
scripts/cli.sh sync hf-downloads     # crawl Hub download counts (also refreshed weekly by CI)
scripts/cli.sh sync readme
scripts/cli.sh changes fix
```

The matching `--check` modes are all steps of `scripts/cli.sh test full`.

### Faster local `cargo check`

```bash
cargo check $(bash scripts/changed-crates.sh origin/main)   # crates your branch affects
cargo check -p skill --lib                                   # just the app's lib target
```

### Build acceleration

```bash
scripts/cli.sh setup build-cache
```

This offers [kache](https://github.com/kunobi-ninja/kache), the preferred compiler
cache, and falls back to sccache; on Linux it also offers mold. Toggles:
`SKILL_NO_KACHE=1` (use sccache), `SKILL_NO_SCCACHE=1`, `SKILL_NO_MOLD=1`,
`unset LLAMA_PREBUILT_DIR` (force a local llama.cpp build),
`SKILL_DAEMON_SERVICE_AUTOINSTALL=0` (no daemon service auto-install while testing).

### RLX

`rlx*` and `rlx-models*` come from GitHub (`MIT-RLX/rlx`, `MIT-RLX/rlx-models`,
`branch = "main"` in the root `Cargo.toml`), at the exact revisions pinned in the
committed `Cargo.lock`. Local builds, CI and release builds all use those pins.

```bash
scripts/cli.sh rlx                   # which source is active
scripts/cli.sh rlx local          # build against ../rlx + ../rlx-models (sibling checkouts)
scripts/cli.sh rlx deployed       # back to the Cargo.lock pins
scripts/cli.sh rlx bump           # move the pins to the tip of rlx / rlx-models main
```

`local` path-patches every rlx crate through the gitignored
`.cargo/rlx-local.toml` and hides the rewritten `Cargo.lock` from git
(skip-worktree), so the GitHub pins stay committed; the pre-commit hook refuses
a lock that points rlx at a path. With [direnv](https://direnv.net/), `.envrc`
switches to `local` automatically when the siblings exist, unless you chose
`deployed`. Other checkout locations: `rlx.path` / `rlx-models.path` (one line,
absolute path; see `rlx.path.example`) or `RLX_ROOT` / `RLX_MODELS_ROOT`.

**Picking up new rlx in skill** is a deliberate commit: `scripts/cli.sh rlx bump`,
build and test, commit `Cargo.lock`, then `scripts/cli.sh rlx local` to resume.
Until then CI and releases keep building the previous pins.

### Changelog fragments

Every feature or bugfix **must** include a changelog fragment:

1. `scripts/cli.sh changes new <slug> --category <Category>`, or create a `.md` file
   in `changes/unreleased/` (e.g., `feat-my-change.md`)
2. Use the format:
   ```markdown
   ### Features

   - **Short title**: description of the change.
   ```
3. Valid categories: `Features`, `Performance`, `Bugfixes`, `Refactor`, `Build`, `CLI`, `UI`, `LLM`, `Server`, `i18n`, `Docs`, `Dependencies`

A release compiles every fragment in `changes/unreleased/` into
`changes/releases/<version>.md` and `CHANGELOG.md`.

## Releases

```bash
scripts/cli.sh release rc            # next RC:  0.1.3 → 0.1.4-rc.1,  0.1.4-rc.1 → 0.1.4-rc.2
scripts/cli.sh release stable        # stable:   0.1.4-rc.2 → 0.1.4   (no open RC: 0.1.3 → 0.1.4)
scripts/cli.sh release status        # VERSION, its tag, the release build and the GitHub release
```

Run it from `main` (or from a `release/*` branch to patch an older line). A cut:

1. bumps `VERSION` and the Cargo workspace version, compiles the changelog
   fragments (a stable cut after RCs also folds in the RCs' notes) and commits
   `<version>` (`cargo xtask bump`);
2. pushes the branch and the `v<version>` tag (`cargo xtask tag`).

The tag starts `.github/workflows/release.yml`: macOS, Windows and Linux build
and sign in parallel, and a single publish job creates the GitHub release with
every asset, `latest.json` and the LLM catalog **only when all three
succeeded**. A failed platform publishes nothing; re-run the failed job and
publishing follows. There is no release PR and no promotion step: an RC and
its stable version are separate builds of the same source, and the stable one
reports its bare version.

| Flag            | Meaning                                                     |
|-----------------|-------------------------------------------------------------|
| `--dry-run`     | Show what would happen; change nothing.                     |
| `--check`       | Run `scripts/cli.sh test full` before bumping (off by default: CI runs the checks before anything publishes). |
| `--cross-check` | Type-check the Windows build first (`scripts/cli.sh check cross`). |
| `--yes`         | `stable`: skip typing the version to confirm.               |
| `--force`       | Skip bump's "previous version is tagged and pushed" check.  |

`bump` and `tag` still work on their own (`scripts/cli.sh bump 1.2.0-rc.1`,
`scripts/cli.sh tag`) for recovery; `release` re-tags a bump commit whose tag push died.

### Versions and channels

`VERSION` is the source of truth. The only other copy is
`[workspace.package] version` in the root `Cargo.toml`, which `skill-app`,
`skill-daemon` and `skill-tty` inherit (`app/app.json` has none). `scripts/cli.sh
bump` writes both and CI fails if they drift.

| Version      | Published as | Update channel | Manifest URL                                          |
|--------------|--------------|----------------|-------------------------------------------------------|
| `x.y.z-rc.N` | pre-release  | rc             | `…/releases/download/rc-latest/latest.json`           |
| `x.y.z`      | latest       | stable         | `…/releases/latest/download/latest.json`              |

`rc-latest` is a long-lived release whose `latest.json` (and LLM catalog) every
build overwrites, RC or stable, so a stable release overtakes an in-flight RC
for rc users. Users opt in via **Settings → Updates → Receive pre-releases**
(`<app_local_data>/update-channel.txt`, read by the updater at each check).
The same `latest.json` also updates installs from before the native app (the
Tauri builds): the macOS archive is the same `.app.tar.gz`, the Windows entry
the zipped installer.

Update files are signed with `cargo run -p skill-sign -- <file>` (writes
`<file>.sig`), with the release key in `SKILL_SIGNING_PRIVATE_KEY` and its
password in `SKILL_SIGNING_PRIVATE_KEY_PASSWORD`. On CI these come from the
GitHub secrets `TAURI_SIGNING_PRIVATE_KEY` and
`TAURI_SIGNING_PRIVATE_KEY_PASSWORD` (the names are kept as they are).

### Moving parts

| File / workflow                                   | Role                                                          |
|---------------------------------------------------|---------------------------------------------------------------|
| `xtask/src/release.rs` (`release`)                | `rc` / `stable` / `status`: plan the version, bump, push, tag |
| `xtask/src/release.rs` (`bump`)                   | VERSION + Cargo version, changelog, `<version>` commit        |
| `xtask/src/release.rs` (`tag`)                    | `git tag v${VERSION}` + push to every remote                  |
| `.github/workflows/release.yml`                   | Tag → build all platforms → publish once                      |
| `.github/workflows/release-{mac,linux,windows}.yml` | Reusable per-platform build + sign; stage assets, publish nothing |
| `cargo xtask ci stage-release-assets`             | A build job's assets + updater entry → workflow artifact      |
| `cargo xtask ci publish-release`                  | Draft with every asset + `latest.json` + catalog → publish; mirror to `rc-latest` |
| `.github/actions/release-setup`                   | Shared Rust + rust-cache + platform tools                     |
| `.github/actions/xtask`                           | Stable Rust + the xtask binary, cached in `target/xtask`      |
| `cargo xtask build`                               | The app (daemon inside, OS umbrella) → tty → optional daemon  |
| `.github/workflows/homebrew-cask.yml`             | After a release, pins the cask to the latest stable           |

### Builds without a release

```bash
scripts/cli.sh ci dry-run [-- --skip-compile]   # local: frontend + Rust + .app + changelog
gh workflow run "Build - Mac"            # CI: signed build, artifacts kept 14 days
gh workflow run "Build - Linux"
gh workflow run "Build - Windows"        # dry_run (unsigned) by default
```

Label a PR `build` (or run "Preview Build") for preview artifacts of a branch.

## Secrets & Keychain

In **release builds**, API tokens and device credentials are stored in the
system keychain (macOS Keychain, Windows Credential Manager, Linux Secret
Service) and stripped from `settings.json`.

In **debug builds** (`scripts/cli.sh dev` / `cargo run`), the keychain is **skipped
entirely**.  Secrets stay in `settings.json` so they persist across rebuilds.
This avoids macOS prompting for keychain access on every launch — the dev
binary has a different code signature on every build, which triggers a new
authorization dialog each time.

> **No password prompts during development.** If you're seeing keychain
> dialogs, make sure you're running a debug build (`scripts/cli.sh dev`),
> not a release build.

## Architecture Notes

- **One binary, thin UI**: `skill-app` draws the window (threers UI) and runs the
  daemon inside itself. All persistent business logic (EEG, LLM, history,
  embeddings, HTTP API) is in **`skill-daemon`** (a library; also a standalone
  binary for headless use), which the UI talks to over its loopback HTTP API.
- The crates can be tested and used standalone.
- The workspace shares a single `target/` directory (configured in `.cargo/config.toml`).
- EEG processing uses the device's actual sample rate — never hardcode 256 Hz.
- GPU backends (CUDA / Metal / MLX / wgpu / Burn) are feature-gated. Product
  builds use `cargo xtask build` with OS umbrellas `apple` /
  `linux` / `windows`. Linux and Windows compile CUDA **and** wgpu so the
  daemon can fall back at runtime (CUDA → wgpu → CPU) when no NVIDIA driver
  is present. CUDA compiles without a local toolkit (cudarc dynamic-loading).
- See `AGENTS.md` for comprehensive rules on encoding, accent colors, session files,
  multi-device DSP, and crate boundaries.

### Daemon

```bash
# Run the daemon manually (dev)
scripts/cli.sh dev                    # the app, with the daemon inside

# Stop any running daemon
scripts/cli.sh stop                   # pkill -f skill-daemon

# Data health check
scripts/cli.sh health                 # or: SKILL_DIR=/path/to/.skill scripts/cli.sh health
```

On a fresh install (any OS), the installer kills any old daemon, installs the new
binary, and starts it — never leave two daemons running side by side.

## CLI Tools

Two TypeScript CLIs ship alongside the desktop app, as submodules with their own npm setup:

- **`neuroskill`** — query the daemon for activity, brain state, dev loops, terminal
  impact, and install shell hooks / VS Code extensions. Top-level subcommands include
  `activity`, `brain`, `terminal`, and `vscode`.
- **`neuroloop`** — focus loop / pomodoro CLI driven by EEG state.

```bash
npx neuroskill                 # the published neuroskill CLI
scripts/cli.sh neuroloop              # Build + run neuroloop
```

## Extensions

Located under `extensions/`:

- **`extensions/vscode/`** — VS Code / VSCodium / Cursor extension (separate
  repo, included as a git submodule). Tracks 50+ event types and renders the brain
  dashboard in the activity bar. Use `git submodule update --init --recursive` after
  cloning, or run `scripts/cli.sh pull`.
- **`extensions/browser/`** — browser extension.
- **`extensions/widgets/`** — macOS WidgetKit extension (built/tested via the
  `widgets` test suite on macOS).

## Packaging

Local release builds compile with `cargo xtask build`, then package:

```bash
scripts/cli.sh build                          # the app + skill-tty, release, host target
scripts/cli.sh dist mac                       # .app + .dmg
scripts/cli.sh dist win                       # NSIS installer (.exe)
scripts/cli.sh dist linux                     # portable tarball   (-- --target <triple>)
scripts/cli.sh dist linux-system              # .deb + .rpm         (-- --target <triple>)
scripts/cli.sh brew cask             # Homebrew cask (CI does this after a stable release)
```

See [docs/LINUX.md](docs/LINUX.md), [docs/WINDOWS.md](docs/WINDOWS.md) and
[docs/RASPBERRY_PI.md](docs/RASPBERRY_PI.md) for platform details.

### Scripts you run by hand

| Script | What it does |
|---|---|
| `scripts/build-macos.sh [--debug]` | Builds the WidgetKit widgets, then the app, and embeds the widget `.appex` in the bundle |
| `scripts/e2e-neuroskill-daemon.sh` | Starts a fresh daemon with the virtual EEG device and runs every `neuroskill` CLI command against it |
| `scripts/e2e-neuroloop-daemon.sh` | Same for neuroloop → neuroskill → daemon, including labels and LLM calls |
| `scripts/test-skill-tty-linux.sh` | Compile-checks `skill-tty` for Linux in a `rust:bookworm` container |
| `scripts/create-windows-guest.sh [iso] [disk]` | Boots a QEMU Windows guest from an installer ISO for testing the Windows release build |
| `scripts/cli.sh icons <image>` | Regenerates every app icon (PNG, `.ico`, `.icns`) in `app/icons/` from one source image |
| `scripts/git-push-all.sh [-n] "message"` | Commits and pushes one change across the superproject and every submodule (`-n` previews) |
| `scripts/tts-generate-wavs.sh` | Writes TTS samples to `output/tts-validate/`, one engine at a time to limit memory use |
| `scripts/whisper_validate_tts.py` | Transcribes those samples with openai-whisper and scores how much of the text came through |
| `scripts/orpheus-compare-quants.sh` | Runs Orpheus TTS with Whisper validation for each quantization in turn |

## Encoding

- All source files and CI artifacts use **UTF-8 without BOM**.
- No literal non-ASCII in CI scripts — use language escapes instead.
- See `AGENTS.md` § "CI / Shared Artifact Encoding Rule" for details.
