// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! Tool configuration types — shared between the skill-tools crate and the
//! main application / skill-llm.

use serde::{Deserialize, Serialize};

// ── Chat mode / grounding policy ─────────────────────────────────────────────

/// How strictly the assistant should ground answers in tool evidence.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ChatMode {
    /// Use tools when relevant, but allow normal model answers.
    Automatic,
    /// Free-form assistant chat; tool usage is optional.
    Chat,
    /// Grounded mode: if no relevant tool evidence is available, refuse.
    Query,
}

fn default_chat_mode() -> ChatMode {
    ChatMode::Automatic
}

fn default_query_refusal_response() -> String {
    "I can’t answer that reliably without tool-backed evidence for this query.".into()
}

fn default_intelligent_selection_top_n() -> usize {
    8
}

// ── Tool configuration ────────────────────────────────────────────────────────

/// The daemon's bearer token, shared by handle so a token refresh reaches a
/// running LLM without re-wiring its tool config. `Debug` never prints it.
#[derive(Clone, Default)]
pub struct SkillApiToken(std::sync::Arc<std::sync::Mutex<String>>);

impl SkillApiToken {
    pub fn shared(token: std::sync::Arc<std::sync::Mutex<String>>) -> Self {
        Self(token)
    }

    /// The current token, or `None` when unset.
    pub fn get(&self) -> Option<String> {
        let t = self.0.lock().map(|g| g.trim().to_string()).unwrap_or_default();
        (!t.is_empty()).then_some(t)
    }
}

