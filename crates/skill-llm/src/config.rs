// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! LLM configuration types — shared between the skill-llm crate and the
//! main application.

use serde::{Deserialize, Serialize};

// Re-export tool config types from skill-tools so existing `crate::config::*`
// paths continue to work.
pub use skill_tools::types::{LlmToolConfig, ToolExecutionMode};

// ── LLM server configuration ─────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmInferenceRuntime {
    /// Legacy value kept for serde compat with existing config files; treated as Rlx.
    LlamaCpp,
    #[default]
    Rlx,
    /// Delegate inference to an external OpenAI-compatible HTTP server
    /// (e.g. Splash, oMLX, LM Studio, Ollama, vLLM).
    ///
    /// Loopback URLs (`127.0.0.1`, `localhost`, `[::1]`) are allowed by default.
    /// Non-loopback URLs require `external_allow_remote = true`.
    #[serde(rename = "openai_compat")]
    OpenAiCompat,
}

/// Configuration for **local model discovery** — surfacing GGUFs that other
/// apps (LM Studio, Ollama, Lemonade, the HuggingFace cache, …) already
/// downloaded so neuroskill can run them in place.
///
/// ## Data & network egress
///
/// Discovery is a **fully local, offline** operation. It only reads directory
/// listings and GGUF file headers on this machine — it makes **no network
/// requests**, sends **nothing** off-device, and never triggers a download.
/// Running a discovered model is also 100% on-device (the embedded engine
/// loads the GGUF by path). Contrast with HuggingFace search/download, which
/// does contact `huggingface.co`. See `docs/LLM.md` → "Data & Network Egress".
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelDiscoveryConfig {
    /// Master switch. When `true` (the default) the catalog is augmented with a
    /// live overlay of locally-discovered GGUFs. Turning it off removes the
    /// overlay on the next refresh; it never affects downloaded catalog models.
    pub enabled: bool,

    /// Restrict discovery to these source tokens: `"lmstudio"`, `"ollama"`,
    /// `"lemonade"`, `"hf"`, `"mlx"`, `"vllm"`, `"rlx"`. Empty = all sources.
    /// Unknown tokens are ignored.
    pub sources: Vec<String>,

    /// Additional absolute directories to scan for GGUF files, on top of the
    /// well-known app caches (tagged as the `extra` source).
    pub extra_dirs: Vec<std::path::PathBuf>,
}

