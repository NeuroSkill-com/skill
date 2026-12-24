// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, version 3 only.
//! Persistent configuration types and disk I/O.
//!
//! This module owns every struct that is serialised to disk
//! (`~/.skill/settings.json`, `umap_config.json`) as well as the helpers
//! to load and compute defaults.  It has **no dependency on `AppState`**.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use skill_constants::{
    CALIBRATION_ACTION1_LABEL, CALIBRATION_ACTION2_LABEL, CALIBRATION_ACTION_DURATION_SECS, CALIBRATION_AUTO_START,
    CALIBRATION_BREAK_DURATION_SECS, CALIBRATION_LOOP_COUNT, EMBEDDING_OVERLAP_SECS, SETTINGS_FILE, UMAP_CONFIG_FILE,
};
use skill_eeg::eeg_filter::FilterConfig;

// Re-export PairedDevice from skill-data so consumers can use
// `skill_settings::PairedDevice`.
pub use skill_data::device::PairedDevice;

// Re-export NeuttsConfig from skill-tts.
pub use skill_tts::config::default_neutts_backbone_repo;
pub use skill_tts::NeuttsConfig;

// Re-export LLM config types from skill-llm.
pub use skill_llm::config::{LlmConfig, LlmInferenceRuntime, LlmToolConfig, ModelDiscoveryConfig, ToolExecutionMode};

// Screenshot configuration — defined locally to avoid pulling in the heavy
// skill-screenshots crate (xcap → pipewire on Linux) for settings I/O.
pub mod screenshot_config;
pub mod ssvep;
pub use screenshot_config::ScreenshotConfig;

// System keychain helpers for storing secrets securely.
pub mod keychain;
pub use keychain::{load_secrets, save_secrets, Secrets};

// ── OpenBCI board configuration ───────────────────────────────────────────────

/// Which OpenBCI board the user wants to use (persisted in settings.json).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OpenBciBoard {
    /// Ganglion 4-channel board over Bluetooth LE (default).
    #[default]
    Ganglion,
    /// Ganglion 4-channel board via the OpenBCI WiFi Shield.
    GanglionWifi,
    /// Cyton 8-channel board over USB serial dongle.
    Cyton,
    /// Cyton 8-channel board via the OpenBCI WiFi Shield (1 kHz).
    CytonWifi,
    /// Cyton + Daisy 16-channel board over USB serial dongle (125 Hz).
    CytonDaisy,
    /// Cyton + Daisy 16-channel board via the OpenBCI WiFi Shield (125 Hz).
    CytonDaisyWifi,
    /// Galea 24-channel research headset over UDP (250 Hz).
    Galea,
}

impl OpenBciBoard {
    /// Number of EEG channels produced by this board.
    pub fn channel_count(&self) -> usize {
        match self {
            Self::Ganglion | Self::GanglionWifi => 4,
            Self::Cyton | Self::CytonWifi => 8,
            Self::CytonDaisy | Self::CytonDaisyWifi => 16,
            Self::Galea => 24,
        }
    }

    /// Nominal sampling rate in Hz.
    pub fn sample_rate(&self) -> f64 {
        match self {
            Self::Ganglion | Self::GanglionWifi => 200.0,
            Self::Cyton | Self::CytonDaisy => 250.0,
            Self::CytonWifi => 1000.0,
            Self::CytonDaisyWifi => 125.0,
            Self::Galea => 250.0,
        }
    }

    /// Returns `true` for boards that connect via BLE (Ganglion only).
    pub fn is_ble(&self) -> bool {
        matches!(self, Self::Ganglion)
    }

    /// Returns `true` for boards that use a serial USB dongle.
    pub fn is_serial(&self) -> bool {
        matches!(self, Self::Cyton | Self::CytonDaisy)
    }

    /// Returns `true` for boards that use the WiFi Shield.
    pub fn is_wifi(&self) -> bool {
        matches!(self, Self::GanglionWifi | Self::CytonWifi | Self::CytonDaisyWifi)
    }
}

/// User-configurable OpenBCI settings, persisted in `settings.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenBciConfig {
    /// Which board variant to use.
    pub board: OpenBciBoard,

    // ── BLE (Ganglion) ────────────────────────────────────────────────────────
    /// BLE scan timeout in seconds for Ganglion BLE (default 10).
    pub scan_timeout_secs: u32,

    // ── Serial (Cyton, CytonDaisy) ────────────────────────────────────────────
    /// Serial port path for Cyton/CytonDaisy (e.g. `/dev/ttyUSB0` or `COM3`).
    /// Leave empty to auto-select the first detected port.
    pub serial_port: String,

    // ── WiFi Shield (GanglionWifi, CytonWifi, CytonDaisyWifi) ────────────────
    /// IP address of the OpenBCI WiFi Shield (empty = auto-discover via SSDP).
    pub wifi_shield_ip: String,
    /// Local TCP port the driver listens on for incoming board data (default 3000).
    pub wifi_local_port: u16,

    // ── Galea ─────────────────────────────────────────────────────────────────
    /// IP address of the Galea headset (empty = accept from any source).
    pub galea_ip: String,

    // ── Common ────────────────────────────────────────────────────────────────
    /// Human-readable label for each channel.
    /// Empty strings fall back to the board's default label for that position.
    pub channel_labels: Vec<String>,
}

impl Default for OpenBciConfig {
    fn default() -> Self {
        Self {
            board: OpenBciBoard::default(),
            scan_timeout_secs: 10,
            serial_port: String::new(),
            wifi_shield_ip: String::new(),
            wifi_local_port: 3000,
            galea_ip: String::new(),
            channel_labels: Vec::new(),
        }
    }
}

// ── Scanner configuration ─────────────────────────────────────────────────────

/// Toggles for each background scanner backend.
///
/// Per-subsystem logging switches (Settings → Settings → Logging).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LogConfig {
    pub embedder: bool,
    pub bluetooth: bool,
    pub scanner: bool,
    pub websocket: bool,
    pub csv: bool,
    pub filter: bool,
    pub bands: bool,
    pub tts: bool,
    pub llm: bool,
    pub chat_store: bool,
    pub history: bool,
    pub hooks: bool,
    pub tools: bool,
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            embedder: true,
            bluetooth: true,
            scanner: true,
            websocket: false,
            csv: false,
            filter: false,
            bands: false,
            tts: false,
            llm: false,
            chat_store: false,
            history: false,
            hooks: true,
            tools: false,
        }
    }
}

/// Persisted in `settings.json`.  All backends are on by default.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ScannerConfig {
    /// Bluetooth Low Energy scanner (Muse, MW75, Hermes, Ganglion, IDUN, Mendi, Vital).
    pub ble: bool,
    /// USB serial port scanner (OpenBCI Cyton / CytonDaisy dongle).
    pub usb_serial: bool,
    /// Emotiv Cortex WebSocket scanner (EPOC, Insight, Flex, MN8).
    pub cortex: bool,
}

impl Default for ScannerConfig {
    fn default() -> Self {
        Self {
            ble: true,
            usb_serial: true,
            cortex: true,
        }
    }
}

// ── Device API configuration ─────────────────────────────────────────────────