impl std::fmt::Debug for SkillApiToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.get().is_some() {
            "SkillApiToken(<set>)"
        } else {
            "SkillApiToken(<unset>)"
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LlmToolConfig {
    /// Master switch — when `false`, *all* tools are disabled regardless of
    /// individual toggles.
    #[serde(default = "default_true")]
    pub enabled: bool,

    pub date: bool,
    pub location: bool,
    pub web_search: bool,
    pub web_fetch: bool,

    /// Web search provider configuration.
    #[serde(default)]
    pub web_search_provider: WebSearchProvider,

    /// Allow the LLM to execute bash/shell commands.
    #[serde(default)]
    pub bash: bool,

    /// When `true`, every LLM-generated bash command is presented for user
    /// review/editing before execution.  The user can modify the command or
    /// cancel it entirely.  Requires a UI callback via [`crate::set_bash_edit_hook`]
    /// or [`crate::install_native_approval_hooks`]. Without a hook, bash-edit
    /// requests are **denied** (fail closed).
    /// Default: `true` (privileged by default when bash is enabled).
    #[serde(default = "default_true")]
    pub require_bash_edit: bool,

    /// Allow the LLM to read file contents.
    #[serde(default)]
    pub read_file: bool,

    /// Allow the LLM to write/create files.
    #[serde(default)]
    pub write_file: bool,

    /// Allow the LLM to make surgical find-and-replace edits to files.
    #[serde(default)]
    pub edit_file: bool,

    /// Allow the LLM to query the Skill API (device status, sessions, labels,
    /// search, hooks, DND, calibrations, etc.) via the local WebSocket server.
    #[serde(default = "default_true")]
    pub skill_api: bool,

    /// The local HTTP port the Skill API (the daemon) is listening on.
    /// Set at runtime; not persisted.  Defaults to 0 (disabled).
    #[serde(skip)]
    pub skill_api_port: u16,

    /// Bearer token the `skill` tool sends to the Skill API.
    /// Set at runtime; not persisted.
    #[serde(skip)]
    pub skill_api_token: SkillApiToken,

    /// Tool execution mode: "parallel" or "sequential".
    /// Parallel: prepare sequentially, execute concurrently.
    /// Sequential: prepare and execute one at a time.
    #[serde(default = "default_tool_execution_mode")]
    pub execution_mode: ToolExecutionMode,

    /// Grounding/chat behavior mode.
    #[serde(default = "default_chat_mode")]
    pub chat_mode: ChatMode,

    /// Response used in `chat_mode = "query"` when no tool evidence exists.
    #[serde(default = "default_query_refusal_response")]
    pub query_refusal_response: String,

    /// Intelligent tool selection: rerank tools per user prompt and keep top-N.
    #[serde(default = "default_true")]
    pub intelligent_selection_enabled: bool,

    /// Number of top tools to keep after reranking.
    #[serde(default = "default_intelligent_selection_top_n")]
    pub intelligent_selection_top_n: usize,

    /// How the available-skills block is rendered into the system prompt.
    ///
    /// Its own setting rather than a consequence of the tool knobs above: the
    /// skills block is the larger half of the prompt (≈3,519 tokens of
    /// bundled skills against ≈1,808 of tools), and how much of it to spend
    /// is a judgement about the model in use, not about tools.
    #[serde(default)]
    pub skill_prompt_mode: skill_skills::SkillPromptMode,

    /// Rank skills by embedding similarity rather than word overlap.
    ///
    /// Word overlap only fires when the user reuses a word from the
    /// description, so it degrades to an arbitrary cut exactly when the
    /// phrasing differs. Costs one prompt embedding per turn; the skill
    /// vectors are cached. Falls back to word overlap when no embedder is
    /// available.
    #[serde(default = "default_true")]
    pub semantic_skill_selection: bool,

    /// Prefer native OpenAI-style tool-calling JSON (`tool_calls`) when models
    /// support it, while still accepting fallback `[TOOL_CALL]...` markup.
    #[serde(default = "default_true")]
    pub prefer_native_tool_calling: bool,

    /// Maximum number of tool-calling rounds per chat turn.
    #[serde(default = "default_max_tool_rounds")]
    pub max_rounds: usize,

    /// Maximum number of tool calls executed per round.
    #[serde(default = "default_max_tool_calls_per_round")]
    pub max_calls_per_round: usize,

    /// Thinking budget override for tool-calling rounds.
    ///
    /// Controls how many tokens the model may spend inside `<think>…</think>`
    /// blocks during tool-calling inference rounds.
    ///
    /// - `None` = use the chat-level thinking budget (no override).
    /// - `Some(0)` = skip thinking entirely during tool rounds.
    /// - `Some(n)` = cap thinking to `n` tokens during tool rounds.
    ///
    /// Lower values make the model respond faster after tool results.
    #[serde(default)]
    pub thinking_budget: Option<u32>,

    /// Context compression settings for tool results.
    #[serde(default)]
    pub context_compression: ToolContextCompression,

    /// Seconds between automatic community-skills refresh from GitHub.
    /// `0` = disabled.  Default: 86 400 (24 hours).
    #[serde(default = "default_skills_refresh_interval")]
    pub skills_refresh_interval_secs: u64,

    /// When `true`, force a community-skills sync every time the app launches,
    /// regardless of the refresh interval.  The periodic schedule still applies
    /// afterwards.  Default: `false`.
    #[serde(default)]
    pub skills_sync_on_launch: bool,

    /// Skill names that are explicitly disabled (will not be injected into the
    /// LLM system prompt).  Empty = all discovered skills are available.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_skills: Vec<String>,

    /// Retry configuration for network-dependent tools (web_search, web_fetch,
    /// location).  Retries use exponential backoff on transient errors (HTTP
    /// 429/5xx and connection failures).
    #[serde(default)]
    pub retry: ToolRetryConfig,

    /// Strict filesystem/path safety mode. When enabled, file tools reject
    /// paths outside trusted roots (cwd, home, temp) in addition to existing
    /// sensitive-path checks.
    #[serde(default = "default_true")]
    pub strict_path_safety: bool,

    /// Runtime prompt variables available as `{key}` replacements in system
    /// and user messages before inference.
    #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub prompt_variables: std::collections::HashMap<String, String>,

    /// Persistent disk cache for web tool results (web_search, web_fetch).
    /// Avoids redundant network calls when the model re-fetches the same URL
    /// or repeats the same search query within/across conversations.
    #[serde(default)]
    pub web_cache: WebCacheConfig,
}

/// Retry settings for network-dependent tool calls.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolRetryConfig {
    /// Maximum number of retry attempts after the initial failure.
    /// `0` = no retries.  Default: 2.
    #[serde(default = "default_retry_max_retries")]
    pub max_retries: u32,

    /// Base delay in milliseconds before the first retry.  Doubles with each
    /// subsequent attempt (exponential backoff).  Default: 1000 ms.
    #[serde(default = "default_retry_base_delay_ms")]
    pub base_delay_ms: u64,
}

