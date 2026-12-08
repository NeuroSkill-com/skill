//! Entry point for the `mendi-sim` binary.
//!
//! The body of it lives in `src/sim.rs`; see the note in `src/main.rs` for why
//! it is a module behind a `cfg` rather than being this file. The simulator
//! runs on tokio's timer, which `wasm32-unknown-unknown` does not have.

#[cfg(not(target_arch = "wasm32"))]
#[path = "../sim.rs"]
mod sim;

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    sim::run()
}

/// A page has no terminal to print to.
#[cfg(target_arch = "wasm32")]
fn main() {}
