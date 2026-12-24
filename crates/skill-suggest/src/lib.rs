// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! Suggestions as one types — the Ask box's questions and an editor's code —
//! in tiers, the fastest first:
//!
//! 0. **n-grams** over the user's own text: [`text`] (past questions and a
//!    bank) and [`code`] (the workspace's code, per language). Under a
//!    millisecond, nothing to download.
//! 1. **A tiny GPT** ([`gpt`]): an `rlx-tinystories` checkpoint (a few million
//!    parameters, byte-level BPE) run here in pure Rust on the CPU — a few
//!    milliseconds a token, no GPU, no runtime to install.
//!
//! Larger models (a 270M chat model, a code model with fill-in-the-middle)
//! are the daemon's, through its LLM engine.

pub mod bpe;
pub mod code;
pub mod gpt;
pub mod text;
