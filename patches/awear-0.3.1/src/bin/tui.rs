//! Entry point for the `tui` binary.
//!
//! The body lives in `src/tui.rs`; see `src/main.rs` for why it sits behind a
//! `cfg`. `crossterm` has no `wasm32-unknown-unknown` backend, which is why
//! `Cargo.toml` gates it by target as well as by feature.

#[cfg(not(target_arch = "wasm32"))]
#[path = "../tui.rs"]
mod tui;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> anyhow::Result<()> {
    tui::run()
}

/// A page has no terminal to take over.
#[cfg(target_arch = "wasm32")]
fn main() {}