/// Persistent disk cache settings for web tool results.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct WebCacheConfig {
    /// Master switch.  Default: `true`.
    #[serde(default = "default_true")]
    pub enabled: bool,

    /// TTL in seconds for cached `web_search` results.  Default: 1800 (30 min).
    #[serde(default = "default_search_ttl")]
    pub search_ttl_secs: u64,

    /// TTL in seconds for cached `web_fetch` results.  Default: 7200 (2 hours).
    #[serde(default = "default_fetch_ttl")]
    pub fetch_ttl_secs: u64,

    /// Per-domain TTL overrides (domain -> seconds).
    /// Useful for news/social sites that change frequently.
    /// Example: `{ "news.ycombinator.com": 300 }`.
    #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub domain_ttl_overrides: std::collections::HashMap<String, u64>,
}

fn default_search_ttl() -> u64 {
    1_800
}
fn default_fetch_ttl() -> u64 {
    7_200
}

impl Default for WebCacheConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            search_ttl_secs: default_search_ttl(),
            fetch_ttl_secs: default_fetch_ttl(),
            domain_ttl_overrides: std::collections::HashMap::new(),
        }
    }
}

/// Web search provider configuration.
///
/// Search order: the configured provider is tried first, with DuckDuckGo HTML
/// scraping as a final fallback.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct WebSearchProvider {
    /// Which search backend to use: `"duckduckgo"`, `"brave"`, or `"searxng"`.
    #[serde(default = "default_search_backend")]
    pub backend: String,

    /// Brave Search API key (free tier: 2 000 queries/month).
    /// Get one at <https://brave.com/search/api/>.
    #[serde(default)]
    pub brave_api_key: String,

    /// Self-hosted SearXNG instance base URL (e.g. `"https://search.example.com"`).
    #[serde(default)]
    pub searxng_url: String,
}

fn default_search_backend() -> String {
    "duckduckgo".into()
}

impl Default for WebSearchProvider {
    fn default() -> Self {
        Self {
            backend: default_search_backend(),
            brave_api_key: String::new(),
            searxng_url: String::new(),
        }
    }
}

/// How tool calls from a single assistant message are executed.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ToolExecutionMode {
    /// Execute tool calls one by one in order.
    Sequential,
    /// Prepare sequentially, then execute allowed tools concurrently.
    Parallel,
}

/// How aggressively tool results are compressed to save context window space.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CompressionLevel {
    /// No compression — tool results are kept as-is.
    Off,
    /// Moderate: cap web search results, truncate long URLs, compress old
    /// results after a few rounds.  Good balance for 4 K–8 K context windows.
    Normal,
    /// Aggressive: fewer search results, tighter character limits, old tool
    /// results summarised to a single line.  Best for small (≤ 4 K) contexts.
    Aggressive,
}

/// Settings that control how tool results are compressed before they are
/// injected back into the conversation context.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolContextCompression {
    /// Compression level.
    #[serde(default = "default_compression_level")]
    pub level: CompressionLevel,

    /// Maximum number of web search results returned (0 = use default per level).
    #[serde(default)]
    pub max_search_results: usize,

    /// Maximum characters kept per tool result (0 = use default per level).
    #[serde(default)]
    pub max_result_chars: usize,
}

fn default_compression_level() -> CompressionLevel {
    CompressionLevel::Normal
}

impl Default for ToolContextCompression {
    fn default() -> Self {
        Self {
            level: default_compression_level(),
            max_search_results: 0,
            max_result_chars: 0,
        }
    }
}

