// SPDX-License-Identifier: GPL-3.0-only
//! Shared daemon state type.

/// Type alias for the persistent BLE discovery cache.
/// Maps `"ble:<uuid>"` → `(local_name, rssi, last_seen_unix_secs)`.
///
/// A concurrent map: the BLE listener writes it on every advertisement while
/// discovery and connect routes read it, without a lock between them.
pub type BleDeviceCache = Arc<BBTreeMap<String, (Option<String>, i16, u64)>>;

/// Type alias for BLE devices identified by an advertised service UUID.
/// Maps `"ble:<uuid>"` → device-kind tag (e.g. `"vital"`).
///
/// Name matching cannot identify every headset: Vital Neuro stores its name on
/// the unit and lets the owner change it, so the advertised service is the only
/// reliable discriminator.  The BLE listener records what it saw here, and both
/// discovery and connect routing consult it before falling back to the name.
pub type BleServiceKinds = Arc<BBTreeMap<String, &'static str>>;

use bbtree::BBTreeMap;
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{atomic::AtomicBool, Arc, Mutex},
};

use tokio::sync::{broadcast, oneshot};

use skill_daemon_common::{
    DeviceLogEntry, DiscoveredDeviceResponse, EventEnvelope, ScannerCortexConfigRequest, ScannerWifiConfigRequest,
    StatusResponse,
};
use skill_iroh::{IrohPeerMap, IrohRuntimeState};
use skill_iroh::{SharedDeviceEventTx, SharedIrohAuth, SharedIrohRuntime};
use skill_settings::{HookRule, LslPairedStream};

#[cfg(feature = "llm")]
use skill_llm::{LlmConfig, LlmLogBuffer, LlmStateCell};

use crate::reconnect_state::ReconnectState;
use crate::session_handle::SessionHandle;
use crate::text_embedder::SharedTextEmbedder;
use crate::tracker::DaemonTracker;
use skill_label_index::LabelIndexState;

/// Observable snapshot of the idle-reembed background loop.
#[derive(Clone, Default, Debug, serde::Serialize)]
pub struct IdleReembedStatus {
    /// Whether the idle reembed loop is currently processing epochs.
    pub active: bool,
    /// Seconds since the device was last connected (idle duration).
    pub idle_secs: u64,
    /// How many seconds of idle time are required before reembed starts.
    pub delay_secs: u64,
    /// Total epochs that need embedding in the current run.
    pub total: u64,
    /// Epochs completed so far in the current run.
    pub done: u64,
    /// Current day directory being processed (e.g. "20260415").
    pub current_day: String,
    /// Whether the loop is deferring work because system memory usage exceeds
    /// `ReembedConfig::max_resident_memory_percent`. UI surfaces this so the
    /// user knows why a run that "should" be active isn't.
    pub memory_throttled: bool,
    /// Last sampled system memory usage percent (used / total). 0 when unread.
    pub memory_percent: u8,
    /// Seconds remaining on the "no-progress" backoff. 0 when no backoff is
    /// active. UI surfaces this so the user knows why the loop appears idle
    /// even though epochs still need embedding.
    pub backoff_secs_remaining: u64,
    /// Human-readable reason for the current backoff (empty when none).
    pub backoff_reason: String,
}

