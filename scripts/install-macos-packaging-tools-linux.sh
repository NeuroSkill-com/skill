#!/usr/bin/env bash
# ── Tools for scripts/package-macos-linux.sh, on Ubuntu/Debian ─────────────
#
#   bash scripts/install-macos-packaging-tools-linux.sh [PREFIX]
#
# Installs into PREFIX (default /opt/macpkg) and prints the PATH entries to
# add: rcodesign (checksum-verified release binary), hfsplus + dmg (Mozilla's
# libdmg-hfsplus, pinned commit), a Python venv with Pillow / ds_store /
# mac_alias. mkfs.hfsplus comes from the `hfsprogs` package (Ubuntu universe;
# not in Debian bookworm). PREFIX is self-contained, so CI can cache it.

set -euo pipefail

PREFIX="${1:-/opt/macpkg}"
RCODESIGN_VERSION=0.29.0
declare -A RCODESIGN_SHA256=(
  [x86_64]=dbe85cedd8ee4217b64e9a0e4c2aef92ab8bcaaa41f20bde99781ff02e600002
  [aarch64]=4af92c87ddf52f5f2d1258a3b4e56c7dcb8f1b2468df744976c5f139e031961f
)
LIBDMG_COMMIT=fa1f1561cad074f5bd75811d3914a4d6191679e1
PY_PACKAGES=(Pillow==13.0.0 ds_store==1.3.4 mac_alias==2.2.4)

SUDO=""
[[ "$(id -u)" != "0" ]] && SUDO="sudo"
$SUDO apt-get update -qq -o Acquire::Retries=5
$SUDO apt-get install -y -qq --no-install-recommends \
  ca-certificates curl git cmake make g++ zlib1g-dev libbz2-dev libssl-dev \
  hfsprogs python3 python3-venv fonts-dejavu-core >/dev/null

mkdir -p "$PREFIX/bin"

if [[ ! -x "$PREFIX/bin/rcodesign" ]] || ! "$PREFIX/bin/rcodesign" --version | grep -q "$RCODESIGN_VERSION"; then
  arch="$(uname -m)"
  name="apple-codesign-${RCODESIGN_VERSION}-${arch}-unknown-linux-musl"
  tmp="$(mktemp -d)"
  curl -fsSL -o "$tmp/r.tgz" \
    "https://github.com/indygreg/apple-platform-rs/releases/download/apple-codesign%2F${RCODESIGN_VERSION}/${name}.tar.gz"
  echo "${RCODESIGN_SHA256[$arch]}  $tmp/r.tgz" | sha256sum -c - >/dev/null
  tar xzf "$tmp/r.tgz" -C "$tmp"
  install "$tmp/$name/rcodesign" "$PREFIX/bin/"
  rm -rf "$tmp"
fi

if [[ ! -x "$PREFIX/bin/hfsplus" || ! -x "$PREFIX/bin/dmg" ]]; then
  src="$(mktemp -d)"
  git -C "$src" init -q
  git -C "$src" fetch -q --depth 1 https://github.com/mozilla/libdmg-hfsplus "$LIBDMG_COMMIT"
  git -C "$src" checkout -q FETCH_HEAD
  cmake -S "$src" -B "$src/build" -DCMAKE_BUILD_TYPE=Release >/dev/null
  cmake --build "$src/build" -j"$(nproc)" >/dev/null
  install "$src/build/dmg/dmg" "$src/build/hfs/hfsplus" "$PREFIX/bin/"
  rm -rf "$src"
fi

if [[ ! -x "$PREFIX/venv/bin/python" ]]; then
  python3 -m venv "$PREFIX/venv"
fi
"$PREFIX/venv/bin/pip" install --quiet --disable-pip-version-check "${PY_PACKAGES[@]}"

echo "$PREFIX/bin"
echo "$PREFIX/venv/bin"