/// Credentials used by specific device integrations that require remote APIs.
///
/// Secrets are stored in the system keychain (macOS Keychain, Linux Secret
/// Service, Windows Credential Manager) and are **not** written to
/// `settings.json`.  Legacy plaintext values are still accepted on
/// deserialization for one-time migration into the keychain.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceApiConfig {
    /// Emotiv Cortex API application client id.
    #[serde(default, skip_serializing_if = "skip_secret_in_release")]
    pub emotiv_client_id: String,
    /// Emotiv Cortex API application client secret.
    #[serde(default, skip_serializing_if = "skip_secret_in_release")]
    pub emotiv_client_secret: String,
    /// IDUN Cloud API token used when cloud decoding is enabled.
    #[serde(default, skip_serializing_if = "skip_secret_in_release")]
    pub idun_api_token: String,
    /// Oura Ring V2 personal access token for cloud data sync.
    #[serde(default, skip_serializing_if = "skip_secret_in_release")]
    pub oura_access_token: String,
    /// The Oura ring's 16-byte BLE app-auth key, as 32 hex characters.
    ///
    /// Required to connect to the ring directly over Bluetooth — it is what the
    /// ring challenges for on every connection, and without it the ring answers
    /// device info and nothing else.  Unrelated to `oura_access_token`, which
    /// reaches Oura's cloud API instead.
    #[serde(default, skip_serializing_if = "skip_secret_in_release")]
    pub oura_ring_key: String,
    /// Neurosity account email.
    #[serde(default, skip_serializing_if = "skip_secret_in_release")]
    pub neurosity_email: String,
    /// Neurosity account password.
    #[serde(default, skip_serializing_if = "skip_secret_in_release")]
    pub neurosity_password: String,
    /// Neurosity device id (Crown/Notion).
    #[serde(default, skip_serializing_if = "skip_secret_in_release")]
    pub neurosity_device_id: String,
    /// BrainMaster model tag: atlantis2 | atlantis4 | discovery | freedom.
    #[serde(default = "default_brainmaster_model")]
    pub brainmaster_model: String,
    /// ANT Neuro eego sampling rate in Hz (e.g. 500, 512, 1000, 2048).
    /// 0 = auto-detect from amplifier.
    #[serde(default)]
    pub antneuro_sample_rate: i32,
    /// ANT Neuro eego cap layout: "auto", "10-20", "10-10", or channel count (e.g. "32", "64", "128").
    /// "auto" = detect from amplifier.
    #[serde(default = "default_antneuro_cap")]
    pub antneuro_cap: String,
}

fn default_antneuro_cap() -> String {
    "auto".to_string()
}

impl Default for DeviceApiConfig {
    fn default() -> Self {
        Self {
            emotiv_client_id: String::new(),
            emotiv_client_secret: String::new(),
            idun_api_token: String::new(),
            oura_access_token: String::new(),
            oura_ring_key: String::new(),
            neurosity_email: String::new(),
            neurosity_password: String::new(),
            neurosity_device_id: String::new(),
            brainmaster_model: default_brainmaster_model(),
            antneuro_sample_rate: 0,
            antneuro_cap: default_antneuro_cap(),
        }
    }
}

// ── Sleep schedule ─────────────────────────────────────────────────────────────

/// Named sleep-schedule preset.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SleepPreset {
    /// Default 23:00–07:00 (8 h).
    #[default]
    Default,
    /// Early bird: 21:30–05:30 (8 h).
    EarlyBird,
    /// Night owl: 01:00–09:00 (8 h).
    NightOwl,
    /// Short sleeper: 00:00–06:00 (6 h).
    ShortSleeper,
    /// Long sleeper: 22:00–08:00 (10 h).
    LongSleeper,
    /// User-edited values that don't match any built-in preset.
    Custom,
}

/// Comparing this computer's clock with a time server during a recording.
///
/// A recording's time stamps are this computer's clock; a clock that is not
/// being kept in step can be tens of milliseconds out and drifting, which is
/// what two recordings made on two computers are then misaligned by. The
/// difference is measured — never applied to the clock or to the time stamps
/// — and kept beside the recording (`exg_<ts>_clock.csv`), so that it can be
/// corrected for afterwards; a clock far out raises a warning.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct TimeCheckConfig {
    pub enabled: bool,
    /// `host` or `host:port` of an NTP server. Empty: the server this
    /// operating system's own clock service uses by default. A lab with a
    /// time server of its own on the local network (the way to get well
    /// under a millisecond) names it here.
    pub server: String,
    /// Minutes between checks.
    pub interval_minutes: u32,
    /// Warn when the clock is further out than this, milliseconds.
    pub warn_ms: u32,
}

impl Default for TimeCheckConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            server: String::new(),
            interval_minutes: 5,
            warn_ms: 50,
        }
    }
}

/// User-configurable sleep schedule, persisted in `settings.json`.
///
/// Times are stored as `"HH:MM"` strings in 24-hour format so they
/// round-trip cleanly through JSON without time-zone ambiguity.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SleepConfig {
    /// Bedtime in `"HH:MM"` 24-h format.
    pub bedtime: String,
    /// Wake-up time in `"HH:MM"` 24-h format.
    pub wake_time: String,
    /// Which preset (if any) these times correspond to.
    pub preset: SleepPreset,
}

impl Default for SleepConfig {
    fn default() -> Self {
        Self {
            bedtime: "23:00".into(),
            wake_time: "07:00".into(),
            preset: SleepPreset::Default,
        }
    }
}

impl SleepConfig {
    /// Sleep duration in minutes (handles overnight wrap).
    pub fn duration_minutes(&self) -> u32 {
        let (bh, bm) = parse_hhmm(&self.bedtime);
        let (wh, wm) = parse_hhmm(&self.wake_time);
        let bed = bh * 60 + bm;
        let wake = wh * 60 + wm;
        if wake >= bed {
            wake - bed
        } else {
            (24 * 60 - bed) + wake
        }
    }
}

/// Parse `"HH:MM"` → `(hour, minute)`.  Falls back to `(0, 0)` on bad input.
fn parse_hhmm(s: &str) -> (u32, u32) {
    let mut parts = s.splitn(2, ':');
    let h: u32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let m: u32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    (h.min(23), m.min(59))
}

// ── UMAP config ────────────────────────────────────────────────────────────────

/// User-configurable UMAP parameters, persisted to `~/.skill/umap_config.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct UmapUserConfig {
    pub repulsion_strength: f32,
    pub neg_sample_rate: usize,
    pub timeout_secs: u64,
    pub n_epochs: usize,
    pub n_neighbors: usize,
    /// Milliseconds to sleep between training epochs (0 = max throughput).
    pub cooldown_ms: u64,
    /// Compute backend: "auto", "cpu", "metal", "mlx", "cuda", "gpu", or "rocm".
    /// "auto" selects MLX on macOS when available, GPU otherwise.
    pub backend: String,
    /// Floating-point precision: "f32" or "f16".
    pub precision: String,
}

impl Default for UmapUserConfig {
    fn default() -> Self {
        Self {
            repulsion_strength: 3.0,
            neg_sample_rate: 15,
            timeout_secs: 120,
            n_epochs: 500,
            n_neighbors: 15,
            cooldown_ms: 0,
            backend: "auto".to_string(),
            precision: "f32".to_string(),
        }
    }
}

pub fn load_umap_config(skill_dir: &Path) -> UmapUserConfig {
    skill_data::util::load_json_or_default(&skill_dir.join(UMAP_CONFIG_FILE))
}

pub fn save_umap_config(skill_dir: &Path, cfg: &UmapUserConfig) {
    let _ = std::fs::create_dir_all(skill_dir);
    skill_data::util::save_json(&skill_dir.join(UMAP_CONFIG_FILE), cfg);
}

// ── Calibration types ─────────────────────────────────────────────────────────

/// A single action phase within a calibration profile.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CalibrationAction {
    pub label: String,
    pub duration_secs: u32,
}

/// A named calibration protocol that can be selected, run, and stored.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CalibrationProfile {
    pub id: String,
    pub name: String,
    pub actions: Vec<CalibrationAction>,
    pub break_duration_secs: u32,
    pub loop_count: u32,
    pub auto_start: bool,
    pub last_calibration_utc: Option<u64>,
}

impl Default for CalibrationProfile {
    fn default() -> Self {
        Self {
            id: "default".into(),
            name: "Default".into(),
            actions: vec![
                CalibrationAction {
                    label: CALIBRATION_ACTION1_LABEL.into(),
                    duration_secs: CALIBRATION_ACTION_DURATION_SECS,
                },
                CalibrationAction {
                    label: CALIBRATION_ACTION2_LABEL.into(),
                    duration_secs: CALIBRATION_ACTION_DURATION_SECS,
                },
            ],
            break_duration_secs: CALIBRATION_BREAK_DURATION_SECS,
            loop_count: CALIBRATION_LOOP_COUNT,
            auto_start: CALIBRATION_AUTO_START,
            last_calibration_utc: None,
        }
    }
}