/// Shared application state threaded through all axum handlers.
#[derive(Clone)]
pub struct AppState {
    pub auth_token: Arc<Mutex<String>>,
    pub events_tx: broadcast::Sender<EventEnvelope>,
    pub tracker: Arc<Mutex<DaemonTracker>>,
    pub status: Arc<Mutex<StatusResponse>>,
    pub devices: Arc<Mutex<Vec<DiscoveredDeviceResponse>>>,
    pub scanner_running: Arc<Mutex<bool>>,
    /// Persistent BLE discovery cache: ble_id → (local_name, rssi, last_seen_secs).
    /// Updated by the event-driven BLE listener; read each scanner tick.
    pub ble_device_cache: BleDeviceCache,
    /// Device kinds recognised from an advertised service UUID: ble_id → kind.
    /// Populated alongside `ble_device_cache` by the BLE listener.
    pub ble_service_kinds: BleServiceKinds,
    /// Set to `true` while a BLE device is actively connecting.
    /// The BLE listener task stops scanning when this is set so that only one
    /// `CBCentralManager` is scanning at a time — having two concurrent scans
    /// Rolling log of all daemon tracing output.
    /// Tuple is `(next_sequence_number, lines)` where each line is `"<seq>\t<text>"`.
    pub app_log: Arc<Mutex<(u64, VecDeque<String>)>>,
    pub scanner_stop_tx: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    pub scanner_wifi_config: Arc<Mutex<ScannerWifiConfigRequest>>,
    pub scanner_cortex_config: Arc<Mutex<ScannerCortexConfigRequest>>,
    pub device_log: Arc<Mutex<VecDeque<DeviceLogEntry>>>,
    /// Base directory for user skill data (sessions, labels, embeddings).
    pub skill_dir: Arc<Mutex<PathBuf>>,
    /// Hook rules (daemon-authoritative).
    pub hooks: Arc<Mutex<Vec<HookRule>>>,
    /// Remote-access iroh auth store (phone pairing, TOTP, client registry).
    pub iroh_auth: SharedIrohAuth,
    /// Live state of the remote-access iroh tunnel (online flag, endpoint_id, …).
    pub iroh_runtime: SharedIrohRuntime,
    /// Maps local TCP source port → iroh peer endpoint_id for axum middleware.
    pub iroh_peer_map: IrohPeerMap,
    /// Sender half of the device-proxy event channel consumed by the session runner.
    pub iroh_device_tx: SharedDeviceEventTx,
    /// rlsl-iroh sink endpoint id when running.
    pub lsl_iroh_endpoint_id: Arc<Mutex<Option<String>>>,
    pub lsl_auto_connect: Arc<Mutex<bool>>,
    pub lsl_paired_streams: Arc<Mutex<Vec<LslPairedStream>>>,
    pub lsl_idle_timeout_secs: Arc<Mutex<Option<u64>>>,
    pub lsl_virtual_source: Arc<Mutex<Option<skill_lsl::VirtualLslSource>>>,
    /// Latest device-health verdict, refreshed by the status monitor
    /// (`skill_daemon_common::device_health`). Read by chat to warn the user.
    pub device_health: Arc<Mutex<skill_daemon_common::device_health::DeviceHealth>>,
    /// Fingerprint of the device issues the last chat reply explained in full;
    /// while unchanged, replies carry a one-line reminder instead.
    pub device_health_notified: Arc<Mutex<String>>,
    pub track_active_window: Arc<AtomicBool>,
    pub track_input_activity: Arc<AtomicBool>,
    pub track_file_activity: Arc<AtomicBool>,
    /// Monotonically increasing counter bumped whenever settings are saved.
    /// Used by background threads to detect hot-reload.
    pub settings_generation: Arc<std::sync::atomic::AtomicU64>,
    /// Latest EEG band power snapshot (~4 Hz update from session runner).
    pub latest_bands: Arc<Mutex<Option<serde_json::Value>>>,
    /// Multi-token auth store.
    pub token_store: Arc<Mutex<crate::auth::TokenStore>>,
    pub llm_status: Arc<Mutex<String>>,
    /// Why the last start of the LLM server failed, until one succeeds
    /// (reported as the status's `start_error`).
    pub llm_start_error: Arc<Mutex<Option<String>>>,
    pub llm_model_name: Arc<Mutex<String>>,
    #[cfg(not(feature = "llm"))]
    pub llm_mmproj_name: Arc<Mutex<Option<String>>>,
    #[cfg(not(feature = "llm"))]
    pub llm_logs: Arc<Mutex<Vec<serde_json::Value>>>,
    pub llm_catalog: Arc<Mutex<skill_llm::catalog::LlmCatalog>>,
    pub llm_downloads: Arc<BBTreeMap<String, Arc<Mutex<skill_llm::catalog::DownloadProgress>>>>,
    #[cfg(feature = "llm")]
    pub llm_config: Arc<Mutex<LlmConfig>>,
    #[cfg(feature = "llm")]
    pub llm_log_buffer: LlmLogBuffer,
    #[cfg(feature = "llm")]
    pub llm_state_cell: LlmStateCell,
    /// Active OpenBCI session handle (cancel sender).
    pub session_handle: Arc<Mutex<Option<SessionHandle>>>,
    /// Shared EXG model status (download progress, encoder state, etc.).
    pub exg_model_status: Arc<Mutex<skill_eeg::eeg_model_config::EegModelStatus>>,
    /// Cancel flag for the EXG weights download thread.
    pub exg_download_cancel: Arc<AtomicBool>,
    /// Cancel flag for the background idle reembed task.
    /// Set to `true` when a device connects to immediately pause reembedding.
    pub idle_reembed_cancel: Arc<AtomicBool>,
    /// Observable state for the idle reembed background loop.
    pub idle_reembed_state: Arc<Mutex<IdleReembedStatus>>,
    /// Daemon-owned HNSW indices for label search (text, context, EEG).
    pub label_index: Arc<LabelIndexState>,
    /// Reconnect state machine (daemon-authoritative).
    pub reconnect: Arc<Mutex<ReconnectState>>,
    /// Shared text embedder (nomic-embed-text-v1.5) used for labels, hooks,
    /// screenshot OCR, and screenshot search.
    pub text_embedder: SharedTextEmbedder,
    /// When `false` (default), iroh/Quinn/relay logs are suppressed.
    pub iroh_logs_enabled: Arc<AtomicBool>,
    /// When `true`, background work (screenshot capture, OCR backfill, idle
    /// re-embed, auto-scanner, auto-connect) is paused.  Used by E2E tests
    /// to get a stable daemon state.  Only settable via `POST /v1/test/begin`
    /// in debug builds.
    pub test_mode: Arc<AtomicBool>,
    /// Readiness flag: set to `true` once all startup init is complete
    /// (HNSW indices loaded, text embedder lazy-inited, etc.).
    pub ready: Arc<AtomicBool>,
    /// Cancel sender for the active daemon-driven calibration session.
    /// `Some` when a session is running; routes send `()` to cancel.
    pub calibration_cancel: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    /// Guard flag: `true` while a calibration task is alive.  Cleared only
    /// by the task itself on exit, preventing races where `cancel_session`
    /// + immediate `spawn_session` starts a duplicate.
    pub calibration_running: Arc<AtomicBool>,
    /// Observable snapshot of the current calibration session phase.
    pub calibration_phase: Arc<Mutex<CalibrationPhaseSnapshot>>,
    /// Short-lived pairing codes for browser extension setup.
    /// Maps code → (auth_token, expires_unix_secs).
    pub pairing_codes: Arc<Mutex<HashMap<String, (String, u64)>>>,
    /// In-memory runtime state for the validation/research-instrument scheduler:
    /// per-channel snoozes and "disable today" gates.  Persistent config lives
    /// in `~/.skill/validation.sqlite`; this struct only holds ephemeral state
    /// that should reset on daemon restart.
    pub validation_runtime: Arc<Mutex<skill_data::validation_store::ValidationRuntime>>,
    /// Heartbeat registry for daemon background tasks.
    ///
    /// Keyed by the static task id used in `/v1/activity` (e.g. "device-scanner",
    /// "idle-reembed"). Each tick a task records `last_tick_unix_ms` and
    /// `last_duration_ms`, so the activity panel can show "last ran 2s ago"
    /// without per-tick logging or polling. Adding the key here is also what
    /// makes a new background loop visible to the manifest — preventing the
    /// drift we'd otherwise get when someone adds a worker but forgets to
    /// edit the `/v1/activity` route.
    pub task_heartbeats: Arc<BBTreeMap<&'static str, TaskHeartbeat>>,
    /// The SSVEP run, if one is going (see [`crate::ssvep`]).
    pub ssvep: Arc<crate::ssvep::SsvepHub>,
}

