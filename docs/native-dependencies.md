# Native (C / C++ / assembly) code in the build

Almost all of the build is Rust. What still compiles C, C++ or assembly is
listed here with the reason it stays, so it isn't removed again without
those reasons in view. Measured 2026-11-29 on an M-series Mac (build times
from a heavily loaded machine: compare them, don't read them as absolute).

## Stays, on purpose

| Library | Build | What needs it | Why it stays |
|---|---|---|---|
| **DuckDB** (C++, `libduckdb-sys`, vendored patch) | ~575 s | Every store (`skill-db`) | No Rust engine matches its SQL and columnar storage. Replacing it means rewriting the stores and migrating users' data again. |
| **ring** (C + assembly crypto) | ~300 s | rustls (iroh, every HTTPS client) | Its alternative, `aws-lc-rs`, is C too, and bigger. A pure-Rust TLS provider wouldn't remove it: iroh's QUIC (`noq-proto` 1.5) calls ring directly for packet and token crypto, and builds only with `ring` or `aws-lc-rs` (checked 2026-11-30). `rustls-rustcrypto` is still a 0.1 prerelease. |
| **libusb** (`libusb1-sys`, vendored) | ~60 s | ANT Neuro eego amplifiers (`antneuro`) | The amplifier streams over an isochronous endpoint. `nusb` (Rust) has no public isochronous transfers (0.2.9, checked 2026-11-30: only internal plumbing on Linux, none on macOS or Windows), and the driver can't be tested without the hardware. |
| **objc2-exception-helper** (one C file) | small | `wry` (and rlx-coreml) | Catching an Objective-C exception (CoreML throws one on a stale compiled model) needs it. `wry` turns it on anyway. |
| **psm / stacker** (assembly) | small | pest's stack guard, via `npyz` in rlx | Tiny and cached. |

## Gone, and how

| Was | Now | Checked by |
|---|---|---|
| OpenSSL (Linux) through native-tls | rustls everywhere (ureq, hf-hub, vendored `oura-api` and `idun`) | A 711 KB download: 162–182 ms (rustls) vs 184–204 ms. Model downloads now trust rustls' Mozilla roots, not the system store. |
| SQLite, to import the pre-DuckDB stores | `skill-db/src/sqlite_file.rs`, a read-only reader of the file format and its WAL | Every table of a real `~/.skill` reads exactly as SQLite reads it. 53–73 ms vs SQLite's 51–81 ms for 93 MB, 10.8 vs 12.2 MB peak (log pages read when wanted, not held); SQLite remains for the tests. |
| Three Objective-C shims (EventKit, CoreLocation, Vision) | `objc2` | OCR: same text on 30 screenshots, same speed (52–60 vs 60–72 ms per image) |
| `mac-notification-sys` (Objective-C) | `notify-rust` only off macOS; the app posts its own | — |
| blake3's C and assembly | `blake3/pure` | iroh only hashes a few bytes at a time: 97 vs 87 ns per hash |
| Oniguruma (C), via tokenizers | `fancy-regex` (skill-daemon-state; rlx-models' `rlx-embed`, `rlx-inflect-nano`) | The same token ids on 28 tokenizers; Qwen3's ~10% slower (≈425k tokens/s), the rest the same |
| rlx-coreml's Objective-C shim | `objc2-core-ml` (rlx) | All 220 rlx-coreml tests, and a corrupt-cache test |
| zstd (`zstd-sys`), for recordings, terminal logs, iroh payloads and LSL streams | `structured-zstd` (pure Rust): a vendored `parquet` (`patches/parquet-60.2.0`, its ZSTD codec only), the daemon's `zst`, skill-iroh, and rlsl 0.1.3; zip without its `zstd` | A real hour of EN32 + EmotiBit recording: every file reads the same as with the C library, each reads what the other writes, files within +0.7%. Tests decode logs written by the zstd 1.5.7 CLI, and rlsl streams interoperate with peers on the C library both ways. Before choosing it: `ruzstd` compresses 15–41% worse, `zrip` 2–9% worse at level 1. |

`tribev2` and `blake3` list `cc` but compile nothing: one only links
Accelerate, the other is built `pure`.

Linux-only system libraries (GTK/WebKit for the tray and `wry`, D-Bus for
`bluer`, ALSA, PipeWire) are linked, not compiled, and aren't counted here.
