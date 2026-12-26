#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026–2027 NeuroSkill.com
#
# cli.sh — the project's commands in one place (run, test, release, package,
# sync, clean). Runs from any working directory.
#
#   scripts/cli.sh                 list the commands
#   scripts/cli.sh help release    only the lines matching "release"
#   scripts/cli.sh release stable  run one
#
# Words may also be joined with ':' (`sync:i18n` = `sync i18n`).
{
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

usage() {
  local filter="${1:-}"
  local b="" d="" r=""
  if [ -t 1 ]; then b=$'\033[1m' d=$'\033[2m' r=$'\033[0m'; fi
  local section="" printed=0
  while IFS= read -r line; do
    if [ -z "$line" ]; then continue; fi
    if [ "${line:0:1}" = "#" ]; then
      section="${line:2}"
      continue
    fi
    if [ -n "$filter" ] && ! grep -qi -- "$filter" <<<"$section $line"; then continue; fi
    if [ -n "$section" ]; then
      printf '\n%s%s%s\n' "$b" "$section" "$r"
      section=""
    fi
    printf '  %-26s %s%s%s\n' "${line%%|*}" "$d" "${line#*|}" "$r"
    printed=1
  done <<'EOF'
# Getting started
setup [--yes]|Install the platform build dependencies and the git hooks
setup build-cache|Install kache (or sccache) and mold to speed up Rust builds
pull|git pull and update submodules
# Run the app
dev|Run the app (debug build, the daemon inside)
dev app|Run the dev app with an isolated HOME (scripts/dev-app.sh)
stop|Stop every running skill-daemon
neuroloop|Build and run the NeuroLoop coding agent (needs npm in neuroloop/)
health|Inspect ~/.skill: sessions, history, search indices, data integrity
# Tests and checks
test [tier|steps…]|The fast check tier; `test full`, `test push`, `test --list`
test llm|LLM end-to-end through a real daemon (the real rlx canary)
test device-health|Device health notice scenarios
check cross|Type-check the Windows daemon and app via cargo-xwin (~4.5 min)
verify rpm|Build and verify the RPM in Docker
# Release
release status|VERSION, its tag, the release.yml build and the GitHub release
release rc|Cut the next RC: bump, commit, push branch + tag
release stable|Cut the stable version: bump, commit, push branch + tag
release --help|Release flags: --dry-run --check --cross-check --force --yes
changes new <name>|Add a changelog fragment [--category <Category>]
changes fix|Validate and fix changelog fragments in changes/unreleased
bump|Lower level: write VERSION + Cargo version, compile changelog, commit
tag|Lower level: tag HEAD as v<VERSION> and push the tag
ci dry-run|Dry-run the CI release steps locally
# Build and package
build|Build the app + skill-tty, release (compile-product)
dist mac|Build, assemble the .app and create the DMG
dist win|Build and create the Windows NSIS installer
dist linux|Package the Linux distribution
dist linux-system|Package the Linux system bundles
brew cask|Generate the Homebrew cask
# Git, across every submodule
git [-n] <git args...>|Run in each submodule (deepest first), scripts/cli.repos, then here; -n prints only
git add -A|Stage everything, everywhere
git commit -am "..."|Commit each repo with changes; copies (neuroloop/skills) follow skills first
git push|Push each repo, submodules before the repos that point at them
# rlx source
rlx [local|deployed|bump]|Show or switch where rlx builds from (scripts/rlx)
# Sync generated files
sync i18n [--fix]|Report (or fill in) missing translation keys
sync llm-catalog|Rewrite the LLM catalog
sync hf-downloads|Refresh the cached Hugging Face download counts
sync readme|Sync the supported-devices list in the README
# Misc
bench screenshot|Screenshot image-encode benchmark
copy neutts-samples|Copy the NeuTTS voice samples
icons <image>|Regenerate every app icon in app/icons/ from one image
clean|clean deps + clean rust
clean deps|Remove node_modules and gitignored JS / Xcode build artifacts
clean rust|Remove the Rust target directory
clean rust-debug|Shrink target/debug to the current build only [--dry-run|--rebuild]
EOF
  if [ "$printed" = 0 ]; then
    echo "No commands match \"$filter\". Run scripts/cli.sh help for the full list." >&2
    return 1
  fi
  if [ -z "$filter" ]; then printf '\n%sUsage:%s scripts/cli.sh <command> [args]\n' "$b" "$r"; fi
}

unknown() {
  echo "cli.sh: unknown command: $*" >&2
  echo "Run scripts/cli.sh help for the list." >&2
  exit 2
}

hooks() { git config core.hooksPath .githooks 2>/dev/null || true; }

# The project's commands are Rust: xtask/, run as `cargo xtask <command>`.
xtask() { exec cargo xtask "$@"; }

# xtask built and copied out of target/, for the commands that delete target/.
XTASK=""
xtask_copy() {
  cargo build --quiet --locked --manifest-path xtask/Cargo.toml --target-dir target/xtask || return 1
  XTASK="$(mktemp -d)/xtask"
  cp "$ROOT/target/xtask/debug/xtask$([ "${OS:-}" = Windows_NT ] && echo .exe)" "$XTASK"
}

submodules() { git submodule status --recursive 2>/dev/null | awk '{print $2}'; }

repo_url() { git -C "$1" remote get-url origin 2>/dev/null | sed -E 's#\.git$##; s#/$##'; }

# The shallowest other checkout of the same repository (neuroloop/skills → skills),
# or nothing. That copy is where edits are made; the deeper one follows it.
primary_of() {
  local dir="$1" url other best="" best_depth depth
  url="$(repo_url "$dir")"
  [ -n "$url" ] || return 0
  best_depth="$(awk -F/ '{print NF}' <<<"$dir")"
  while IFS= read -r other; do
    [ "$other" != "$dir" ] && [ "$(repo_url "$other")" = "$url" ] || continue
    depth="$(awk -F/ '{print NF}' <<<"$other")"
    if [ "$depth" -lt "$best_depth" ]; then best="$other" best_depth="$depth"; fi
  done < <(submodules)
  echo "$best"
}

# Submodule paths, deepest first, then "." — a submodule's commit (and push)
# must exist before the repo that points at it records the new pointer. A copy
# of another checkout goes right after that checkout, so it can follow it.
repos() {
  local dir primary seen=" "
  while IFS= read -r dir; do
    primary="$(primary_of "$dir")"
    if [ -n "$primary" ] && [[ "$seen" != *" $primary "* ]]; then
      echo "$primary"
      seen+="$primary "
    fi
    if [[ "$seen" != *" $dir "* ]]; then
      echo "$dir"
      seen+="$dir "
    fi
  done < <(submodules | awk -F/ '{print NF"\t"$0}' | sort -rn -s -k1,1 | cut -f2-)
  extra_repos
  echo "."
}

# Repositories beside this one that are not its submodules (scripts/cli.repos:
# one path per line, relative to the repo; # starts a comment).
extra_repos() {
  local list="$ROOT/scripts/cli.repos" line
  [ -f "$list" ] || return 0
  while IFS= read -r line || [ -n "$line" ]; do
    line="${line%%#*}"
    line="$(printf '%s' "$line" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//')"
    [ -n "$line" ] || continue
    if git -C "$line" rev-parse --git-dir >/dev/null 2>&1; then
      echo "$line"
    else
      echo "   (skipped $line: not a git repository)" >&2
    fi
  done < "$list"
}

# Fast-forward a copy (neuroloop/skills) to its primary checkout's HEAD, so the
# repo above it records the commit just made there. Only ever a fast-forward.
follow_primary() {
  local dir="$1" primary="$2" want have
  want="$(git -C "$primary" rev-parse HEAD)"
  have="$(git -C "$dir" rev-parse HEAD)"
  [ "$want" = "$have" ] && return 0
  git -C "$dir" fetch -q "$ROOT/$primary" HEAD || return 1
  if ! git -C "$dir" merge-base --is-ancestor "$have" FETCH_HEAD; then
    echo "   has commits $primary does not; not following it" >&2
    return 0
  fi
  attach_branch "$dir" || return 1
  git -C "$dir" merge -q --ff-only FETCH_HEAD || return 1
  echo "   (fast-forwarded to $primary, $(git -C "$dir" rev-parse --short HEAD))"
}

# A detached HEAD (how `git submodule update` leaves a checkout) cannot take a
# commit that survives or be pushed. Move onto the default branch when that
# branch is at the same commit, so nothing is lost; otherwise give up.
attach_branch() {
  local dir="$1" branch head
  [ -n "$(git -C "$dir" branch --show-current)" ] && return 0
  branch="$(git -C "$dir" rev-parse --abbrev-ref origin/HEAD 2>/dev/null)"
  branch="${branch#origin/}"
  [ -n "$branch" ] && [ "$branch" != "HEAD" ] || branch=main
  head="$(git -C "$dir" rev-parse HEAD)"
  if git -C "$dir" rev-parse -q --verify "refs/heads/$branch" >/dev/null; then
    [ "$(git -C "$dir" rev-parse "refs/heads/$branch")" = "$head" ] || {
      echo "   detached HEAD, and $branch is at a different commit: check it out by hand" >&2
      return 1
    }
    git -C "$dir" switch -q "$branch"
  elif [ "$(git -C "$dir" rev-parse -q --verify "origin/$branch" 2>/dev/null)" = "$head" ]; then
    git -C "$dir" switch -q -c "$branch" --track "origin/$branch"
  else
    echo "   detached HEAD, not at origin/$branch: check out a branch by hand" >&2
    return 1
  fi
  echo "   (detached HEAD → $branch)"
}

# Is there anything for `git commit <args>` to commit here?
has_commit_work() {
  local dir="$1" all=0 a
  shift
  for a in "$@"; do
    case "$a" in
      --all | --amend) all=1 ;;
      --*) ;;
      -*a*) all=1 ;;
    esac
  done
  ! git -C "$dir" diff --cached --quiet && return 0
  [ "$all" = 1 ] && ! git -C "$dir" diff --quiet && return 0
  return 1
}