/// Per-task heartbeat record. Updated by background workers; read by
/// `/v1/activity` and the `activity-state` WebSocket broadcast.
#[derive(Clone, Default, Debug, serde::Serialize)]
pub struct TaskHeartbeat {
    /// Unix-ms timestamp of the most recent tick. `0` until the first tick.
    pub last_tick_unix_ms: u64,
    /// Duration of the most recent tick in ms. Useful for spotting tasks
    /// that are quietly slow (long serial-port enumerations, embed batches).
    pub last_duration_ms: u64,
    /// Number of ticks recorded since daemon start.
    pub tick_count: u64,
    /// Last time we broadcast an `activity-state` WS event for this task.
    /// Internal — used to enforce `min_broadcast_interval_ms` and *not*
    /// serialised to the API (renames in JSON would be a no-op anyway since
    /// callers don't need this).
    #[serde(skip)]
    pub last_broadcast_unix_ms: u64,
}

/// Observable state of the daemon-driven calibration session.
#[derive(Clone, Default, Debug, serde::Serialize, serde::Deserialize)]
pub struct CalibrationPhaseSnapshot {
    /// "idle", "action", "break", "done"
    pub kind: String,
    /// Index into the profile's action list (for "action" kind).
    pub action_index: usize,
    /// 1-based loop counter.
    pub loop_number: u32,
    /// Seconds remaining in the current countdown.
    pub countdown: u32,
    /// Total seconds for the current phase.
    pub total_secs: u32,
    /// Whether a calibration session is currently running.
    pub running: bool,
    /// Profile ID of the running session.
    pub profile_id: String,
    /// Profile name of the running session.
    pub profile_name: String,
}