impl CalibrationProfile {
    pub fn from_legacy(cfg: &CalibrationConfig) -> Self {
        Self {
            id: "default".into(),
            name: "Default".into(),
            actions: vec![
                CalibrationAction {
                    label: cfg.action1_label.clone(),
                    duration_secs: cfg.action_duration_secs,
                },
                CalibrationAction {
                    label: cfg.action2_label.clone(),
                    duration_secs: cfg.action_duration_secs,
                },
            ],
            break_duration_secs: cfg.break_duration_secs,
            loop_count: cfg.loop_count,
            auto_start: cfg.auto_start,
            last_calibration_utc: cfg.last_calibration_utc,
        }
    }
}

/// Generate a stable time-based profile ID.
pub fn new_profile_id() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    format!("cal_{ms}")
}

/// Legacy two-action config — kept only for migration from old settings files.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CalibrationConfig {
    pub action1_label: String,
    pub action2_label: String,
    pub action_duration_secs: u32,
    pub break_duration_secs: u32,
    pub loop_count: u32,
    pub auto_start: bool,
    pub last_calibration_utc: Option<u64>,
}

impl Default for CalibrationConfig {
    fn default() -> Self {
        Self {
            action1_label: CALIBRATION_ACTION1_LABEL.into(),
            action2_label: CALIBRATION_ACTION2_LABEL.into(),
            action_duration_secs: CALIBRATION_ACTION_DURATION_SECS,
            break_duration_secs: CALIBRATION_BREAK_DURATION_SECS,
            loop_count: CALIBRATION_LOOP_COUNT,
            auto_start: CALIBRATION_AUTO_START,
            last_calibration_utc: None,
        }
    }
}

// ── Path helpers ──────────────────────────────────────────────────────────────

/// The skill data directory.
///
/// | Platform | Path |
/// |---|---|
/// | macOS / Linux | `~/.skill` |
/// | Windows | `%LOCALAPPDATA%\NeuroSkill` |
pub fn default_skill_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        dirs::data_local_dir()
            .unwrap_or_else(|| {
                std::env::var("APPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|_| std::env::temp_dir())
            })
            .join("NeuroSkill")
    }
    #[cfg(not(target_os = "windows"))]
    {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(skill_constants::SKILL_DIR)
    }
}

pub fn settings_path(skill_dir: &Path) -> PathBuf {
    skill_dir.join(SETTINGS_FILE)
}

/// Collapse an absolute path back to a shorter human-readable form.
///
/// On Unix the home directory is abbreviated to `~`.
/// On Windows `HOME` is typically unset; we fall back to `USERPROFILE`.
pub fn tilde_path(p: &Path) -> String {
    let home_str = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_default();
    if !home_str.is_empty() {
        let h = home_str.trim_end_matches(['/', '\\']);
        let s = p.to_string_lossy();
        if s == h {
            return "~".into();
        }
        if let Some(rest) = s.strip_prefix(h) {
            if rest.starts_with('/') || rest.starts_with('\\') {
                return format!("~{}", rest.replace('\\', "/"));
            }
        }
    }
    p.to_string_lossy().to_string()
}

// ── Default values ────────────────────────────────────────────────────────────

pub fn default_ws_host() -> String {
    skill_constants::WS_HOST.into()
}
pub fn default_ws_port() -> u16 {
    skill_constants::WS_DEFAULT_PORT
}

/// Default HuggingFace endpoint used by model download code.
///
/// Resolution order:
/// 1) `HF_ENDPOINT` environment variable (if set)
/// 2) `https://huggingface.co`
pub fn default_hf_endpoint() -> String {
    std::env::var("HF_ENDPOINT").unwrap_or_else(|_| "https://huggingface.co".into())
}

pub fn default_update_check_interval() -> u64 {
    skill_constants::UPDATER_CHECK_INTERVAL_SECS
}
pub fn default_ui_scale_pct() -> u64 {
    100
}
pub fn default_theme() -> String {
    "system".into()
}
pub fn default_glass() -> bool {
    true
}

fn default_accent_color() -> String {
    "violet".into()
}
pub fn default_daily_goal_min() -> u32 {
    60
}
pub fn default_embedding_model() -> String {
    "nomic-ai/nomic-embed-text-v1.5".into()
}
pub fn default_label_index_backend() -> String {
    "hnsw".into()
}
pub fn default_text_embedding_rlx_device() -> String {
    if cfg!(target_os = "macos") {
        "metal".into()
    } else {
        "cpu".into()
    }
}
pub fn default_text_embedding_rlx_max_seq() -> usize {
    512
}
pub fn default_overlap_secs() -> f32 {
    EMBEDDING_OVERLAP_SECS
}
pub fn default_label_shortcut() -> String {
    "CmdOrCtrl+Shift+L".into()
}
pub fn default_search_shortcut() -> String {
    "CmdOrCtrl+Shift+S".into()
}
pub fn default_settings_shortcut() -> String {
    "CmdOrCtrl+,".into()
}
pub fn default_calibration_shortcut() -> String {
    "CmdOrCtrl+Shift+C".into()
}
pub fn default_help_shortcut() -> String {
    "CmdOrCtrl+Shift+H".into()
}
pub fn default_history_shortcut() -> String {
    "CmdOrCtrl+Shift+J".into()
}
pub fn default_api_shortcut() -> String {
    "CmdOrCtrl+Shift+A".into()
}
pub fn default_theme_shortcut() -> String {
    "CmdOrCtrl+Shift+T".into()
}
pub fn default_focus_timer_shortcut() -> String {
    "CmdOrCtrl+Shift+P".into()
}
pub fn default_chat_shortcut() -> String {
    "CmdOrCtrl+Shift+I".into()
}
pub fn default_compare_shortcut() -> String {
    "CmdOrCtrl+Shift+M".into()
}
pub fn default_hook_distance_threshold() -> f32 {
    0.1
}
pub fn default_hook_recent_limit() -> usize {
    12
}
pub fn default_hook_scenario() -> String {
    "any".into()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HookRule {
    pub name: String,
    pub enabled: bool,
    pub keywords: Vec<String>,
    #[serde(default = "default_hook_scenario")]
    pub scenario: String,
    pub command: String,
    pub text: String,
    #[serde(default = "default_hook_distance_threshold")]
    pub distance_threshold: f32,
    #[serde(default = "default_hook_recent_limit")]
    pub recent_limit: usize,
}

impl Default for HookRule {
    fn default() -> Self {
        Self {
            name: String::new(),
            enabled: true,
            keywords: Vec::new(),
            scenario: default_hook_scenario(),
            command: String::new(),
            text: String::new(),
            distance_threshold: default_hook_distance_threshold(),
            recent_limit: default_hook_recent_limit(),
        }
    }
}

// ── File interaction pattern rules ────────────────────────────────────────────

/// A single pattern rule for extracting file paths from window titles.
///
/// The engine tries rules in order; first match wins.  Each rule has:
///
/// * `app` — a regex matched **case-insensitively** against the application
///   name.  Use `".*"` to match any app.
/// * `title` — a regex matched against the window title.  Must contain a named
///   capture group `(?P<file>…)`.  An optional `(?P<dir>…)` group provides a
///   directory prefix that is joined with the file.
/// * `comment` — an optional human-readable note (ignored by the engine).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FilePatternRule {
    /// Regex matched against the application name (case-insensitive).
    pub app: String,
    /// Regex matched against the window title.
    /// Must contain `(?P<file>…)` and optionally `(?P<dir>…)`.
    pub title: String,
    /// Optional human-readable description of this rule.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub comment: String,
}

