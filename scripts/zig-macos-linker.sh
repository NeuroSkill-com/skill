#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-only
# Linker for cross-compiling macOS from Linux with cargo-zigbuild
# (`cargo xtask build --zig` sets it as CARGO_TARGET_<apple triple>_LINKER).
#
# rustc passes a `+whole-archive,-bundle` static lib (libduckdb-sys' extension
# autoregister archive) as two arguments: `-Wl,-force_load -Wl,<lib.a>`.
# cargo-zigbuild 0.25 rewrites every `-Wl,<existing file>` to a bare `<file>`
# (meant for the Linux `--whole-archive` pair), which leaves `-force_load`
# taking the NEXT linker flag as its file:
#   error: -dead_strip: unrecognized file extension
# Joining the pair into `-Wl,-force_load,<lib.a>` sidesteps the rewrite; zig
# accepts that form. Everything else passes through to cargo-zigbuild's own
# `zig cc` driver unchanged.
set -eu

triple="${ZIG_MACOS_TARGET:-aarch64-macos-none}"
# The deployment target (.cargo/config.toml forces 14.0) sets the binary's
# minimum macOS (LC_BUILD_VERSION minos); without it zig picks its own default.
if [ -n "${MACOSX_DEPLOYMENT_TARGET:-}" ]; then
  triple="${triple%-macos-none}-macos.${MACOSX_DEPLOYMENT_TARGET}-none"
fi

join_next=""
for arg in "$@"; do
  shift
  if [ -n "$join_next" ]; then
    join_next=""
    case "$arg" in
      -Wl,-*) set -- "$@" "-Wl,-force_load" "$arg" ;;
      -Wl,*) set -- "$@" "-Wl,-force_load,${arg#-Wl,}" ;;
      *) set -- "$@" "-Wl,-force_load" "$arg" ;;
    esac
    continue
  fi
  if [ "$arg" = "-Wl,-force_load" ]; then
    join_next=1
    continue
  fi
  set -- "$@" "$arg"
done
[ -n "$join_next" ] && set -- "$@" "-Wl,-force_load"

exec cargo-zigbuild zig cc -- -g -fno-sanitize=all -target "$triple" "$@"