impl AppState {
    /// Broadcast an event to all connected WebSocket clients.
    ///
    /// This is the canonical way to push state changes to the UI.  Failures
    /// (no subscribers) are silently ignored.
    pub fn broadcast(&self, event_type: &str, payload: impl serde::Serialize) {
        let _ = self.events_tx.send(EventEnvelope {
            r#type: event_type.to_string(),
            ts_unix_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            correlation_id: None,
            payload: serde_json::to_value(payload).unwrap_or_default(),
        });
    }

    pub fn new(auth_token: String, skill_dir: PathBuf) -> Self {
        let (events_tx, _) = broadcast::channel(4096);
        let settings = skill_settings::load_settings(&skill_dir);
        let token_store = crate::auth::TokenStore::load(&skill_dir);
        let hooks = settings.hooks.clone();
        let mut llm_catalog = skill_llm::catalog::LlmCatalog::load(&skill_dir);
        // Augment with locally-discovered models (LM Studio / Ollama / … GGUFs)
        // per the user's discovery settings. Local/offline scan — no egress.
        llm_catalog.apply_discovery(&settings.llm.discovery);
        #[cfg(feature = "llm")]
        let llm_config = settings.llm.clone();
        Self {
            auth_token: Arc::new(Mutex::new(auth_token)),
            events_tx,
            tracker: Arc::new(Mutex::new(DaemonTracker::default())),
            status: Arc::new(Mutex::new(StatusResponse {
                state: "disconnected".to_string(),
                ..Default::default()
            })),
            devices: Arc::new(Mutex::new(Vec::new())),
            scanner_running: Arc::new(Mutex::new(false)),
            ble_device_cache: Arc::new(BBTreeMap::new()),
            ble_service_kinds: Arc::new(BBTreeMap::new()),
            app_log: Arc::new(Mutex::new((0, VecDeque::with_capacity(512)))),
            scanner_stop_tx: Arc::new(Mutex::new(None)),
            scanner_wifi_config: Arc::new(Mutex::new(ScannerWifiConfigRequest {
                wifi_shield_ip: String::new(),
                galea_ip: String::new(),
            })),
            scanner_cortex_config: Arc::new(Mutex::new(ScannerCortexConfigRequest {
                emotiv_client_id: String::new(),
                emotiv_client_secret: String::new(),
            })),
            device_log: Arc::new(Mutex::new(VecDeque::with_capacity(256))),
            skill_dir: Arc::new(Mutex::new(skill_dir.clone())),
            hooks: Arc::new(Mutex::new(hooks)),
            iroh_auth: Arc::new(Mutex::new(skill_iroh::IrohAuthStore::open(&skill_dir))),
            iroh_runtime: Arc::new(Mutex::new(IrohRuntimeState::default())),
            iroh_peer_map: skill_iroh::new_peer_map(),
            iroh_device_tx: Arc::new(Mutex::new(None)),
            lsl_iroh_endpoint_id: Arc::new(Mutex::new(None)),
            lsl_auto_connect: Arc::new(Mutex::new(settings.lsl_auto_connect)),
            lsl_paired_streams: Arc::new(Mutex::new(settings.lsl_paired_streams.clone())),
            lsl_idle_timeout_secs: Arc::new(Mutex::new(settings.lsl_idle_timeout_secs)),
            lsl_virtual_source: Arc::new(Mutex::new(None)),
            device_health: Arc::new(Mutex::new(Default::default())),
            device_health_notified: Arc::new(Mutex::new(String::new())),
            track_active_window: Arc::new(AtomicBool::new(settings.track_active_window)),
            track_input_activity: Arc::new(AtomicBool::new(settings.track_input_activity)),
            track_file_activity: Arc::new(AtomicBool::new(settings.track_file_activity)),
            settings_generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            latest_bands: Arc::new(Mutex::new(None)),
            token_store: Arc::new(Mutex::new(token_store)),
            llm_status: Arc::new(Mutex::new("stopped".to_string())),
            llm_start_error: Arc::new(Mutex::new(None)),
            llm_model_name: Arc::new(Mutex::new(String::new())),
            #[cfg(not(feature = "llm"))]
            llm_mmproj_name: Arc::new(Mutex::new(None)),
            #[cfg(not(feature = "llm"))]
            llm_logs: Arc::new(Mutex::new(Vec::new())),
            llm_catalog: Arc::new(Mutex::new(llm_catalog)),
            llm_downloads: Arc::new(BBTreeMap::new()),
            #[cfg(feature = "llm")]
            llm_config: Arc::new(Mutex::new(llm_config)),
            #[cfg(feature = "llm")]
            llm_log_buffer: skill_llm::new_log_buffer(),
            #[cfg(feature = "llm")]
            llm_state_cell: skill_llm::new_state_cell(),
            session_handle: Arc::new(Mutex::new(None)),
            exg_model_status: Arc::new(Mutex::new(skill_eeg::eeg_model_config::EegModelStatus::default())),
            exg_download_cancel: Arc::new(AtomicBool::new(false)),
            idle_reembed_cancel: Arc::new(AtomicBool::new(false)),
            idle_reembed_state: Arc::new(Mutex::new(IdleReembedStatus::default())),
            label_index: {
                let idx = LabelIndexState::new();
                if let Some(backend) = skill_label_index::LabelIndexBackend::parse(&settings.label_index_backend) {
                    idx.set_preferred_backend(backend);
                }
                Arc::new(idx)
            },
            reconnect: Arc::new(Mutex::new(ReconnectState::default())),
            text_embedder: {
                let te = SharedTextEmbedder::new();
                if !settings.text_embedding_model.is_empty() {
                    te.set_model_code(&settings.text_embedding_model);
                }
                if !settings.text_embedding_rlx_device.is_empty() {
                    te.set_rlx_device(&settings.text_embedding_rlx_device);
                }
                te.set_rlx_max_seq(settings.text_embedding_rlx_max_seq);
                te
            },
            iroh_logs_enabled: Arc::new(AtomicBool::new(settings.iroh_logs)),
            test_mode: Arc::new(AtomicBool::new(false)),
            ready: Arc::new(AtomicBool::new(false)),
            calibration_cancel: Arc::new(Mutex::new(None)),
            calibration_running: Arc::new(AtomicBool::new(false)),
            calibration_phase: Arc::new(Mutex::new(CalibrationPhaseSnapshot::default())),
            pairing_codes: Arc::new(Mutex::new(HashMap::new())),
            validation_runtime: Arc::new(Mutex::new(skill_data::validation_store::ValidationRuntime::default())),
            task_heartbeats: Arc::new(BBTreeMap::new()),
            ssvep: Arc::new(crate::ssvep::SsvepHub::default()),
        }
    }