/// Built-in default file pattern rules.
/// These replicate the previously hardcoded extraction heuristics and are
/// returned when the user has not configured any custom rules.
pub fn default_file_patterns() -> Vec<FilePatternRule> {
    vec![
        // ── Code editors & IDEs ──────────────────────────────────────
        FilePatternRule {
            app: r"(?i)xcode".into(),
            title: r"^(?P<file>.+?\.\w+)\s*(?:—|$)".into(),
            comment: "Xcode: first segment before em-dash".into(),
        },
        FilePatternRule {
            app: r"(?i)code|cursor|codium|windsurf|zed|nova|textmate|bbedit".into(),
            title: r"^●?\s*(?P<file>.+?\.\w+)\s*—\s*(?P<dir>.+?)\s*—".into(),
            comment: "VS Code-style: file — project — IDE (3 segments)".into(),
        },
        FilePatternRule {
            app: r"(?i)code|cursor|codium|windsurf|zed|nova|textmate|bbedit".into(),
            title: r"^●?\s*(?P<file>.+?\.\w+)\s*—".into(),
            comment: "VS Code-style: file — project (2 segments)".into(),
        },
        FilePatternRule {
            app: r"(?i)idea|pycharm|webstorm|clion|goland|rider|rustrover|phpstorm|datagrip|android.studio|fleet"
                .into(),
            title: r"^(?P<file>.+?\.\w+)\s*–\s*.+?\[(?P<dir>[^\]]+)\]".into(),
            comment: "JetBrains: file – project [~/path]".into(),
        },
        FilePatternRule {
            app: r"(?i)idea|pycharm|webstorm|clion|goland|rider|rustrover|phpstorm|datagrip|android.studio|fleet"
                .into(),
            title: r"^(?P<file>.+?\.\w+)\s*–".into(),
            comment: "JetBrains: file – project (no bracket path)".into(),
        },
        FilePatternRule {
            app: r"(?i)sublime".into(),
            title: r"^(?P<file>.+?\.\w+)\s*\((?P<dir>[^)]+)\)".into(),
            comment: "Sublime Text: file (~/dir)".into(),
        },
        FilePatternRule {
            app: r"(?i)sublime".into(),
            title: r"^(?P<file>.+?\.\w+)\s*[•\-]".into(),
            comment: "Sublime Text: file • or file -".into(),
        },
        FilePatternRule {
            app: r"(?i)emacs".into(),
            title: r"^(?P<file>\S+\.\w+)".into(),
            comment: "Emacs: first token with extension".into(),
        },
        FilePatternRule {
            app: r"(?i)^(n?vim|neovim|nvim)$".into(),
            title: r"^(?P<file>.+?\.\w+)\s*\((?P<dir>[^)]+)\)".into(),
            comment: "Vim/Neovim: file (dir)".into(),
        },
        FilePatternRule {
            app: r"(?i)^(n?vim|neovim|nvim)$".into(),
            title: r"^(?P<file>\S+\.\w+)".into(),
            comment: "Vim/Neovim: first token with extension".into(),
        },
        FilePatternRule {
            app: r"(?i)helix|^hx$".into(),
            title: r"(?P<file>\S+\.\w+)".into(),
            comment: "Helix: any token with extension".into(),
        },
        // ── Document / design apps ───────────────────────────────────
        FilePatternRule {
            app: r"(?i)word|excel|powerpoint|onenote".into(),
            title: r"^(?P<file>.+?\.\w+)\s*(?:\[.*?\])?\s*-".into(),
            comment: "Microsoft Office: file [flags] - App".into(),
        },
        FilePatternRule {
            app: r"(?i)pages|keynote|numbers".into(),
            title: r"^(?P<file>.+?\.\w+)\s*—".into(),
            comment: "Apple iWork: file — App".into(),
        },
        FilePatternRule {
            app: r"(?i)photoshop|illustrator|indesign|premiere|after.effects|lightroom".into(),
            title: r"^(?P<file>.+?\.\w+)\s*@".into(),
            comment: "Adobe: file @ zoom%".into(),
        },
        FilePatternRule {
            app: r"(?i)photoshop|illustrator|indesign|premiere|after.effects|lightroom".into(),
            title: r"(?P<file>\S+\.\w+)".into(),
            comment: "Adobe fallback: any token with extension".into(),
        },
        FilePatternRule {
            app: r"(?i)figma|sketch".into(),
            title: r"^(?P<file>.+?\.\w+)\s*—".into(),
            comment: "Figma/Sketch: file — context".into(),
        },
        FilePatternRule {
            app: r"(?i)obsidian".into(),
            title: r"^(?P<file>.+?\.\w+)\s*-".into(),
            comment: "Obsidian: file.md - vault".into(),
        },
        // ── Viewers / utilities ──────────────────────────────────────
        FilePatternRule {
            app: r"(?i)preview|textedit".into(),
            title: r"^(?P<file>.+\.\w+)$".into(),
            comment: "Preview/TextEdit: title is just the filename".into(),
        },
        FilePatternRule {
            app: r"(?i)acrobat|pdf|skim".into(),
            title: r"^(?P<file>.+?\.\w+)\s*-".into(),
            comment: "PDF readers: file - App".into(),
        },
        // ── Terminal emulators ───────────────────────────────────────
        FilePatternRule {
            app: r"(?i)terminal|iterm|alacritty|kitty|wezterm|hyper|warp|ghostty|rio|tabby|contour".into(),
            title: r"(?i)(?:vim|nvim|nano|emacs|hx|micro|code|subl|mate|bbedit)\s+(?P<file>\S+\.\w+)".into(),
            comment: "Terminal: editor command followed by file path".into(),
        },
        // ── Generic fallback ─────────────────────────────────────────
        FilePatternRule {
            app: r".*".into(),
            title: r"(?P<file>(?:/|~/)[\w./ \-]+\.\w+)".into(),
            comment: "Fallback: absolute or ~/ path anywhere in title".into(),
        },
    ]
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct HookLastTrigger {
    pub triggered_at_utc: u64,
    pub distance: f32,
    pub label_id: Option<i64>,
    pub label_text: Option<String>,
    pub label_eeg_start_utc: Option<u64>,
}

impl Default for HookLastTrigger {
    fn default() -> Self {
        Self {
            triggered_at_utc: 0,
            distance: 0.0,
            label_id: None,
            label_text: None,
            label_eeg_start_utc: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct HookStatus {
    pub hook: HookRule,
    pub last_trigger: Option<HookLastTrigger>,
}

// ── ASR (voice input) ─────────────────────────────────────────────────────────

/// Voice-input defaults for the LLM chat. The chat window may override `trigger`
/// and `routing` per session; these are the fall-backs used when it doesn't.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AsrConfig {
    /// Show the voice-input controls in the chat window.
    pub enabled: bool,
    /// Default microphone gating: continuous (VAD) or push-to-talk.
    pub default_trigger: skill_asr::TriggerMode,
    /// Default transcript routing: full voice loop or transcribe-only.
    pub default_routing: skill_asr::RoutingMode,
    /// ASR language hint. `"en"` for English-only Whisper models; engine-specific.
    pub language: String,
    /// ASR engine id: `"whisper"` (additional rlx backends added over time).
    pub engine: String,
    /// Model id for the engine — typically a HuggingFace repo, e.g.
    /// `"openai/whisper-base.en"`, `"openai/whisper-small"`,
    /// `"openai/whisper-large-v3"`. Interpreted per engine.
    pub model: String,
}

impl Default for AsrConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            default_trigger: skill_asr::TriggerMode::default(),
            default_routing: skill_asr::RoutingMode::default(),
            language: "en".to_string(),
            engine: "whisper".to_string(),
            model: skill_constants::WHISPER_ASR_HF_REPO.to_string(),
        }
    }
}

// ── UserSettings (serialised to settings.json) ────────────────────────────────

