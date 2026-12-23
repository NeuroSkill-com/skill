# Linux (Ubuntu) Build Prerequisites

> ⚠️ **Work in progress — not ready for production.**
> Linux support is experimental. Builds may be unstable, features may be
> missing or broken, and no Linux releases are published yet.

This guide lists what you should install **before** running a build on Ubuntu.

If you are starting from the main docs, see the Linux prerequisite callout in
the Development section of [`README.md`](README.md).

## Supported Ubuntu versions

- Ubuntu 24.04 LTS (noble)
- Ubuntu 22.04 LTS (jammy)
- Ubuntu 20.04 LTS (focal)

Raspberry Pi (aarch64): see [`RASPBERRY_PI.md`](RASPBERRY_PI.md) for supported
boards and OS versions, the CPU-only inference policy, and build tips.

## 1) Base build toolchain

```bash
sudo apt update
sudo apt install -y \
  build-essential \
  curl \
  wget \
  file \
  pkg-config \
  libssl-dev \
  libopenblas-dev \
  clang \
  cmake \
  git \
  libtool
```

> `libopenblas-dev` is required by the CPU backend (`rlx-cpu`) on Linux — it
> links `-lopenblas` for BLAS/linalg. Without it the build compiles fine but
> fails at the final link with `cannot find -lopenblas` (x86_64 and aarch64
> alike; on aarch64/Raspberry Pi it also gates the linalg fallback).

## 2) Node.js (LTS) + npm

Install from [https://nodejs.org](https://nodejs.org) (LTS recommended), then verify:

```bash
node -v
npm -v
```

## 3) Rust toolchain

Install Rust with rustup:

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"
rustup default stable
```

Verify:

```bash
rustc -V
cargo -V
```

## 4) Window, tray and audio libraries

The app draws with wgpu (Vulkan or GL) through winit (X11 or Wayland); its
tray icon runs on GTK with an appindicator; shortcuts and the clipboard use
X11:

```bash
sudo apt install -y \
  libgtk-3-dev \
  libayatana-appindicator3-dev \
  libxkbcommon-dev \
  libwayland-dev \
  libxdo-dev \
  libasound2-dev
```

At run time the tray needs `libayatana-appindicator3-1` (or the older
`libappindicator3-1`); without it the app runs without a tray icon, and
closing the window quits it.

## 5) Bluetooth / device communication deps

NeuroSkill uses BLE on Linux (BlueZ stack):

```bash
sudo apt install -y \
  bluez \
  libbluetooth-dev \
  dbus
```

## 6) GPU backends (LLM)

Product Linux builds compile **both** CUDA and wgpu (`--features linux`).
No CUDA toolkit is required on the build machine (rlx-cuda / cudarc
dynamic-loading).

**At runtime:** CUDA when an NVIDIA driver is present, otherwise **wgpu**,
otherwise CPU. That fallback is automatic — not a separate build flavor.
On a Raspberry Pi, `auto` means CPU; see [`RASPBERRY_PI.md`](RASPBERRY_PI.md).

No Vulkan SDK is needed to build: wgpu loads the system Vulkan loader
(`libvulkan1`, shipped with Mesa / the GPU driver) at run time.

## 7) Optional local tooling

Useful for diagnostics in this repo:

```bash
# DuckDB CLI — see https://duckdb.org/docs/installation
curl https://install.duckdb.org | sh
```

(`scripts/verify_day_store.sh` uses the `duckdb` CLI. Quit NeuroSkill first: DuckDB allows one writer per database.)

## 8) Build after prerequisites are installed

From the repo root:

```bash
npm install

# The app (the daemon inside) + skill-tty, release
scripts/cli.sh build

# Portable tarball: NeuroSkill/ with neuroskill, resources/, skill-tty
scripts/cli.sh dist linux --target x86_64-unknown-linux-gnu --skip-build

# .deb + .rpm with system tools (dpkg-deb + rpmbuild), reusing the build
scripts/cli.sh dist linux-system --target x86_64-unknown-linux-gnu --skip-build
```

Notes:

- `.deb`/`.rpm` install to `/opt/neuroskill`, launched by `/usr/bin/neuroskill`.
- The portable tarball is also the update the app downloads: unpacked in a
  folder the user can write, the app updates itself; installed from a
  package, updates come from the package.

## Runtime warning troubleshooting

### `pkg-config has not been configured to support cross-compilation`

Building for another architecture than the host's (say x86_64 on an ARM
host) needs a full sysroot and cross `pkg-config` for the GTK crates the tray
uses (`PKG_CONFIG_SYSROOT_DIR`, `PKG_CONFIG_PATH`, …). Build on a host of the
target's architecture (CI does), or set those up first.

### `libEGL warning: egl: failed to create dri2 screen`

These warnings usually come from Mesa probing GPU backends. On some
Linux setups (remote sessions, mixed Wayland/X11 stacks, unsupported drivers)
the probe fails before falling back.

If the app otherwise works, this warning is typically non-fatal.

To force a software-rendering fallback in dev:

```bash
LIBGL_ALWAYS_SOFTWARE=1 scripts/cli.sh dev
```

### `Failed to load ayatana-appindicator3 or appindicator3 dynamic library`

Install the tray runtime dependency and retry:

```bash
sudo apt install -y libayatana-appindicator3-1
# fallback package on some Ubuntu images:
# sudo apt install -y libappindicator3-1
scripts/cli.sh dev
```

### `[input-monitor] xprintidle not found`

Install `xprintidle` on X11 sessions:

```bash
sudo apt install xprintidle
```

On Wayland sessions, `xprintidle` does not work (X11-only), so idle
keyboard/mouse tracking is unavailable.