    /// Like [`Self::new`], but installs a noop text embedder that never loads
    /// model weights. Unit tests must use this — on macOS, a real Metal/MPS
    /// embed can abort the whole process on known reshape bugs.
    pub fn new_for_tests(auth_token: String, skill_dir: PathBuf) -> Self {
        let mut state = Self::new(auth_token, skill_dir);
        state.text_embedder = SharedTextEmbedder::new_noop();
        state
    }

    /// Record a heartbeat for a background task. Call once per tick after
    /// the work for that tick completes. `duration_ms` is how long this tick
    /// took; pass 0 if not measured.
    ///
    /// Also broadcasts an `activity-state` WebSocket event, throttled to at
    /// most one event per task every `MIN_BROADCAST_INTERVAL_MS` (default 5s)
    /// — so a 1s loop emits ~once every 5s and a future 100ms loop wouldn't
    /// flood the bus. The 1st tick always broadcasts so the UI gets immediate
    /// feedback when a task wakes up.
    pub fn record_task_heartbeat(&self, task_id: &'static str, duration_ms: u64) {
        const MIN_BROADCAST_INTERVAL_MS: u64 = 5_000;

        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;

        // The first tick inserts this and always broadcasts; later ticks
        // update the stored entry in place and time-throttle.
        let first = TaskHeartbeat {
            last_tick_unix_ms: now_ms,
            last_duration_ms: duration_ms,
            tick_count: 1,
            last_broadcast_unix_ms: now_ms,
        };
        let (tick_count, should_broadcast) =
            match self.task_heartbeats.update_or_insert(task_id, first, |_, entry, _| {
                entry.last_tick_unix_ms = now_ms;
                entry.last_duration_ms = duration_ms;
                entry.tick_count = entry.tick_count.saturating_add(1);
                let broadcast = entry.last_broadcast_unix_ms == 0
                    || now_ms.saturating_sub(entry.last_broadcast_unix_ms) >= MIN_BROADCAST_INTERVAL_MS;
                if broadcast {
                    entry.last_broadcast_unix_ms = now_ms;
                }
                (entry.tick_count, broadcast)
            }) {
                Ok(Some(updated)) => updated,
                Ok(None) => (1, true),
                Err(_) => return,
            };

        if should_broadcast {
            self.broadcast(
                "activity-state",
                serde_json::json!({
                    "task_id": task_id,
                    "last_tick_unix_ms": now_ms,
                    "last_duration_ms": duration_ms,
                    "tick_count": tick_count,
                }),
            );
        }
    }
}
