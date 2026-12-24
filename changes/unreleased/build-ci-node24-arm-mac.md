### Build

- **Every CI action on Node.js 24**: `ilammy/msvc-dev-cmd` and `KyleMayes/install-llvm-action` never shipped a Node 24 build, so they are local composite actions now (`.github/actions/msvc-env`: vcvarsall x64 exported to the job; `.github/actions/llvm-windows`: LLVM 19.1.7 from the LLVM releases, cached by version, on PATH). `download-artifact` v5 → v8, the preview build's pinned `upload-artifact` v4.6.0 → v7, and the Homebrew cask workflow's `checkout` v4 → v6.
- **macOS builds on arm64 runners**: the release and preview macOS jobs run on `macos-15` (Apple silicon) instead of cross-compiling on `macos-15-intel`, so they build natively and the smoke test starts the app (`--help`). `macos-15-intel` stays the fallback if the arm64 pool runs short again.