git_all() {
  local dry=0
  if [ "${1:-}" = "-n" ]; then dry=1; shift; fi
  [ $# -gt 0 ] || { echo "usage: scripts/cli.sh git [-n] <git args…>" >&2; exit 2; }
  local sub="$1" dir primary failed=() skipped=0
  while IFS= read -r dir; do
    if [ "$dir" = "." ]; then echo "== (skill)"; else echo "== $dir"; fi
    primary=""
    [ "$dir" = "." ] || primary="$(primary_of "$dir")"
    if [ "$dry" = 1 ]; then
      if [ "$sub" = commit ] && [ -n "$primary" ]; then echo "   (follow $primary)"; fi
      printf '   git'; printf ' %q' "$@"; echo
      continue
    fi
    case "$sub" in
      commit)
        if [ -n "$primary" ]; then
          follow_primary "$dir" "$primary" || { failed+=("$dir"); continue; }
        fi
        if ! has_commit_work "$dir" "${@:2}"; then
          echo "   nothing to commit"; skipped=$((skipped + 1)); continue
        fi
        attach_branch "$dir" || { failed+=("$dir"); continue; } ;;
      push)
        attach_branch "$dir" || { failed+=("$dir"); continue; } ;;
    esac
    (cd "$dir" && git "$@") || failed+=("$dir")
  done < <(repos)
  if [ ${#failed[@]} -gt 0 ]; then
    echo "failed in: ${failed[*]}" >&2
    exit 1
  fi
  [ "$skipped" -gt 0 ] && echo "($skipped with nothing to commit)"
  return 0
}

# `sync:i18n` → `sync i18n`; `clean:rust:debug` → `clean rust-debug`.
if [ $# -gt 0 ] && [[ "$1" == *:* ]]; then
  first="${1%%:*}" rest="${1#*:}"
  shift
  set -- "$first" "${rest//:/-}" "$@"
fi

cmd="${1:-help}"
[ $# -gt 0 ] && shift
sub="${1:-}"

case "$cmd" in
  help | -h | --help) usage "$@" ;;

  setup)
    case "$sub" in
      build-cache) shift; exec bash scripts/setup-build-cache.sh "$@" ;;
      *) hooks; exec bash scripts/setup-dev.sh "$@" ;;
    esac ;;
  hooks) hooks ;;
  pull) git pull && git submodule update --init --recursive ;;

  dev)
    case "$sub" in
      app) shift; exec bash scripts/dev-app.sh "$@" ;;
      *) cargo xtask rust-version; exec cargo run -p skill-app "$@" ;;
    esac ;;
  stop) xtask stop "$@" ;;
  neuroloop) cd neuroloop && npm run build && exec node dist/neuroloop.js "$@" ;;
  health) xtask health "$@" ;;

  test)
    case "$sub" in
      llm | llm-daemon-e2e) shift; exec python3 scripts/llm-daemon-e2e/run_one.py "$@" ;;
      device-health) shift; exec python3 scripts/device-health-scenarios.py "$@" ;;
      *) xtask check "$@" ;;
    esac ;;
  check)
    case "$sub" in
      cross) shift; xtask cross "$@" ;;
      *) unknown check "$@" ;;
    esac ;;
  verify)
    case "$sub" in
      rpm) shift; exec bash scripts/verify-rpm-docker.sh "$@" ;;
      *) unknown verify "$@" ;;
    esac ;;

  release) xtask release "$@" ;;
  bump) xtask bump "$@" ;;
  tag) xtask tag "$@" ;;
  changes)
    case "$sub" in
      new) shift; xtask changes new "$@" ;;
      fix) shift; xtask changes fix "$@" ;;
      *) unknown changes "$@" ;;
    esac ;;
  ci)
    case "$sub" in
      dry-run) shift; xtask ci dry-run-release "$@" ;;
      *) unknown ci "$@" ;;
    esac ;;

  build) xtask build "$@" ;;
  dist)
    [ $# -gt 0 ] && shift
    case "$sub" in
      mac)
        cargo xtask build "$@"
        bash scripts/assemble-macos-app.sh
        exec bash scripts/create-macos-dmg.sh ;;
      win)
        cargo xtask build --target x86_64-pc-windows-msvc "$@"
        # Same extras as release-windows.yml (install-openblas-windows.ps1 and
        # ensure-vcredist.ps1 set these); assemble fails if one is missing.
        cargo xtask assemble --target x86_64-pc-windows-msvc --version "$(head -n1 VERSION)" \
          ${OPENBLAS_DLL:+--extra "$OPENBLAS_DLL"} ${CRT_REDIST_DIR:+--extra-dir "$CRT_REDIST_DIR"}
        exec powershell -ExecutionPolicy Bypass -File scripts/create-windows-nsis.ps1 ;;
      linux) exec bash scripts/package-linux-dist.sh "$@" ;;
      linux-system) exec bash scripts/package-linux-system-bundles.sh "$@" ;;
      *) unknown dist "$sub" ;;
    esac ;;
  brew)
    case "$sub" in
      cask | cask-generate) shift; exec bash scripts/generate-homebrew-cask.sh "$@" ;;
      *) unknown brew "$@" ;;
    esac ;;

  git) git_all "$@" ;;
  rlx) exec bash scripts/rlx "$@" ;;

  sync)
    [ $# -gt 0 ] && shift
    case "$sub" in
      i18n) xtask i18n "$@" ;;
      i18n-fix) xtask i18n --fix "$@" ;;
      llm-catalog | llm) xtask sync llm-catalog --write "$@" ;;
      hf-downloads | hf) xtask sync hf-downloads --write "$@" ;;
      readme | readme-supported) xtask sync readme "$@" ;;
      *) unknown sync "$sub" ;;
    esac ;;

  bench)
    case "$sub" in
      screenshot) shift; exec cargo run --release -p skill-screenshots --bin image_encode_bench "$@" ;;
      *) unknown bench "$@" ;;
    esac ;;
  icons) shift; xtask icons "$@" ;;
  copy)
    case "$sub" in
      neutts-samples) shift; exec bash scripts/copy-neutts-samples.sh "$@" ;;
      *) unknown copy "$@" ;;
    esac ;;
  clean)
    [ $# -gt 0 ] && shift
    case "$sub" in
      # Run from a copy: clean rust deletes the target/ the binary lives in.
      "") xtask_copy && "$XTASK" clean deps && exec "$XTASK" clean rust ;;
      deps) xtask clean deps "$@" ;;
      rust) xtask_copy && exec "$XTASK" clean rust "$@" ;;
      rust-debug) xtask_copy && exec "$XTASK" clean rust-debug "$@" ;;
      *) unknown clean "$sub" ;;
    esac ;;

  *) unknown "$cmd" "$@" ;;
esac
exit
}
