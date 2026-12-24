# Windows Build Instructions

> ⚠️ **Work in progress — not ready for production.**
> Windows support is experimental. Builds may be unstable, features may be
> missing or broken, and no Windows releases are published yet.

## Prerequisites

### 1. Visual Studio Build Tools (MSVC)

Install from https://visualstudio.microsoft.com/downloads/#build-tools-for-visual-studio-2022
and select the **Desktop development with C++** workload.  This provides:

- The MSVC compiler (`cl.exe`) and linker (`link.exe`)
- The static-library archiver (`lib.exe`) — required to merge espeak-ng
  companion libraries into a single `espeak-ng.lib`
- Windows SDK headers required by espeak-ng's CMake build

The build must be invoked from a **Developer PowerShell for VS** (or a terminal
where `vcvarsall.bat` has been sourced) so that `lib.exe` and `cl.exe` are on
`PATH`.

### 2. Rust

Install from https://rustup.rs. Accept the default toolchain (stable,
`x86_64-pc-windows-msvc`).

### 3. LLVM

`llama-cpp-sys` uses `bindgen` to generate Rust↔C bindings at build time.
`bindgen` requires `libclang.dll`, which ships with LLVM.

```powershell
winget install LLVM.LLVM
```

Then tell bindgen where to find it (adjust the path if LLVM installed
elsewhere, e.g. to a non-default drive):

```powershell
[System.Environment]::SetEnvironmentVariable(
    "LIBCLANG_PATH", "C:\Program Files\LLVM\bin", "User")
```

Restart your terminal after setting the variable.

Without this step `cargo build` will fail with:

```
Unable to find libclang: couldn't find any valid shared libraries matching:
['clang.dll', 'libclang.dll']
```

### 4. NSIS (for installer packaging)

Required for `scripts/cli.sh dist win`:

```powershell
winget install NSIS.NSIS
# or
choco install nsis
```

Verify discovery:

```powershell
Get-Command makensis -ErrorAction SilentlyContinue
```

If `makensis` is not on `PATH`, set `NSIS_DIR` to either the NSIS folder or
the full `makensis.exe` path:

```powershell
$env:NSIS_DIR = "C:\Program Files (x86)\NSIS"
# also valid:
$env:NSIS_DIR = "C:\Program Files (x86)\NSIS\makensis.exe"
```

### 5. CMake

Required by llama.cpp **and** espeak-ng's build systems:

```powershell
winget install Kitware.CMake
```

Make sure `cmake` is on your `PATH` (the installer offers this as an option).

### 5b. Python + Pillow (installer branding images)

The standalone NSIS script generates header/welcome images from the app icon.

```powershell
py -m pip install Pillow
```

### 5a. CUDA + wgpu (GPU)

Product Windows builds compile **both** CUDA and wgpu into the daemon
(`--features windows`). No CUDA toolkit is needed on the build machine
(rlx-cuda / cudarc dynamic-loading).

**At runtime:**
1. NVIDIA driver (+ CUDA 12.3+ runtime libs) present → **CUDA**
2. Otherwise → **wgpu (DX12)** when a GPU is available
3. Otherwise → **CPU**

That fallback is automatic (`rlx_device: "auto"`). You do not need a special
build flag for machines without NVIDIA.

### 6. Git

Required to clone the espeak-ng source when building the static library:

```powershell
winget install Git.Git
```

## Building

```powershell
# The app (the daemon inside), release, for x86_64-pc-windows-msvc
scripts/cli.sh build
```

### Build the installer

```powershell
scripts/cli.sh dist win
```

What this does:

1. Compiles the app (`cargo xtask build`)
2. Assembles its folder (`cargo xtask assemble`): `neuroskill.exe`
   (the manifest Bluetooth needs is embedded at link time), `resources\`, and
   `libopenblas.dll` and the VC++ runtime beside it (from `OPENBLAS_DLL` and
   `CRT_REDIST_DIR`, which `scripts/install-openblas-windows.ps1` and
   `scripts/ensure-vcredist.ps1` set); it fails if the exe imports a DLL that is
   neither in the folder nor part of Windows
3. Packages that folder with `scripts\create-windows-nsis.ps1` into
   `target\x86_64-pc-windows-msvc\release\bundle\nsis\NeuroSkill_<ver>_x64-setup.exe`

The installer goes to `Program Files\NeuroSkill`, replaces what builds before
the native app left there (`skill.exe`, the `com.skill.daemon` service and
`skill-daemon.exe`), and adds Start-menu and desktop shortcuts. Updates come
as this installer, zipped and signed: the app downloads it, checks it, and
runs it.

### Installer walkthrough (Windows)

After running `scripts/cli.sh dist win`, open the generated installer and follow this flow:

1. Open installer executable

![Open installer (Windows 11)](<./screenshots/windows 11 open installer.png>)

2. Choose install components

![Choose components (Windows 11)](<./screenshots/windows 11 choose components.png>)

3. If SmartScreen appears, click **More info** then **Run anyway**

![Permission prompt (Windows 11)](<./screenshots/windows 11 permission.png>)

![Permission prompt — more info (Windows 11)](<./screenshots/windows 11 permission more info.png>)

![Permission prompt (legacy)](<./screenshots/windows permission.png>)

4. Finish installation

![Installer finished (Windows 11)](<./screenshots/windows 11 finished installer.png>)

5. (Optional) Open Windows Bluetooth settings to pair devices

![Windows Bluetooth settings (Windows 11)](<./screenshots/windows 11 - system settings - bluetooth.png>)

## Known limitations

- No Windows CI pipeline exists yet; breakage may go undetected between
  commits.
- The app has only been tested on macOS. UI, tray behaviour, and BLE
  discovery are untested on Windows.
- The installer is built on a Windows host (CI) or with NSIS's `makensis`.

## Build cache (optional, recommended)

Install **sccache** to cache Rust and C/C++ compilation outputs across clean
rebuilds (~50% faster). The build wrapper auto-detects it — no config needed.

```powershell
# One of:
scoop install sccache
winget install Mozilla.sccache
cargo install sccache

# Or run the interactive setup script:
.\scripts\setup-build-cache.ps1
```

mold (fast linker) is Linux-only and not applicable on Windows. The MSVC linker
(`link.exe`) is used automatically.

To disable at build time: `$env:SKILL_NO_SCCACHE="1"`.

## Troubleshooting NSIS packaging

### `NSIS not found`

If `scripts\create-windows-nsis.ps1` reports `NSIS not found`:

1. Install NSIS (`winget install NSIS.NSIS`)
2. Open a new terminal and run:
  ```powershell
  Get-Command makensis -ErrorAction SilentlyContinue
  ```
3. If still missing, set `NSIS_DIR` explicitly (folder or full exe path)
