// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! `skill-llm` — LLM inference engine extracted from the NeuroSkill monolith.
//!
//! This crate contains the core LLM logic:
//!
//! - **config** — `LlmConfig` (LLM server config), re-exports `LlmToolConfig`
//! - **engine** — actor-based inference, HTTP router, tool orchestration
//! - **catalog** — model catalog management
//! - **chat_store** — SQLite chat history persistence
//! - **tools** — re-export of `skill_tools::parse` (tool-call extraction, parsing, validation)
//! - **event** — event emitter trait (abstracts the host)

pub mod config;
pub mod error;
pub mod event;
pub mod log;

/// Log a message from the LLM subsystem.
///
/// ```ignore
/// llm_log!("llm", "[info] model loaded: {name}");
/// llm_log!("chat_store", "save_message OK: session={id}");
/// ```
///
/// Short-circuits (no `format!` allocation) when logging is disabled.
macro_rules! llm_log {
    ($tag:expr, $($arg:tt)*) => {
        ::skill_constants::subsystem_log!(
            $crate::log::log_enabled,
            $crate::log::write_log,
            $tag,
            $($arg)*
        );
    };
}

pub mod catalog;
pub mod chat_store;

/// Where Gemma 3's `tokenizer.json` comes from (public, not gated): its GGUF
/// repos leave it out, and rlx's Gemma runner needs it.
pub const GEMMA_TOKENIZER_REPO: &str = "unsloth/gemma-3-270m-it";

/// Re-export the `skill_tools::parse` module as `tools` for backwards compatibility.
/// All tool-call parsing, extraction, validation, and injection lives in `skill-tools`.
pub use skill_tools::parse as tools;

#[cfg(feature = "llm")]
pub mod engine;
#[cfg(feature = "llm")]
pub mod handlers;

// Re-export the most-used types at crate root for convenience.
pub use config::{LlmConfig, LlmInferenceRuntime, LlmToolConfig, ModelDiscoveryConfig, ToolExecutionMode};
pub use event::{LlmEventEmitter, NoopEmitter};

#[cfg(feature = "llm")]
pub use engine::{
    cell_status, complete_text, extract_images_from_messages, init, new_log_buffer, new_state_cell, push_log,
    run_chat_with_builtin_tools, run_chat_with_client_tools, shutdown_cell, try_init, AfterToolCallFn,
    BeforeToolCallFn, ClientToolTurn, GenMetrics, GenParams, InferRequest, InferToken, LlmLogBuffer, LlmLogEntry,
    LlmLogFile, LlmServerState, LlmStateCell, LlmStatus, ToolEvent,
};
pub use error::{ChatStoreError, DownloadError, EngineError};
#[cfg(feature = "llm")]
pub use handlers::router;