// `Clone` lets `load_settings` hand out copies from its parse cache.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UserSettings {
    pub paired: Vec<PairedDevice>,
    pub preferred_id: Option<String>,
    pub filter_config: FilterConfig,
    #[serde(default = "default_overlap_secs")]
    pub embedding_overlap_secs: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_dir: Option<String>,
    #[serde(default = "default_label_shortcut")]
    pub label_shortcut: String,
    #[serde(default = "default_search_shortcut")]
    pub search_shortcut: String,
    #[serde(default = "default_settings_shortcut")]
    pub settings_shortcut: String,
    #[serde(default = "default_calibration_shortcut")]
    pub calibration_shortcut: String,
    #[serde(default = "default_help_shortcut")]
    pub help_shortcut: String,
    #[serde(default = "default_history_shortcut")]
    pub history_shortcut: String,
    #[serde(default = "default_api_shortcut")]
    pub api_shortcut: String,
    #[serde(default = "default_theme_shortcut")]
    pub theme_shortcut: String,
    #[serde(default = "default_focus_timer_shortcut")]
    pub focus_timer_shortcut: String,
    #[serde(default = "default_chat_shortcut")]
    pub chat_shortcut: String,
    #[serde(default = "default_compare_shortcut")]
    pub compare_shortcut: String,
    /// Legacy two-action config — read once to migrate; never written back.
    #[serde(default, skip_serializing)]
    pub calibration: CalibrationConfig,
    #[serde(default)]
    pub calibration_profiles: Vec<CalibrationProfile>,
    #[serde(default)]
    pub active_calibration_id: String,
    #[serde(default)]
    pub onboarding_complete: bool,
    /// Schema version of the onboarding wizard the user last completed. Compared
    /// at startup against `skill_constants::CURRENT_ONBOARDING_VERSION` to decide
    /// whether to show the wizard again after a build that introduced new steps.
    /// `0` means the user has never completed onboarding (or completed only the
    /// pre-versioning legacy flow — see migration in `setup.rs`).
    #[serde(default)]
    pub onboarding_completed_version: u32,
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default)]
    pub language: String,
    #[serde(default = "default_accent_color")]
    pub accent_color: String,
    /// Stronger borders and text, for legibility (Appearance → High contrast).
    #[serde(default)]
    pub high_contrast: bool,
    /// Frosted glass windows, where the system has it (Appearance → Glass).
    #[serde(default = "default_glass")]
    pub glass: bool,
    /// A recording in which no electrode ever touched the skin (the headset
    /// connected but not worn) is deleted when it ends (Devices tab).
    #[serde(default)]
    pub discard_unworn: bool,
    #[serde(default = "default_daily_goal_min")]
    pub daily_goal_min: u32,
    #[serde(default)]
    pub goal_notified_date: String,
    #[serde(default = "default_embedding_model")]
    pub text_embedding_model: String,
    #[serde(default = "default_label_index_backend")]
    pub label_index_backend: String,
    #[serde(default = "default_text_embedding_rlx_device")]
    pub text_embedding_rlx_device: String,
    #[serde(default = "default_text_embedding_rlx_max_seq")]
    pub text_embedding_rlx_max_seq: usize,
    #[serde(default)]
    pub hooks: Vec<HookRule>,
    /// WebSocket server bind host.
    #[serde(default = "default_ws_host")]
    pub ws_host: String,
    /// Preferred WebSocket server port.
    #[serde(default = "default_ws_port")]
    pub ws_port: u16,
    /// Optional bearer token for the HTTP/WS API.
    ///
    /// When non-empty, every HTTP request and WebSocket upgrade must include
    /// `Authorization: Bearer <token>`.  When empty (default), the API is
    /// open — suitable for localhost-only (`127.0.0.1`) binds.
    ///
    /// Stored in the system keychain; the JSON field is kept only for
    /// one-time migration of existing plaintext values.
    #[serde(default, skip_serializing_if = "skip_secret_in_release")]
    pub api_token: String,
    /// HuggingFace endpoint URL used for model downloads.
    ///
    /// Example: `https://huggingface.co` (default) or a mirror endpoint.
    #[serde(default = "default_hf_endpoint")]
    pub hf_endpoint: String,
    /// Seconds between automatic background update checks (0 = disabled).
    #[serde(default = "default_update_check_interval")]
    pub update_check_interval_secs: u64,
    /// OpenBCI board configuration.
    #[serde(default)]
    pub openbci: OpenBciConfig,
    /// Device-specific API credentials (e.g. Emotiv Cortex).
    #[serde(default)]
    pub device_api: DeviceApiConfig,
    /// NeuTTS voice-cloning TTS configuration.
    #[serde(default)]
    pub neutts: NeuttsConfig,
    /// Selected TTS engine: an id of `skill-tts`'s catalog (`"neutts"` uses its
    /// own backend, the others the engine abstraction). The removed `"kitten"`
    /// reads as the default.
    #[serde(default = "default_tts_engine")]
    pub tts_engine: String,
    /// Engine-specific model repo override for `tts_engine` (empty = engine default).
    #[serde(default)]
    pub tts_model: String,
    /// Engine-specific voice/speaker override for `tts_engine` (empty = engine default).
    #[serde(default)]
    pub tts_voice: String,
    /// Pre-warm the active TTS engine at startup.
    #[serde(default = "default_tts_preload")]
    pub tts_preload: bool,
    /// Track the active window while a session is running.
    #[serde(default = "default_track_active_window")]
    pub track_active_window: bool,
    /// Track the last keyboard and mouse input timestamps.
    #[serde(default = "default_track_input_activity")]
    pub track_input_activity: bool,
    /// Track which files the user interacts with (extracted from window titles).
    #[serde(default = "default_track_file_activity")]
    pub track_file_activity: bool,
    /// Configurable rules for extracting file paths from window titles.
    /// Each rule has an `app` regex (matched against the app name) and a
    /// `title` regex with a named capture group `file` (and optional `dir`).
    /// Rules are evaluated in order; first match wins.
    /// An empty list falls back to the built-in defaults.
    #[serde(default)]
    pub file_patterns: Vec<FilePatternRule>,
    /// Glob patterns for file paths that should **not** be tracked.
    /// E.g. `["~/.ssh/*", "*/node_modules/*", "*.env"]`.
    #[serde(default)]
    pub file_exclude_patterns: Vec<String>,
    /// Number of days to keep file interaction records.
    /// Rows older than this are periodically pruned.  0 = keep forever.
    #[serde(default = "default_file_retention_days")]
    pub file_retention_days: u32,
    /// Track clipboard changes (metadata only — content is never stored).
    /// macOS only.  Default: `false`.
    #[serde(default)]
    pub track_clipboard: bool,
    /// When true, the app may query the OS calendar (macOS Calendar app) for
    /// event metadata to correlate focus state with meeting density. The
    /// system-level Calendar permission prompt is triggered the first time
    /// the daemon actually fetches events; toggling this off stops further
    /// queries. Default false.
    #[serde(default)]
    pub track_calendar: bool,
    /// Auto-fit the main dashboard window height to content.
    #[serde(default = "default_main_window_auto_fit")]
    pub main_window_auto_fit: bool,
    /// Automatic Do Not Disturb when focus is sustained.
    #[serde(default)]
    pub do_not_disturb: DoNotDisturbConfig,
    /// Last app version for which the "What's New" window was shown.
    #[serde(default)]
    pub last_seen_whats_new_version: String,
    /// The UI's text size, in percent (the native app's zoom; 100 = as designed).
    #[serde(default = "default_ui_scale_pct")]
    pub ui_scale_pct: u64,
    /// Embedded OpenAI-compatible LLM inference server.
    #[serde(default)]
    pub llm: LlmConfig,
    /// Voice input (ASR + VAD) defaults for the LLM chat.
    #[serde(default)]
    pub asr: AsrConfig,
    /// Screenshot capture + vision embedding configuration.
    #[serde(default)]
    pub screenshot: ScreenshotConfig,
    /// Sleep schedule configuration.
    #[serde(default)]
    pub sleep: SleepConfig,
    /// Recording storage format: `"auto"` (default: CSV for small streams,
    /// Parquet for high-rate ones), `"csv"`, `"parquet"`, or `"both"`.
    #[serde(default = "default_storage_format")]
    pub storage_format: String,
    /// Keep every sample that reaches the app: samples that arrive while the
    /// recording cannot be opened are held in memory and written once it can,
    /// and what a device has already delivered is written before a session
    /// closes. Off by default.
    #[serde(default)]
    pub lossless_recording: bool,
    /// Devices recorded in parallel with every session, into the same
    /// recording: connect targets as for a session (`emotibit`,
    /// `emotibit:192.168.1.40`, `EmotiBit-BLE-E848`). A companion that is not
    /// there does not hold a session up; it is looked for while the session
    /// runs. Empty by default.
    #[serde(default)]
    pub companion_devices: Vec<String>,
    /// Paired devices (by id) not to connect to on their own: every other
    /// one is connected to when it turns up, an EmotiBit alongside the
    /// session of an EEG device.
    #[serde(default)]
    pub auto_connect_off: Vec<String>,
    /// Montages: a library of named ones, and rules that make one of them the
    /// default of a session by its device kind, device name and channel
    /// count. See `skill_data::montage`. Empty by default: channels keep the
    /// names their device gives them.
    #[serde(default)]
    pub montages: skill_data::montage::MontageSettings,
    /// SSVEP: detector tuning, resting-baseline length and the user's
    /// layouts. See [`ssvep`].
    #[serde(default)]
    pub ssvep: ssvep::SsvepSettings,
    /// Checking this computer's clock against a time server while recording.
    #[serde(default)]
    pub time_check: TimeCheckConfig,
    /// Roll the session writer to a new file every N minutes. Bounds the
    /// blast radius of a daemon crash to ≤ N minutes of data and keeps any
    /// single file small enough for readers to load. `0` disables rollover.
    #[serde(default = "default_session_rollover_minutes")]
    pub session_rollover_minutes: u32,
    /// Background scanner backend toggles.
    #[serde(default)]
    pub scanner: ScannerConfig,
    /// Enable location services (CoreLocation on macOS, IP geolocation elsewhere).
    /// Default: `false` — must be explicitly enabled by the user.
    #[serde(default)]
    pub location_enabled: bool,
    /// Allow IP-based location: the only kind off macOS, macOS's fallback when
    /// CoreLocation fails, and where the location tool gets the city and time
    /// zone. Each lookup sends the IP address to `ipwho.is`. Default: `false`.
    #[serde(default)]
    pub location_ip_lookup: bool,
    /// Show verbose iroh networking logs (relay, QUIC, IPv6 warnings).
    /// Default: `false` — these are very noisy and rarely useful.
    #[serde(default)]
    pub iroh_logs: bool,
    /// Per-subsystem logging switches.
    #[serde(default)]
    pub log: LogConfig,

    /// Auto-scan for LSL streams and connect paired ones automatically.
    #[serde(default)]
    pub lsl_auto_connect: bool,
    /// LSL streams the user has "paired" for auto-connect.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lsl_paired_streams: Vec<LslPairedStream>,

    /// Stop an LSL session automatically when no samples arrive for this many
    /// seconds.  `None` disables the idle watchdog for LSL streams entirely.
    /// Default: `Some(120)` — long enough for a sender that is restarted, or
    /// whose link is cut for a while, to be back in the same session.
    #[serde(default = "default_lsl_idle_timeout_secs")]
    pub lsl_idle_timeout_secs: Option<u64>,

    // ── Inference device preference ────────────────────────────────────────
    /// High-level inference device preference: `"gpu"` (default) or `"cpu"`.
    ///
    /// This is the switch that decides where inference runs, for both engines:
    /// `"cpu"` sets `llm.rlx_device` to `"cpu"` (the rlx runtime picks one
    /// device for the whole graph) and `llm.n_gpu_layers` to 0 (llama.cpp's
    /// per-layer offload). `"gpu"` restores both from `llm_rlx_device_saved`
    /// and `llm_gpu_layers_saved`.
    ///
    /// Both halves are needed because the two runtimes read different fields.
    /// Writing only the layer count is what shipped a release running the
    /// default model on CPU while every device setting said Metal.
    #[serde(default = "default_inference_device")]
    pub inference_device: String,

    /// Last user-configured `llm.n_gpu_layers` value before the CPU override
    /// was applied.  Restored when the user switches back to GPU mode.
    /// Default: `u32::MAX` (all layers on GPU).
    #[serde(default = "default_llm_gpu_layers_saved")]
    pub llm_gpu_layers_saved: u32,

    /// Last user-configured `llm.rlx_device` value before the CPU override was
    /// applied.  Restored when the user switches back to GPU mode. Empty means
    /// "no saved choice" — restore the per-platform default instead, so a fresh
    /// profile that has only ever toggled CPU→GPU still lands on Metal/auto
    /// rather than on an empty string.
    #[serde(default)]
    pub llm_rlx_device_saved: String,

    /// Inference backend for EXG embeddings: `"auto"`, `"gpu"`, or `"cpu"`.
    ///
    /// `"auto"` selects GPU (wgpu) when available, CPU otherwise.
    /// `"gpu"` uses the wgpu backend (Metal on macOS, Vulkan on Linux).
    /// `"cpu"` uses burn's NdArray backend (no GPU required, slower).
    #[serde(default = "default_exg_inference_device")]
    pub exg_inference_device: String,

    /// Where the live EEG DSP (filter, band analysis) runs its FFTs:
    /// `"auto"` (Accelerate on macOS, rustfft elsewhere), `"cpu"`,
    /// `"accelerate"`, or an rlx device (`"metal"`, `"ane"`, `"cuda"`,
    /// …). A backend that is missing or fails a parity check is refused and
    /// the DSP stays where it was. See `skill_eeg::fft`.
    #[serde(default = "default_eeg_fft_backend")]
    pub eeg_fft_backend: String,

    /// Fetch EXG encoder weights automatically when a session starts and they
    /// are not on disk.
    ///
    /// Off by default: the weights resolver only *probes* the HuggingFace
    /// cache, so a fresh install records every session metrics-only (no
    /// embeddings) until someone downloads them from Settings. Turning this on
    /// closes that gap, at the cost of a large unprompted download on the
    /// first recording — ZUNA, the default backend, is a 380M-parameter model.
    #[serde(default)]
    pub exg_auto_download_weights: bool,

    /// Embedding reindex behaviour when a model changes.
    #[serde(default)]
    pub reembed: ReembedConfig,

    /// Automatically restart the daemon if it becomes unreachable.
    #[serde(default = "default_daemon_auto_restart")]
    pub daemon_auto_restart: bool,

    /// Seconds to wait before restarting an unreachable daemon.
    #[serde(default = "default_daemon_restart_timeout")]
    pub daemon_restart_timeout_secs: u64,
}

