#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
#
# Sets up a Raspberry Pi (Raspberry Pi OS, 64-bit) to build and test skill:
# the build's packages, a Rust toolchain, and — unless --keep-sd-writes —
# fewer writes to the SD card (RAM /tmp, logs in RAM, less swapping), which
# wears out under builds. Run on the Pi as the user who builds (sudo is used
# where needed); scripts/pi/provision.sh runs it from a Mac.
#
#   setup.sh [--packages FILE] [--target-dir DIR] [--keep-sd-writes] [--dry-run]
#
#   --packages FILE   apt packages, one a line (default: beside this script,
#                     else the release list's set)
#   --target-dir DIR  where cargo builds (an external SSD: builds are the
#                     heaviest writer); set as CARGO_TARGET_DIR in ~/.profile
#   --dry-run         say what would be done, change nothing
set -euo pipefail

packages=""
target_dir=""
protect_sd=1
dry=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --packages) packages="$2"; shift 2 ;;
    --target-dir) target_dir="$2"; shift 2 ;;
    --keep-sd-writes) protect_sd=0; shift ;;
    --dry-run) dry=1; shift ;;
    *) echo "usage: setup.sh [--packages FILE] [--target-dir DIR] [--keep-sd-writes] [--dry-run]" >&2; exit 2 ;;
  esac
done

run() {
  if [[ $dry -eq 1 ]]; then echo "would run: $*"; else echo "+ $*"; "$@"; fi
}
# `write FILE` writes stdin to FILE as root (or says it would).
write() {
  local file="$1" body
  body="$(cat)"
  if [[ $dry -eq 1 ]]; then
    echo "would write $file:"; sed 's/^/    /' <<<"$body"
  else
    echo "+ write $file"; sudo tee "$file" >/dev/null <<<"$body"
  fi
}

[[ "$(uname -m)" == "aarch64" ]] || { echo "this is for a 64-bit Raspberry Pi OS (aarch64)" >&2; exit 1; }
here="$(cd "$(dirname "$0")" && pwd)"

# ── Packages ──────────────────────────────────────────────────────────────
if [[ -z "$packages" && -f "$here/linux-apt-packages.txt" ]]; then
  packages="$here/linux-apt-packages.txt"
fi
if [[ -n "$packages" ]]; then
  mapfile -t pkgs < <(grep -vE '^\s*(#|$)' "$packages")
else
  # (the release list's, for a copy of this script on its own)
  pkgs=(libwebkit2gtk-4.1-dev libappindicator3-dev libxdo-dev librsvg2-dev patchelf libssl-dev
        libudev-dev libdbus-1-dev pkg-config libasound2-dev libpipewire-0.3-dev libgbm-dev cmake
        binutils dpkg-dev mold clang protobuf-compiler libopenblas-dev)
fi
pkgs+=(git curl build-essential rsync)
run sudo apt-get update
run sudo apt-get install -y --no-install-recommends "${pkgs[@]}"

# ── Rust ──────────────────────────────────────────────────────────────────
if command -v cargo >/dev/null 2>&1 || [[ -x "$HOME/.cargo/bin/cargo" ]]; then
  echo "rust: already installed"
elif [[ $dry -eq 1 ]]; then
  echo "would install rust (rustup, minimal profile)"
else
  curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
fi

# ── Fewer writes to the SD card ───────────────────────────────────────────
if [[ $protect_sd -eq 1 ]]; then
  # /tmp in RAM (1 GiB at most; what is there is gone at reboot).
  if ! grep -qE '^\S+\s+/tmp\s+tmpfs' /etc/fstab; then
    if [[ $dry -eq 1 ]]; then
      echo "would add to /etc/fstab: tmpfs /tmp tmpfs defaults,noatime,nosuid,size=1G 0 0"
    else
      echo "+ /tmp in RAM (from the next boot)"
      echo "tmpfs /tmp tmpfs defaults,noatime,nosuid,size=1G 0 0" | sudo tee -a /etc/fstab >/dev/null
    fi
  fi
  # The journal in RAM (lost at reboot; the card is not written for logs).
  run sudo mkdir -p /etc/systemd/journald.conf.d
  write /etc/systemd/journald.conf.d/90-skill-volatile.conf <<'CONF'
[Journal]
Storage=volatile
RuntimeMaxUse=64M
CONF
  # Swap only when memory runs out (builds use a lot of it).
  write /etc/sysctl.d/90-skill-swappiness.conf <<'CONF'
vm.swappiness=10
CONF
  run sudo sysctl -p /etc/sysctl.d/90-skill-swappiness.conf
  run sudo systemctl restart systemd-journald
fi

# ── Where builds go ───────────────────────────────────────────────────────
if [[ -n "$target_dir" ]]; then
  run mkdir -p "$target_dir"
  if ! grep -q "CARGO_TARGET_DIR=" "$HOME/.profile" 2>/dev/null; then
    if [[ $dry -eq 1 ]]; then
      echo "would add to ~/.profile: export CARGO_TARGET_DIR=\"$target_dir\""
    else
      echo "export CARGO_TARGET_DIR=\"$target_dir\"" >>"$HOME/.profile"
    fi
  fi
fi

if [[ $dry -eq 1 ]]; then echo "dry run: nothing changed"; else echo "done"; fi
