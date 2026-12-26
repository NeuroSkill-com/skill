#!/usr/bin/env bash
# Resolve Rust target triples and aliases for shell scripts (the same table as
# xtask/src/build.rs, which the product builds use).
#
# Usage (source from another script):
#   source "$(dirname "$0")/lib/resolve-target-triple.sh"
#   TARGET="$(resolve_target_triple "${1:-aarch64-apple-darwin}")"
#   apply_target_profile_env "${1:-aarch64-apple-darwin}"
#
# MacBook Neo (A18 Pro, 8 GB) uses the M-series triple; its aliases also set
# SKILL_MAC_PROFILE=neo. Unknown inputs pass through unchanged.

# Prints "<triple> <profile>".
_resolve_target() {
  local input
  input="$(printf '%s' "${1:-aarch64-apple-darwin}" | tr '[:upper:]' '[:lower:]' | tr -d '[:space:]')"
  case "$input" in
    mac-neo | aarch64-apple-darwin-neo | apple-a18) echo "aarch64-apple-darwin neo" ;;
    mac-arm64 | macos-arm64) echo "aarch64-apple-darwin default" ;;
    *) echo "${input} default" ;;
  esac
}

resolve_target_triple() {
  local r
  r="$(_resolve_target "${1:-aarch64-apple-darwin}")"
  echo "${r% *}"
}

resolve_target_profile() {
  local r
  r="$(_resolve_target "${1:-aarch64-apple-darwin}")"
  echo "${r#* }"
}

apply_target_profile_env() {
  local profile
  profile="$(resolve_target_profile "${1:-aarch64-apple-darwin}")"
  if [[ -n "$profile" && "$profile" != "default" ]]; then
    export SKILL_MAC_PROFILE="$profile"
  fi
}