/// A remembered LSL stream for auto-connect.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LslPairedStream {
    /// LSL source_id — stable identifier across sessions.
    pub source_id: String,
    /// Human-readable stream name (last known).
    #[serde(default)]
    pub name: String,
    /// Stream type (EEG, EXG, etc.).
    #[serde(default)]
    pub stream_type: String,
    /// Channel count.
    #[serde(default)]
    pub channels: usize,
    /// Sample rate in Hz.
    #[serde(default)]
    pub sample_rate: f64,
}

// ── Reembed config ──────────────────────────────────────────────────────────

/// Controls automatic re-embedding behaviour when the embedding model changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ReembedConfig {
    /// Automatically re-embed text labels when the text embedding model changes.
    pub auto_labels: bool,
    /// Automatically re-embed EEG data when the EEG model changes.
    pub auto_eeg: bool,
    /// Automatically re-embed screenshots when the vision model changes.
    pub auto_screenshots: bool,
    /// Number of items to process per batch before yielding.
    pub batch_size: usize,
    /// Milliseconds to sleep between batches (backpressure control).
    pub batch_delay_ms: u64,
    /// Enable background EEG reembedding when the device is idle.
    /// When true, the daemon will start processing un-embedded epochs after
    /// the device has been disconnected for `idle_reembed_delay_secs`.
    /// Embedding pauses immediately when a device reconnects.
    pub idle_reembed_enabled: bool,
    /// Seconds of device inactivity before background reembed starts.
    pub idle_reembed_delay_secs: u64,
    /// Prefer GPU (wgpu/Metal) for background reembedding when available.
    pub idle_reembed_gpu: bool,
    /// GPU float precision: "f16" (default, faster) or "f32" (higher precision).
    pub gpu_precision: String,
    /// Milliseconds to sleep between epochs during background reembed.
    /// Higher values reduce CPU/GPU contention with other daemon tasks.
    pub idle_reembed_throttle_ms: u64,
    /// Skip starting an idle reembed run when system memory usage (used / total)
    /// is above this percent. Avoids OOM'ing the user's machine when other apps
    /// already have heavy RSS. Set to 100 to disable. Re-evaluated each loop tick.
    pub max_resident_memory_percent: u8,
}