impl ToolContextCompression {
    /// Effective max search results based on level and override.
    pub fn effective_max_search_results(&self) -> usize {
        if self.max_search_results > 0 {
            return self.max_search_results;
        }
        match self.level {
            CompressionLevel::Off => 10,
            CompressionLevel::Normal => 5,
            CompressionLevel::Aggressive => 3,
        }
    }

    /// Effective max chars per tool result based on level and override.
    pub fn effective_max_result_chars(&self) -> usize {
        if self.max_result_chars > 0 {
            return self.max_result_chars;
        }
        match self.level {
            CompressionLevel::Off => 16_000,
            CompressionLevel::Normal => 2_000,
            CompressionLevel::Aggressive => 1_000,
        }
    }

    /// Effective max chars for web search results (tighter than general).
    pub fn effective_max_search_result_chars(&self) -> usize {
        match self.level {
            CompressionLevel::Off => 16_000,
            CompressionLevel::Normal => 1_500,
            CompressionLevel::Aggressive => 800,
        }
    }

    /// Whether to truncate long URLs in search results.
    pub fn should_truncate_urls(&self) -> bool {
        self.level != CompressionLevel::Off
    }

    /// Whether to aggressively compress old (non-recent) tool results.
    pub fn should_compress_old_results(&self) -> bool {
        self.level != CompressionLevel::Off
    }
}

fn default_true() -> bool {
    true
}
fn default_tool_execution_mode() -> ToolExecutionMode {
    ToolExecutionMode::Parallel
}
fn default_max_tool_rounds() -> usize {
    15
}
fn default_max_tool_calls_per_round() -> usize {
    4
}
fn default_skills_refresh_interval() -> u64 {
    86_400
}
fn default_retry_max_retries() -> u32 {
    2
}
fn default_retry_base_delay_ms() -> u64 {
    1_000
}

impl Default for ToolRetryConfig {
    fn default() -> Self {
        Self {
            max_retries: default_retry_max_retries(),
            base_delay_ms: default_retry_base_delay_ms(),
        }
    }
}

impl Default for LlmToolConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            date: true,
            location: true,
            // Web search / fetch and the skill API: off until turned on. With
            // them, the default Qwen3.5-0.8B got 0 of 8 turns of the chat test
            // right (it searched the web, then gave every question the same
            // answer) on a 2,159-token prompt; with date + location only, 8 of 8
            // on 1,058 tokens at half the time a turn.
            web_search: false,
            web_fetch: false,
            web_search_provider: WebSearchProvider::default(),
            bash: false,
            require_bash_edit: true,
            read_file: false,
            write_file: false,
            edit_file: false,
            skill_api: false,
            skill_api_port: 0,
            skill_api_token: SkillApiToken::default(),
            execution_mode: default_tool_execution_mode(),
            chat_mode: default_chat_mode(),
            query_refusal_response: default_query_refusal_response(),
            intelligent_selection_enabled: true,
            intelligent_selection_top_n: default_intelligent_selection_top_n(),
            skill_prompt_mode: skill_skills::SkillPromptMode::default(),
            semantic_skill_selection: true,
            prefer_native_tool_calling: true,
            max_rounds: 15,
            max_calls_per_round: default_max_tool_calls_per_round(),
            thinking_budget: None,
            context_compression: ToolContextCompression::default(),
            skills_refresh_interval_secs: default_skills_refresh_interval(),
            skills_sync_on_launch: false,
            disabled_skills: Vec::new(),
            retry: ToolRetryConfig::default(),
            strict_path_safety: true,
            prompt_variables: std::collections::HashMap::new(),
            web_cache: WebCacheConfig::default(),
        }
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
#[allow(clippy::all)]
mod tests {
    use super::*;

    // ── LlmToolConfig defaults ────────────────────────────────────────────

    #[test]
    fn default_config_has_tools_enabled() {
        let cfg = LlmToolConfig::default();
        assert!(cfg.enabled);
        assert!(cfg.date && cfg.location);
        // (on request only: they cost a small model its answers)
        assert!(!cfg.web_search && !cfg.web_fetch && !cfg.skill_api);
    }

