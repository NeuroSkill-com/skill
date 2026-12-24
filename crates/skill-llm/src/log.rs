// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! Standalone LLM logger with pluggable output sink.
//!
//! By default every log line is written to stderr via `eprintln!`.
//! Call [`set_log_callback`] to redirect output — for example into the
//! host's logger — without a dependency on it.
//!
//! ## Quick start
//!
//! ```ignore
//! use skill_llm::log::{set_log_callback, set_log_enabled};
//!
//! // Route LLM logs through the app logger
//! set_log_callback(|tag, msg| my_logger.write(tag, msg));
//!
//! // Enable / disable at runtime
//! set_log_enabled(true);
//! ```

use std::sync::{
    atomic::{AtomicBool, Ordering},
    OnceLock,
};

// ── Types ─────────────────────────────────────────────────────────────────────

/// Signature for the pluggable log sink.
///
/// `tag` is a short subsystem identifier (`"llm"` or `"chat_store"`).
/// `msg` is the pre-formatted log message (no brackets / tag prefix).
pub type LogCallback = dyn Fn(&str, &str) + Send + Sync + 'static;

// ── Statics ───────────────────────────────────────────────────────────────────

static ENABLED: AtomicBool = AtomicBool::new(true);
static CALLBACK: OnceLock<Box<LogCallback>> = OnceLock::new();

// ── Public API ────────────────────────────────────────────────────────────────

/// Enable or disable LLM log output globally.
///
/// When disabled, `llm_log!` calls are short-circuited before formatting.
/// Enabled by default so that logs are visible during early init.
pub fn set_log_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

/// Returns `true` if LLM logging is currently enabled.
pub fn log_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Install a custom log sink.
///
/// Can only be called once (subsequent calls are silently ignored).
/// If no callback is installed, [`write_log`] falls back to `eprintln!`.
pub fn set_log_callback<F>(cb: F)
where
    F: Fn(&str, &str) + Send + Sync + 'static,
{
    let _ = CALLBACK.set(Box::new(cb));
}

/// Write a line whatever [`set_log_enabled`] says: warnings, errors and the
/// model's lifecycle. With the switch off (the default) a turn that stalled
/// for minutes left nothing in the log to say where.
#[doc(hidden)]
pub fn write_log_always(tag: &str, msg: &str) {
    match CALLBACK.get() {
        Some(cb) => cb(tag, msg),
        None => eprintln!("[{tag}] {msg}"),
    }
}

/// Write a single log line.  Prefer the [`llm_log!`] macro instead.
///
/// * If a callback was registered via [`set_log_callback`] -> delegates there.
/// * Otherwise -> `eprintln!("[{tag}] {msg}")`.
#[doc(hidden)]
pub fn write_log(tag: &str, msg: &str) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    match CALLBACK.get() {
        Some(cb) => cb(tag, msg),
        None => eprintln!("[{tag}] {msg}"),
    }
}