fn default_daemon_auto_restart() -> bool {
    true
}
fn default_daemon_restart_timeout() -> u64 {
    10
}

impl Default for ReembedConfig {
    fn default() -> Self {
        Self {
            auto_labels: false,
            auto_eeg: false,
            auto_screenshots: false,
            batch_size: 10,
            batch_delay_ms: 50,
            idle_reembed_enabled: true,
            idle_reembed_delay_secs: 1800, // 30 minutes
            idle_reembed_gpu: true,
            gpu_precision: "f16".into(),
            // Sleep between epochs during background reembed. The previous
            // default (10ms) drove the daemon to ~100% CPU on machines without
            // a discrete GPU; 200ms keeps a typical day's backlog finishing
            // overnight while leaving headroom for foreground work.
            idle_reembed_throttle_ms: 200,
            max_resident_memory_percent: 85,
        }
    }
}

/// In release builds, secrets are always stripped from the JSON (stored in
/// keychain instead).  In debug builds, secrets are kept in JSON to avoid
/// macOS keychain prompts on every `scripts/cli.sh dev` rebuild.
fn skip_secret_in_release(_value: &str) -> bool {
    !cfg!(debug_assertions)
}

pub fn default_storage_format() -> String {
    "auto".into()
}

pub fn default_session_rollover_minutes() -> u32 {
    60
}

pub fn default_tts_preload() -> bool {
    true
}
pub fn default_tts_engine() -> String {
    skill_constants::TTS_ENGINE_DEFAULT.to_string()
}
pub fn default_lsl_idle_timeout_secs() -> Option<u64> {
    Some(120)
}
pub fn default_inference_device() -> String {
    "gpu".into()
}
pub fn default_exg_inference_device() -> String {
    "auto".into()
}
pub fn default_eeg_fft_backend() -> String {
    "auto".into()
}
pub fn default_llm_gpu_layers_saved() -> u32 {
    u32::MAX
}
pub fn default_track_active_window() -> bool {
    false
}
pub fn default_track_input_activity() -> bool {
    true
}
pub fn default_track_file_activity() -> bool {
    false
}
pub fn default_file_retention_days() -> u32 {
    90
}

pub fn default_main_window_auto_fit() -> bool {
    true
}

// ── Do Not Disturb automation ─────────────────────────────────────────────────

pub fn default_dnd_threshold() -> f32 {
    60.0
}
pub fn default_dnd_duration_secs() -> u32 {
    60
}
pub fn default_dnd_exit_duration_secs() -> u32 {
    300
}
pub fn default_dnd_focus_lookback_secs() -> u32 {
    60
}
pub fn default_dnd_mode_identifier() -> String {
    "com.apple.donotdisturb.mode.default".to_owned()
}
pub fn default_dnd_exit_notification() -> bool {
    true
}
pub fn default_dnd_snr_exit_db() -> f32 {
    0.0
}

/// Configuration for the "auto Do Not Disturb when focus is sustained" feature.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DoNotDisturbConfig {
    /// Whether the feature is enabled.  Default: `false`.
    pub enabled: bool,
    /// Focus score (0–100) that must be sustained to activate DND.
    #[serde(default = "default_dnd_threshold")]
    pub focus_threshold: f32,
    /// Seconds focus must remain above the threshold before DND activates.
    #[serde(default = "default_dnd_duration_secs")]
    pub duration_secs: u32,
    /// Seconds the focus score must remain *below* the threshold before DND
    /// is cleared.
    #[serde(default = "default_dnd_exit_duration_secs")]
    pub exit_duration_secs: u32,
    /// Lookback window in seconds.
    #[serde(default = "default_dnd_focus_lookback_secs")]
    pub focus_lookback_secs: u32,
    /// The focus mode identifier to activate.
    #[serde(default = "default_dnd_mode_identifier")]
    pub focus_mode_identifier: String,
    /// Whether to send an OS notification when focus mode is deactivated.
    #[serde(default = "default_dnd_exit_notification")]
    pub exit_notification: bool,
    /// SNR threshold (dB) below which focus mode is forcibly deactivated.
    /// Default: 0.0 dB.
    #[serde(default = "default_dnd_snr_exit_db")]
    pub snr_exit_db: f32,
    /// Enable system-wide grayscale display when DND activates (macOS only).
    /// Default: `false` — the default focus action is Do Not Disturb only.
    #[serde(default)]
    pub grayscale: bool,
}

impl Default for DoNotDisturbConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            focus_threshold: default_dnd_threshold(),
            duration_secs: default_dnd_duration_secs(),
            exit_duration_secs: default_dnd_exit_duration_secs(),
            focus_lookback_secs: default_dnd_focus_lookback_secs(),
            focus_mode_identifier: default_dnd_mode_identifier(),
            exit_notification: default_dnd_exit_notification(),
            snr_exit_db: default_dnd_snr_exit_db(),
            grayscale: false,
        }
    }
}

impl Default for UserSettings {
    fn default() -> Self {
        Self {
            paired: Vec::new(),
            preferred_id: None,
            filter_config: FilterConfig::default(),
            embedding_overlap_secs: EMBEDDING_OVERLAP_SECS,
            data_dir: None,
            label_shortcut: default_label_shortcut(),
            search_shortcut: default_search_shortcut(),
            settings_shortcut: default_settings_shortcut(),
            calibration_shortcut: default_calibration_shortcut(),
            help_shortcut: default_help_shortcut(),
            history_shortcut: default_history_shortcut(),
            api_shortcut: default_api_shortcut(),
            theme_shortcut: default_theme_shortcut(),
            focus_timer_shortcut: default_focus_timer_shortcut(),
            chat_shortcut: default_chat_shortcut(),
            compare_shortcut: default_compare_shortcut(),
            calibration: CalibrationConfig::default(),
            calibration_profiles: Vec::new(),
            active_calibration_id: String::new(),
            onboarding_complete: false,
            onboarding_completed_version: 0,
            theme: default_theme(),
            language: String::new(),
            daily_goal_min: default_daily_goal_min(),
            goal_notified_date: String::new(),
            text_embedding_model: default_embedding_model(),
            label_index_backend: default_label_index_backend(),
            text_embedding_rlx_device: default_text_embedding_rlx_device(),
            text_embedding_rlx_max_seq: default_text_embedding_rlx_max_seq(),
            hooks: Vec::new(),
            ws_host: default_ws_host(),
            ws_port: default_ws_port(),
            api_token: String::new(),
            hf_endpoint: default_hf_endpoint(),
            update_check_interval_secs: default_update_check_interval(),
            openbci: OpenBciConfig::default(),
            device_api: DeviceApiConfig::default(),
            neutts: NeuttsConfig::default(),
            tts_engine: default_tts_engine(),
            tts_model: String::new(),
            tts_voice: String::new(),
            tts_preload: default_tts_preload(),
            track_active_window: default_track_active_window(),
            track_input_activity: default_track_input_activity(),
            track_file_activity: default_track_file_activity(),
            file_patterns: Vec::new(),
            file_exclude_patterns: Vec::new(),
            file_retention_days: default_file_retention_days(),
            track_clipboard: false,
            track_calendar: false,
            main_window_auto_fit: default_main_window_auto_fit(),
            do_not_disturb: DoNotDisturbConfig::default(),
            last_seen_whats_new_version: String::new(),
            ui_scale_pct: default_ui_scale_pct(),
            llm: LlmConfig::default(),
            asr: AsrConfig::default(),
            accent_color: default_accent_color(),
            high_contrast: false,
            glass: default_glass(),
            discard_unworn: false,
            storage_format: default_storage_format(),
            lossless_recording: false,
            companion_devices: Vec::new(),
            auto_connect_off: Vec::new(),
            montages: skill_data::montage::MontageSettings::default(),
            ssvep: ssvep::SsvepSettings::default(),
            time_check: TimeCheckConfig::default(),
            session_rollover_minutes: default_session_rollover_minutes(),
            screenshot: ScreenshotConfig::default(),
            sleep: SleepConfig::default(),
            scanner: ScannerConfig::default(),
            location_enabled: false,
            location_ip_lookup: false,
            iroh_logs: false,
            log: LogConfig::default(),
            lsl_auto_connect: false,
            lsl_paired_streams: vec![],
            lsl_idle_timeout_secs: default_lsl_idle_timeout_secs(),
            inference_device: default_inference_device(),
            llm_gpu_layers_saved: default_llm_gpu_layers_saved(),
            llm_rlx_device_saved: String::new(),
            exg_inference_device: default_exg_inference_device(),
            eeg_fft_backend: default_eeg_fft_backend(),
            exg_auto_download_weights: false,
            reembed: ReembedConfig::default(),
            daemon_auto_restart: default_daemon_auto_restart(),
            daemon_restart_timeout_secs: default_daemon_restart_timeout(),
        }
    }
}