impl Default for ModelDiscoveryConfig {
    fn default() -> Self {
        Self {
            // Local-only and private, so on by default for the best UX.
            enabled: true,
            sources: Vec::new(),
            extra_dirs: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LlmConfig {
    /// Enable the LLM server.  When `false` (the default) no model is loaded
    /// and all `/v1/*` endpoints return HTTP 503.
    #[serde(default)]
    pub enabled: bool,

    /// Absolute path to a GGUF model file.  Required when `enabled = true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_path: Option<std::path::PathBuf>,

    /// Inference runtime. Always RLX in practice; `llama_cpp` is accepted in
    /// existing config files but treated identically.
    #[serde(default)]
    pub runtime: LlmInferenceRuntime,

    /// Number of transformer layers to offload to the GPU.
    /// `0` = CPU-only inference.  `-1` (stored as `u32::MAX`) = offload all.
    #[serde(default)]
    pub n_gpu_layers: u32,

    /// KV-cache / context size in tokens.
    ///
    /// `None` → auto-recommend based on the model's parameter count, quant,
    /// and the system's available GPU/unified memory (via `recommend_ctx_size`).
    /// When set explicitly, the value is capped at the model's trained maximum
    /// context length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ctx_size: Option<u32>,

    /// Maximum number of inference requests processed concurrently.
    /// Default: 1.
    #[serde(default = "default_llm_parallel")]
    pub parallel: usize,

    /// Optional Bearer token required on every `/v1/*` request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,

    /// Allow-list for built-in chat tools exposed to the local LLM chat.
    #[serde(default)]
    pub tools: LlmToolConfig,

    // ── Multimodal (requires `llm-mtmd` feature) ──────────────────────────────
    /// Path to the multimodal projector (mmproj) GGUF file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mmproj: Option<std::path::PathBuf>,

    /// Number of threads used by the vision/audio encoder.  Default: 4.
    #[serde(default = "default_mmproj_n_threads")]
    pub mmproj_n_threads: i32,

    /// Disable GPU offloading for the mmproj model (use CPU instead).
    #[serde(default)]
    pub no_mmproj_gpu: bool,

    /// Automatically load the vision projector (mmproj) when the LLM server
    /// starts.  Default: `true`.
    #[serde(default = "default_autoload_mmproj")]
    pub autoload_mmproj: bool,

    /// Enable verbose inference / clip_model_loader logging to stderr.
    #[serde(default)]
    pub verbose: bool,

    /// Minimum vision-token floor for VLM image inputs (qwen3.5 / Fara).
    ///
    /// Fewer tokens = faster image encode **and** a shorter multimodal prefill
    /// (lower latency), at some loss of fine detail; more tokens = higher fidelity
    /// on dense / text-heavy images. `None` = the model's built-in default. The UI
    /// surfaces presets: `256` (fast) / `576` (balanced) / `1024` (detailed).
    /// Applied to the runner via `RLX_QWEN35_VISION_MIN_TOKENS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision_min_tokens: Option<u32>,

    /// Auto-start the LLM server when the app launches (if it is enabled, and
    /// a model is downloaded and selected).  Default: `false`.
    #[serde(default)]
    pub autostart: bool,

    /// Maximum tokens per decode call during prompt prefill.
    /// Larger = faster prefill at the cost of more peak memory.
    /// `None` = auto (min(n_ctx, 2048)).  Default: `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n_batch: Option<u32>,

    /// Micro-batch size for GPU kernel dispatch during prefill.
    /// `None` = auto (min(n_batch, 512)).  Default: `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n_ubatch: Option<u32>,

    /// Enable flash attention (KV cache in f16 instead of f32, faster on
    /// GPU backends that support it — Metal, CUDA, Vulkan).  Default: `true`.
    #[serde(default = "default_flash_attention")]
    pub flash_attention: bool,

    /// Offload the KQV tensor operations to the GPU even when not all layers
    /// are offloaded.  Default: `true`.
    #[serde(default = "default_offload_kqv")]
    pub offload_kqv: bool,

    /// Minimum free GPU/unified memory (in GB) required before starting a
    /// decode pass.  If available memory drops below this threshold, the
    /// request is rejected with a recoverable error instead of risking a
    /// Metal/CUDA abort that crashes the process.  Default: `0.5` GB.
    #[serde(default = "default_gpu_memory_threshold")]
    pub gpu_memory_threshold: f64,

    /// Minimum free GPU/unified memory (in GB) during token generation.
    /// If memory drops below this during sampling, generation stops early
    /// with a `gpu_memory` finish reason.  Default: `0.3` GB.
    /// Checked every 64 tokens to minimize overhead.
    #[serde(default = "default_gpu_memory_gen_threshold")]
    pub gpu_memory_gen_threshold: f64,

    /// What suggests the rest of a question in the Ask box. The instant local
    /// model always comes first; the models are opt-in (the tiny one is a
    /// 0.3 GB download).
    #[serde(default)]
    pub suggest: SuggestMode,

    /// The model editors chat with for code (`role: "code"` requests: the
    /// VS Code extension's chat), loaded beside Ask's when it is another
    /// file. Empty: the same model as Ask.
    #[serde(default = "default_code_model")]
    pub code_model: String,

    // ── Model metadata (populated by init.rs from the catalog entry) ──────────
    /// Model parameter count in billions (e.g. 7.0 for a 7B model).
    /// Used at runtime to estimate memory for dynamic context resizing.
    #[serde(default, skip_serializing)]
    pub params_b: f64,

    /// Quantization tag (e.g. `"Q4_K_M"`).
    /// Used at runtime to estimate memory for dynamic context resizing.
    #[serde(default, skip_serializing)]
    pub quant: String,

    /// Maximum context length the model was trained on (in tokens).
    /// The runtime context size is never grown beyond this value.
    #[serde(default, skip_serializing)]
    pub max_context_length: u32,

    // ── TurboQuant KV-cache settings ─────────────────────────────────────────
    /// Storage type for the **K** (key) KV-cache tensors.
    ///
    /// Options: `"f16"` (default, highest quality), `"q8_0"` (saves ~47% VRAM,
    /// near-lossless with TurboQuant), `"q5_0"` (saves ~69%), `"q4_0"` (saves
    /// ~75%).  Combining quantized types with `attn_rot_disabled = false`
    /// (default) keeps output quality high at reduced memory.
    #[serde(default = "default_cache_type_k")]
    pub cache_type_k: String,

    /// Storage type for the **V** (value) KV-cache tensors.
    ///
    /// Same options as `cache_type_k`.  V-cache quantization is generally
    /// lossier than K-cache quantization; `"f16"` is the safest choice.
    #[serde(default = "default_cache_type_v")]
    pub cache_type_v: String,

    /// Disable the TurboQuant attention rotation.
    ///
    /// When `false` (the default), a Hadamard rotation is applied to Q/K/V
    /// tensors before writing to the KV cache, significantly improving the
    /// quality of quantized KV caches at near-zero overhead.  Set to `true`
    /// only if you experience compatibility issues with a particular model.
    #[serde(default)]
    pub attn_rot_disabled: bool,

    // ── Multi-Token Prediction ───────────────────────────────────────────────
    /// Number of MTP draft tokens generated per decode step.
    ///
    /// `0` = MTP disabled (default).  Typical values: `1` for Q4 models,
    /// `3` for Q8 models (per the v0.2.53 bench: `=3` regressed, `=1` gained
    /// +6.2% on Qwen3.6-27B-Q4_K_M-mtp). Requires an MTP-capable model
    /// (e.g. the `froggeric/Qwen3.6-27B-MTP-GGUF` family).
    #[serde(default)]
    pub mtp_draft_count: u32,

    /// Number of recurrent-state snapshots per sequence on the draft context.
    /// Must be `>= mtp_draft_count` so partial KV rollback after rejected
    /// drafts succeeds on hybrid/recurrent models (e.g. Qwen3.6 M-RoPE).
    /// `0` lets the smoke-validation step pick a sensible default (4).
    #[serde(default)]
    pub mtp_n_rs_seq: u32,

    /// Carries the catalog `mtp` flag for the active model into the actor.
    /// Set by `init.rs` from `LlmModelEntry::mtp` — not user-configurable.
    #[serde(default, skip_serializing)]
    pub mtp_capable: bool,

    // ── RLX experimental runtime ─────────────────────────────────────────────
    /// RLX device tag: `"auto"`, `"cpu"`, `"metal"`, `"mlx"`, `"gpu"`, `"cuda"`,
    /// etc. On Windows/Linux, `"auto"` (the default) prefers CUDA when a
    /// driver is present, then wgpu, then CPU.
    #[serde(default = "default_rlx_device_tag")]
    pub rlx_device: String,

    /// RLX Qwen3 prefill/decode bucket length.
    #[serde(default = "default_rlx_max_seq")]
    pub rlx_max_seq: usize,

    /// Width of the Qwen3.5 prefill graph, in tokens. `None` = use `max_seq`.
    ///
    /// Qwen3.5 compiles ONE static prefill graph and runs every prompt through
    /// it, so this is the width each request actually pays — independent of how
    /// long the prompt is. Left at `max_seq` (the default), a 25-token question
    /// is prefilled as if it were 8192 tokens. Measured on
    /// Qwen3.5-0.8B-Q4_K_M, same model, same 25-token prompt:
    ///
    /// | prefill width | time to first token | decode     |
    /// |---------------|---------------------|------------|
    /// | 8192          | 10.17 s             |  5.6 tok/s |
    /// | 2048          |  1.17 s             | 34.6 tok/s |
    ///
    /// Setting this decouples prefill width from decode context, so a long
    /// `ctx_size` no longer costs 8.7x the latency on short prompts. The
    /// trade-off is a hard limit, not a slow path: a prompt longer than this
    /// fails with `prompt length N exceeds compiled prefill_seq`. Tool-augmented
    /// prompts measured 1399-5384 tokens here, so raise it (or leave it unset)
    /// if tools are on. The qwen3 family is unaffected — it already prefills at
    /// the prompt's real length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rlx_prefill_seq: Option<u32>,

    /// Optional RLX soft cap for F32 dequantized weight memory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rlx_max_memory_gb: Option<f32>,

    // ── Local model discovery ────────────────────────────────────────────────
    /// Surface GGUFs downloaded by other local apps (LM Studio, Ollama, …).
    /// Local/offline only — see [`ModelDiscoveryConfig`].
    #[serde(default)]
    pub discovery: ModelDiscoveryConfig,

    // ── External OpenAI-compatible server (`runtime = openai_compat`) ────────
    /// Base URL of an external OpenAI-compatible server (e.g.
    /// `http://127.0.0.1:8098` or `http://127.0.0.1:8098/v1`).
    /// Used only when `runtime == LlmInferenceRuntime::OpenAiCompat`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_base_url: Option<String>,

    /// Model ID to send to the external server. When unset or empty, the first
    /// model returned by `GET /v1/models` is selected automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_model: Option<String>,

    /// Optional Bearer API key sent to the external server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_api_key: Option<String>,

    /// Explicitly allow non-loopback external server URLs. Defaults to `false`
    /// so EEG context never leaves this machine unless opted in.
    #[serde(default)]
    pub external_allow_remote: bool,

    /// Treat the external model as vision-capable even if `/v1/models` does not
    /// advertise `vision: true` or `input_modalities` containing `"image"`.
    #[serde(default)]
    pub external_vision: bool,
}

fn default_llm_parallel() -> usize {
    1
}
fn default_mmproj_n_threads() -> i32 {
    4
}
fn default_autoload_mmproj() -> bool {
    true
}
fn default_flash_attention() -> bool {
    true
}
fn default_offload_kqv() -> bool {
    true
}
fn default_gpu_memory_threshold() -> f64 {
    0.5
}
fn default_gpu_memory_gen_threshold() -> f64 {
    0.3
}
fn default_cache_type_k() -> String {
    "f16".into()
}
fn default_cache_type_v() -> String {
    "f16".into()
}
/// The per-platform default value of [`LlmConfig::rlx_device`].
///
/// Public because it is also the restore target when the inference-device
/// switch comes back from CPU and the profile has no previously-saved device:
/// the daemon needs the same answer this module's serde default would give,
/// not a second copy of the rule.
pub fn default_rlx_device_tag() -> String {
    if cfg!(target_os = "macos") {
        "metal".into()
    } else {
        // Win/Linux: pick CUDA when the driver is present, else wgpu, else CPU.
        "auto".into()
    }
}
fn default_rlx_max_seq() -> usize {
    // Resident decode window (long history spills to the HNSW KV store). 128 was
    // far too small — it truncated a single reasoning-model turn mid-answer
    // ("decode cache reached max_seq"). 2048 fits a think+answer turn; KV for a
    // 0.8B at 2048 is ~tens of MB.
    2048
}

impl LlmConfig {
    /// Whether the server loads its model as the app launches.
    pub fn starts_at_launch(&self) -> bool {
        self.enabled && self.autostart
    }
}

/// Qwen2.5-Coder 7B: code-specialised, tool-capable, 4.7 GB.
pub fn default_code_model() -> String {
    "Qwen2.5.1-Coder-7B-Instruct-Q4_K_M.gguf".into()
}

/// What suggests the rest of a question in the Ask box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuggestMode {
    /// The instant local model only: past questions and a bank, no model.
    #[default]
    Local,
    /// Then a tiny model of its own (Gemma 3 270M), for what nothing local fits.
    Tiny,
    /// Then the chat model too, when it is loaded and the tiny one has nothing.
    Full,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            model_path: None,
            runtime: LlmInferenceRuntime::Rlx,
            n_gpu_layers: u32::MAX,
            ctx_size: None,
            parallel: default_llm_parallel(),
            api_key: None,
            tools: LlmToolConfig::default(),
            mmproj: None,
            mmproj_n_threads: default_mmproj_n_threads(),
            no_mmproj_gpu: false,
            autoload_mmproj: default_autoload_mmproj(),
            verbose: false,
            vision_min_tokens: None,
            autostart: false,
            n_batch: None,
            n_ubatch: None,
            flash_attention: default_flash_attention(),
            offload_kqv: default_offload_kqv(),
            gpu_memory_threshold: default_gpu_memory_threshold(),
            gpu_memory_gen_threshold: default_gpu_memory_gen_threshold(),
            suggest: SuggestMode::default(),
            code_model: default_code_model(),
            params_b: 0.0,
            quant: String::new(),
            max_context_length: 0,
            cache_type_k: default_cache_type_k(),
            cache_type_v: default_cache_type_v(),
            attn_rot_disabled: false,
            mtp_draft_count: 0,
            mtp_n_rs_seq: 0,
            mtp_capable: false,
            rlx_device: default_rlx_device_tag(),
            rlx_max_seq: default_rlx_max_seq(),
            // None = keep the prefill graph as wide as the decode context, the
            // behaviour before this knob existed.
            rlx_prefill_seq: None,
            rlx_max_memory_gb: None,
            discovery: ModelDiscoveryConfig::default(),
            external_base_url: None,
            external_model: None,
            external_api_key: None,
            external_allow_remote: false,
            external_vision: false,
        }
    }
}
