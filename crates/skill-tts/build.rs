// SPDX-License-Identifier: GPL-3.0-only
//! Emits the `tts_engines_active` cfg when the `tts-engines` feature is on.
//! The engines run on Linux, Windows, and macOS (CPU / CUDA / wgpu / Metal per
//! target deps).

fn main() {
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_TTS_ENGINES");
    println!("cargo::rustc-check-cfg=cfg(tts_engines_active)");
    if std::env::var_os("CARGO_FEATURE_TTS_ENGINES").is_some() {
        println!("cargo:rustc-cfg=tts_engines_active");
    }
}