fn default_brainmaster_model() -> String {
    "atlantis4".to_string()
}

/// `(mtime, len)` stamp used to invalidate the parse cache.
type SettingsStamp = (std::time::SystemTime, u64);

fn settings_stamp(path: &Path) -> Option<SettingsStamp> {
    let md = std::fs::metadata(path).ok()?;
    Some((md.modified().ok()?, md.len()))
}

#[allow(clippy::type_complexity)]
static SETTINGS_CACHE: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<PathBuf, (SettingsStamp, UserSettings)>>,
> = std::sync::OnceLock::new();

/// Parsed `settings.json`, memoised against the file's `(mtime, len)`.
///
/// [`load_settings`] reads, parses and runs migrations on every call, and it
/// sits on hot paths: the screenshot capture loop polls it about once a second,
/// the embed loop once per job, and there are 60+ call sites in the daemon
/// alone. Validating a cheap `stat` against the cached stamp turns nearly all
/// of those into a clone.
///
/// Invalidation is keyed on the file rather than an in-process generation
/// counter because the app and a standalone daemon can be separate processes
/// writing the same file — an in-memory-only scheme would go stale across
/// them. `len` is carried alongside `mtime` so an edit that lands within the
/// same timestamp tick is still noticed.
pub fn load_settings(skill_dir: &Path) -> UserSettings {
    let path = settings_path(skill_dir);

    if let Some(stamp) = settings_stamp(&path) {
        if let Ok(cache) = SETTINGS_CACHE.get_or_init(Default::default).lock() {
            if let Some((cached_stamp, cached)) = cache.get(&path) {
                if *cached_stamp == stamp {
                    return cached.clone();
                }
            }
        }
    }

    let s = load_settings_from(&path);

    // Re-stat after loading: the loader rewrites the file when a migration
    // applies, so a stamp taken beforehand can already be stale.
    if let Some(stamp) = settings_stamp(&path) {
        if let Ok(mut cache) = SETTINGS_CACHE.get_or_init(Default::default).lock() {
            cache.insert(path, (stamp, s.clone()));
        }
    }
    s
}

fn load_settings_from(path: &Path) -> UserSettings {
    let path = path.to_path_buf();
    let mut s: UserSettings = skill_data::util::load_json_or_default(&path);
    let mut json_dirty = false;

    // ── Shortcut migrations ──────────────────────────────────────────────
    if s.search_shortcut == "CmdOrCtrl+Shift+F" {
        s.search_shortcut = default_search_shortcut();
    }
    if s.settings_shortcut == "CmdOrCtrl+Shift+S" {
        s.settings_shortcut = default_settings_shortcut();
    }

    // ── Calibration migration: 3abfaf60 moved calibration ownership to the
    // daemon and deleted the backfill that ran in the old app
    // (v0.0.121, the Tauri app's setup.rs). Nothing re-established it
    // daemon-side. Restore it where settings are now loaded. In-memory only,
    // deliberately — this re-applies on every load and lands on disk
    // incidentally, the first time any route calls modify_settings_blocking,
    // matching the shortcut migrations directly above.
    if s.calibration_profiles.is_empty() {
        s.calibration_profiles = vec![CalibrationProfile::from_legacy(&s.calibration)];
    }
    if s.active_calibration_id.is_empty() {
        s.active_calibration_id = s.calibration_profiles.first().map(|p| p.id.clone()).unwrap_or_default();
    }

    // ── Idle re-embed throttle migration ─────────────────────────────────
    // The original default was 10 ms, which kept the encoder running flat
    // out and pinned a core to ~100% on machines without a fast GPU. The new
    // default is 200 ms. We can't tell whether a user-saved 10 was an
    // explicit choice or just the previous default, but anyone who set 10
    // intentionally was almost certainly hitting the same CPU complaint —
    // so promote the value either way and re-save so the migration sticks.
    if s.reembed.idle_reembed_throttle_ms == 10 {
        tracing::info!("[settings] migrating idle_reembed_throttle_ms 10 -> 200 (CPU-pinning legacy default)");
        s.reembed.idle_reembed_throttle_ms = 200;
        json_dirty = true;
    }

    // ── Secret migration: plaintext JSON → system keychain ───────────────
    //
    // If the JSON file still contains non-empty secret values (from a
    // pre-keychain build), migrate them into the system keychain and
    // re-save settings so the plaintext is stripped from disk.
    let migrated = keychain::migrate_plaintext_secrets(&Secrets {
        api_token: s.api_token.clone(),
        emotiv_client_id: s.device_api.emotiv_client_id.clone(),
        emotiv_client_secret: s.device_api.emotiv_client_secret.clone(),
        idun_api_token: s.device_api.idun_api_token.clone(),
        oura_access_token: s.device_api.oura_access_token.clone(),
        oura_ring_key: s.device_api.oura_ring_key.clone(),
        neurosity_email: s.device_api.neurosity_email.clone(),
        neurosity_password: s.device_api.neurosity_password.clone(),
        neurosity_device_id: s.device_api.neurosity_device_id.clone(),
    });
    if migrated || json_dirty {
        // Re-save without the secret fields (skip_serializing takes care of it).
        if let Ok(json) = serde_json::to_string_pretty(&s) {
            let _ = std::fs::write(&path, &json);
        }
    }

    // Secrets are deliberately **not** hydrated here.  Loading every secret at
    // startup triggers one macOS keychain prompt per item per process whenever
    // the binary's code signature changes (i.e. on every release upgrade), and
    // `load_settings` is called by both the app and the daemon during
    // boot.  Callers that actually need a secret read it on demand from
    // `keychain::get_*`, so a prompt only appears when the user initiates an
    // action that requires that specific secret.
    //
    // In debug builds, secrets stay as loaded from the JSON file (the JSON
    // round-trip is preserved by `skip_secret_in_release` returning false).

    s
}

/// Save only the secret fields to the system keychain.
///
/// Call this from the app whenever a secret is updated, instead of
/// relying on the JSON settings file.
pub fn save_secrets_from_settings(settings: &UserSettings) {
    keychain::save_secrets(&Secrets {
        api_token: settings.api_token.clone(),
        emotiv_client_id: settings.device_api.emotiv_client_id.clone(),
        emotiv_client_secret: settings.device_api.emotiv_client_secret.clone(),
        idun_api_token: settings.device_api.idun_api_token.clone(),
        oura_access_token: settings.device_api.oura_access_token.clone(),
        oura_ring_key: settings.device_api.oura_ring_key.clone(),
        neurosity_email: settings.device_api.neurosity_email.clone(),
        neurosity_password: settings.device_api.neurosity_password.clone(),
        neurosity_device_id: settings.device_api.neurosity_device_id.clone(),
    });
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests;