    #[test]
    fn default_config_has_dangerous_tools_disabled() {
        let cfg = LlmToolConfig::default();
        assert!(!cfg.bash);
        assert!(!cfg.read_file);
        assert!(!cfg.write_file);
        assert!(!cfg.edit_file);
    }

    #[test]
    fn default_config_requires_bash_edit_when_bash_enabled() {
        assert!(LlmToolConfig::default().require_bash_edit);
    }

    #[test]
    fn default_execution_mode_is_parallel() {
        assert_eq!(LlmToolConfig::default().execution_mode, ToolExecutionMode::Parallel);
    }

    #[test]
    fn default_max_rounds_is_positive() {
        assert!(LlmToolConfig::default().max_rounds > 0);
    }

    #[test]
    fn default_intelligent_selection_is_enabled() {
        let cfg = LlmToolConfig::default();
        assert!(cfg.intelligent_selection_enabled);
        assert!(cfg.intelligent_selection_top_n > 0);
    }

    #[test]
    fn default_skills_refresh_interval_is_24h() {
        assert_eq!(LlmToolConfig::default().skills_refresh_interval_secs, 86_400);
    }

    // ── JSON round-trip ───────────────────────────────────────────────────

    #[test]
    fn config_round_trips_through_json() {
        let cfg = LlmToolConfig {
            bash: true,
            read_file: true,
            max_rounds: 5,
            ..Default::default()
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let parsed: LlmToolConfig = serde_json::from_str(&json).unwrap();
        assert!(parsed.bash);
        assert!(parsed.read_file);
        assert_eq!(parsed.max_rounds, 5);
    }

    #[test]
    fn config_deserialises_from_empty_json() {
        let cfg: LlmToolConfig = serde_json::from_str("{}").unwrap();
        assert!(cfg.enabled);
        assert!(!cfg.bash);
        assert_eq!(cfg.execution_mode, ToolExecutionMode::Parallel);
        assert_eq!(cfg.chat_mode, ChatMode::Automatic);
    }

    #[test]
    fn skill_api_port_is_not_serialised() {
        let mut cfg = LlmToolConfig::default();
        cfg.skill_api_port = 9999;
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(!json.contains("skill_api_port"), "skip field should not appear in JSON");
        let parsed: LlmToolConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.skill_api_port, 0);
    }

    #[test]
    fn skill_api_token_is_shared_redacted_and_not_serialised() {
        let shared = std::sync::Arc::new(std::sync::Mutex::new("old-secret".to_string()));
        let mut cfg = LlmToolConfig::default();
        assert_eq!(cfg.skill_api_token.get(), None);
        cfg.skill_api_token = SkillApiToken::shared(shared.clone());
        let copy = cfg.clone();
        *shared.lock().unwrap() = "new-secret\n".into();
        // A refresh of the daemon token reaches every clone.
        assert_eq!(copy.skill_api_token.get().as_deref(), Some("new-secret"));
        assert!(!format!("{cfg:?}").contains("secret"));
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(!json.contains("secret") && !json.contains("skill_api_token"));
    }

    // ── WebSearchProvider ─────────────────────────────────────────────────

    #[test]
    fn default_search_provider_is_duckduckgo() {
        let p = WebSearchProvider::default();
        assert_eq!(p.backend, "duckduckgo");
        assert!(p.brave_api_key.is_empty());
        assert!(p.searxng_url.is_empty());
    }

    // ── ToolExecutionMode ─────────────────────────────────────────────────

    #[test]
    fn execution_mode_serialises_lowercase() {
        let json = serde_json::to_string(&ToolExecutionMode::Sequential).unwrap();
        assert_eq!(json, "\"sequential\"");
        let json = serde_json::to_string(&ToolExecutionMode::Parallel).unwrap();
        assert_eq!(json, "\"parallel\"");
    }

    #[test]
    fn execution_mode_deserialises_lowercase() {
        let p: ToolExecutionMode = serde_json::from_str("\"parallel\"").unwrap();
        assert_eq!(p, ToolExecutionMode::Parallel);
        let s: ToolExecutionMode = serde_json::from_str("\"sequential\"").unwrap();
        assert_eq!(s, ToolExecutionMode::Sequential);
    }

