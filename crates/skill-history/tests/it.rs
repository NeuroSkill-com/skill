// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//
//! One integration-test binary for the fast tests of this crate.
//!
//! Each file directly under `tests/` used to be its own binary, and every one
//! statically linked the full dependency tree. They are modules of this one
//! instead, so it is linked once. Add a new test file as another `mod` line:
//! `autotests = false` in `Cargo.toml` means a bare `tests/foo.rs` is not
//! picked up. `*_e2e*` files stay separate targets because CI and scripts run
//! them by name with their own features.
//!
//! Run one file with `cargo test -p skill-history --test it <file_name>::`.

#[path = "downsample_tests.rs"]
mod downsample_tests;
#[path = "history_lib_tests.rs"]
mod history_lib_tests;
#[path = "session_listing_prefix_tests.rs"]
mod session_listing_prefix_tests;
#[path = "session_paths_tests.rs"]
mod session_paths_tests;
