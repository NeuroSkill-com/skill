//! Entry point for the `awear-rs` command-line client.
//!
//! The body lives in `cli.rs`, behind a `cfg`, so that the binary compiles to
//! an empty `main` on `wasm32-unknown-unknown` instead of failing the build:
//! it prints to a terminal and drives tokio's multi-threaded runtime, neither
//! of which a browser page has. The library is the part that builds for wasm —
//! see `src/platform.rs`.

#[cfg(not(target_arch = "wasm32"))]
#[path = "cli.rs"]
mod cli;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> anyhow::Result<()> {
    cli::run()
}

/// A page has no terminal to print to.
#[cfg(target_arch = "wasm32")]
fn main() {}