    // ── CompressionLevel ──────────────────────────────────────────────────

    #[test]
    fn compression_level_serialises_lowercase() {
        assert_eq!(serde_json::to_string(&CompressionLevel::Off).unwrap(), "\"off\"");
        assert_eq!(serde_json::to_string(&CompressionLevel::Normal).unwrap(), "\"normal\"");
        assert_eq!(
            serde_json::to_string(&CompressionLevel::Aggressive).unwrap(),
            "\"aggressive\""
        );
    }

    // ── ToolContextCompression ────────────────────────────────────────────

    #[test]
    fn default_compression_is_normal() {
        let c = ToolContextCompression::default();
        assert_eq!(c.level, CompressionLevel::Normal);
        assert_eq!(c.max_search_results, 0);
        assert_eq!(c.max_result_chars, 0);
    }

    #[test]
    fn compression_off_has_highest_limits() {
        let off = ToolContextCompression {
            level: CompressionLevel::Off,
            ..Default::default()
        };
        assert_eq!(off.effective_max_search_results(), 10);
        assert_eq!(off.effective_max_result_chars(), 16_000);
        assert!(!off.should_truncate_urls());
        assert!(!off.should_compress_old_results());
    }

    #[test]
    fn compression_aggressive_has_lowest_limits() {
        let agg = ToolContextCompression {
            level: CompressionLevel::Aggressive,
            ..Default::default()
        };
        assert!(agg.effective_max_search_results() <= 3);
        assert!(agg.effective_max_result_chars() <= 1_000);
        assert!(agg.should_truncate_urls());
        assert!(agg.should_compress_old_results());
    }

    #[test]
    fn compression_custom_overrides_level_defaults() {
        let c = ToolContextCompression {
            level: CompressionLevel::Off,
            max_search_results: 2,
            max_result_chars: 500,
        };
        assert_eq!(c.effective_max_search_results(), 2);
        assert_eq!(c.effective_max_result_chars(), 500);
    }

    // ── Disabled skills serialisation ─────────────────────────────────────

    #[test]
    fn empty_disabled_skills_is_not_serialised() {
        let cfg = LlmToolConfig::default();
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(!json.contains("disabled_skills"));
    }

    #[test]
    fn nonempty_disabled_skills_is_serialised() {
        let cfg = LlmToolConfig {
            disabled_skills: vec!["some-skill".into()],
            ..Default::default()
        };
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(json.contains("disabled_skills"));
        assert!(json.contains("some-skill"));
    }

    // ── ToolRetryConfig ───────────────────────────────────────────────────

    #[test]
    fn default_retry_config() {
        let r = ToolRetryConfig::default();
        assert_eq!(r.max_retries, 2);
        assert_eq!(r.base_delay_ms, 1000);
    }

    #[test]
    fn retry_config_round_trips_through_json() {
        let r = ToolRetryConfig {
            max_retries: 3,
            base_delay_ms: 500,
        };
        let json = serde_json::to_string(&r).unwrap();
        let parsed: ToolRetryConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.max_retries, 3);
        assert_eq!(parsed.base_delay_ms, 500);
    }

    #[test]
    fn retry_config_deserialises_from_empty_json() {
        let r: ToolRetryConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(r.max_retries, 2);
        assert_eq!(r.base_delay_ms, 1000);
    }

    #[test]
    fn llm_tool_config_includes_retry() {
        let cfg = LlmToolConfig::default();
        assert_eq!(cfg.retry.max_retries, 2);
        assert_eq!(cfg.retry.base_delay_ms, 1000);
    }

    #[test]
    fn retry_config_zero_retries_is_valid() {
        let r = ToolRetryConfig {
            max_retries: 0,
            base_delay_ms: 0,
        };
        let json = serde_json::to_string(&r).unwrap();
        let parsed: ToolRetryConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.max_retries, 0);
    }
}
