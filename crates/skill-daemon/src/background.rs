// SPDX-License-Identifier: GPL-3.0-only
//! Daemon background tasks: skills sync, auto-scanner.
//!
//! Previously lived in the Tauri builds' `background.rs`.  Now daemon-authoritative.

use std::time::Duration;

use tracing::info;

use crate::routes::settings_io::{load_user_settings, patch_user_settings_sync};
use crate::state::AppState;

/// The language the daemon's notifications are in: the one saved in the
/// settings, else the one the app (in this process) shows.
pub(crate) fn notice_language(state: &AppState) -> String {
    let saved = load_user_settings(state).language;
    if saved.is_empty() {
        skill_i18n::language()
    } else {
        saved
    }
}

/// A notification's words (`key`, `{name}`s filled) in `lang`.
pub(crate) fn notice(key: &str, args: &[(&str, &str)], lang: &str) -> String {
    skill_i18n::tf_in(lang, key, args)
}

/// Spawn all daemon background tasks.
pub fn spawn_all(state: AppState) {
    spawn_skills_sync(state.clone());
    crate::dnd::spawn(state.clone());
    spawn_auto_scanner(state.clone());
    spawn_auto_connect(state.clone());
    spawn_exg_weights_autofetch(state.clone());
    spawn_calibration_auto_start(state.clone());
    spawn_screenshot_worker(state.clone());
    spawn_weekly_digest(state.clone());
    spawn_fatigue_monitor(state.clone());
    // The Ask box's related questions: their model and vectors ready early.
    crate::routes::related::prewarm(state.clone());
    spawn_daily_brain_report(state);
}

/// Fetch EXG encoder weights when the embed worker reports them missing.
///
/// The worker can detect the gap but not close it: it runs on a plain thread
/// holding only the event bus, while the download machinery
/// (`trigger_weights_download` → progress/completion events, cancellation)
/// hangs off `AppState`. So the worker reports `ExgWeightsMissing` and this
/// task acts on it — but only when the user opted in via
/// `exg_auto_download_weights`, because the default backend is a
/// 380M-parameter model and it should not arrive unasked.
fn spawn_exg_weights_autofetch(state: AppState) {
    tokio::spawn(async move {
        let mut rx = state.events_tx.subscribe();
        loop {
            let ev = match rx.recv().await {
                Ok(ev) => ev,
                // A slow consumer only misses events; keep listening.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            };
            if ev.r#type != "ExgWeightsMissing" {
                continue;
            }
            if !load_user_settings(&state).exg_auto_download_weights {
                info!(
                    "[exg] encoder weights missing — auto-download is off; enable it in Settings or download manually"
                );
                continue;
            }
            info!("[exg] encoder weights missing — auto-download enabled, fetching");
            // The route no-ops while a download is already in flight, so a
            // burst of these events cannot stack concurrent downloads.
            let _ =
                crate::routes::settings_exg::trigger_weights_download_impl(axum::extract::State(state.clone())).await;
        }
    });
}

fn spawn_calibration_auto_start(state: AppState) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1200)).await;
        let settings = load_user_settings(&state);
        let active_id = &settings.active_calibration_id;
        let auto_start_id = settings
            .calibration_profiles
            .iter()
            .find(|p| p.id == *active_id && p.auto_start)
            .map(|p| p.id.clone());
        if let Some(id) = auto_start_id {
            info!("[calibration] auto-start profile: {id}");
            state.broadcast("calibration-auto-start", serde_json::json!({"profile_id": id}));
        }
    });
}

fn spawn_auto_connect(state: AppState) {
    tokio::spawn(async move {
        connect_at_start(&state).await;
        crate::auto_connect::watch(state).await;
    });
}

/// The preferred device (or the first discovered, paired then), once.
async fn connect_at_start(state: &AppState) {
    // Wait for scanner to start discovering devices.
    tokio::time::sleep(Duration::from_millis(900)).await;

    let settings = load_user_settings(state);
    let automatic = |id: &str| {
        !settings
            .auto_connect_off
            .iter()
            .any(|off| skill_daemon_common::ble_id::same_device(off, id))
    };
    let preferred = settings
        .preferred_id
        .clone()
        .filter(|id| automatic(id))
        .or_else(|| settings.paired.iter().map(|d| d.id.clone()).find(|id| automatic(id)));
    // One that advertises is connected to as it turns up (`auto_connect`);
    // all told not to be, none is.
    if preferred.as_ref().is_some_and(|id| id.starts_with("ble:")) || preferred.is_none() && !settings.paired.is_empty()
    {
        return;
    }

    let preferred_id = match preferred {
        Some(id) => id,
        None => {
            // No paired/preferred device — wait for the scanner to discover one
            // and auto-pair it.  Prefer BLE EEG devices over other transports.
            info!("[auto-connect] no paired device found, waiting for discovery…");
            const MAX_ATTEMPTS: u32 = 30; // ~60 seconds
            let mut attempts = 0u32;
            let found = loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                attempts += 1;
                let candidate = state.devices.lock().ok().and_then(|devs| {
                    // Prefer a known EEG BLE device; fall back to any eligible device.
                    let eligible = devs.iter().filter(|d| crate::scanner::is_auto_pair_eligible(d));
                    eligible
                        .clone()
                        .find(|d| crate::scanner::is_known_eeg_device(state, d))
                        .or_else(|| eligible.clone().next())
                        .cloned()
                });
                if let Some(dev) = candidate {
                    break dev;
                }
                if attempts >= MAX_ATTEMPTS {
                    info!("[auto-connect] no device discovered after {MAX_ATTEMPTS} attempts, giving up");
                    return;
                }
            };

            info!(
                "[auto-connect] auto-pairing first discovered device: {} ({})",
                found.name, found.id
            );

            // Pair the device.
            if let Ok(mut guard) = state.devices.lock() {
                if let Some(d) = guard
                    .iter_mut()
                    .find(|d| skill_daemon_common::ble_id::same_device(&d.id, &found.id))
                {
                    d.is_paired = true;
                    d.is_preferred = true;
                }
            }
            if let Ok(mut status) = state.status.lock() {
                if !status
                    .paired_devices
                    .iter()
                    .any(|d| skill_daemon_common::ble_id::same_device(&d.id, &found.id))
                {
                    status.paired_devices.push(skill_daemon_common::PairedDeviceResponse {
                        id: skill_daemon_common::ble_id::canonical_target(&found.id),
                        name: found.name.clone(),
                        last_seen: skill_daemon_state::util::now_unix_secs(),
                    });
                }
            }
            skill_daemon_state::util::persist_paired_devices(state);

            // Set as preferred.
            let preferred_id = found.id.clone();
            patch_user_settings_sync(state, move |s| {
                s.preferred_id = Some(preferred_id);
            });

            info!("[auto-connect] device {} set as preferred", found.id);

            // Notify the UI so the device list updates immediately.
            state.broadcast("devices-updated", serde_json::json!({ "auto_paired": found.id }));

            found.id
        }
    };

    info!("[auto-connect] preferred device: {preferred_id}");

    // Set preferred in discovered devices list.
    if let Ok(mut guard) = state.devices.lock() {
        for d in guard.iter_mut() {
            d.is_preferred = skill_daemon_common::ble_id::same_device(&d.id, &preferred_id);
        }
    }

    // ── Wait for the preferred device to become discoverable ───────────
    //
    // BLE targets only. A headband advertises on its own schedule, and
    // 900 ms after boot the BLE listener has usually not seen a single
    // advertisement yet. Connecting blind burns a full scan timeout per
    // attempt and hands the reconnect loop a failure to retry: a Muse
    // typically cost 7 failed attempts and ~70 s of ERROR lines — out of
    // a 12-attempt budget — before it finally showed up. The unpaired
    // branch above already waits for discovery; this gives the paired
    // path the same treatment.
    //
    // Wired and manual targets (usb:, cgx:, antneuro:, wifi:) are NOT
    // gated: they do not advertise, and some never appear in the scan
    // list at all, so waiting on them would only delay a connect that
    // would have succeeded immediately.
    if preferred_id.starts_with("ble:") {
        const DISCOVERY_WAIT: Duration = Duration::from_secs(60);
        const DISCOVERY_POLL: Duration = Duration::from_millis(500);
        let deadline = tokio::time::Instant::now() + DISCOVERY_WAIT;
        let mut waited = false;
        loop {
            let seen = state
                .devices
                .lock()
                .ok()
                .map(|devs| {
                    devs.iter()
                        .any(|d| skill_daemon_common::ble_id::same_device(&d.id, &preferred_id))
                })
                .unwrap_or(false);
            if seen {
                if waited {
                    info!("[auto-connect] {preferred_id} discovered — connecting");
                }
                break;
            }
            // The user may have started a session by hand while we waited.
            let busy = state
                .status
                .lock()
                .ok()
                .map(|s| s.state == "connected" || s.state == "connecting")
                .unwrap_or(false);
            if busy {
                info!("[auto-connect] session already active — skipping auto-connect");
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                info!(
                    "[auto-connect] {preferred_id} not discovered in {} s — attempting connect anyway",
                    DISCOVERY_WAIT.as_secs()
                );
                break;
            }
            waited = true;
            tokio::time::sleep(DISCOVERY_POLL).await;
        }
    }

    // Set target in status so retry-connect knows where to connect.
    if let Ok(mut status) = state.status.lock() {
        status.target_id = Some(preferred_id);
    }

    // Enable reconnect.
    if let Ok(mut rc) = state.reconnect.lock() {
        rc.pending = true;
    }

    // Trigger connect via the handler.
    use axum::extract::State;
    let _ = crate::handlers::control_retry_connect(State(state.clone())).await;
    info!("[auto-connect] connect triggered");
}

fn spawn_auto_scanner(state: AppState) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;

        // Load wifi config from settings and apply it before starting.
        let settings = load_user_settings(&state);
        if !settings.openbci.wifi_shield_ip.is_empty() || !settings.openbci.galea_ip.is_empty() {
            if let Ok(mut guard) = state.scanner_wifi_config.lock() {
                guard.wifi_shield_ip = settings.openbci.wifi_shield_ip.clone();
                guard.galea_ip = settings.openbci.galea_ip.clone();
            }
            info!("[scanner] applied wifi config from settings");
        }

        // Auto-start the scanner so devices are discoverable immediately.
        info!("[scanner] auto-starting on daemon boot");
        crate::handlers::start_scanner_inner(&state);
    });
}

fn spawn_skills_sync(state: AppState) {
    if crate::handlers::daemon_offline() {
        info!("SKILL_DAEMON_OFFLINE: no community skills sync");
        return;
    }
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(45)).await;
        let mut first_run = true;
        loop {
            let tick_start = std::time::Instant::now();
            let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
            let settings = load_user_settings(&state);
            let interval_secs = settings.llm.tools.skills_refresh_interval_secs;
            let sync_on_launch = settings.llm.tools.skills_sync_on_launch;

            let force_launch = first_run && sync_on_launch;
            let effective_interval = if force_launch { 0 } else { interval_secs };
            first_run = false;

            if force_launch || interval_secs > 0 {
                info!("[skills-sync] checking for community skills update");
                let sd = skill_dir.clone();
                let iv = effective_interval;
                let outcome = tokio::task::spawn_blocking(move || skill_skills::sync::sync_skills(&sd, iv, None)).await;

                match outcome {
                    Ok(skill_skills::sync::SyncOutcome::Updated { elapsed_ms, .. }) => {
                        info!("[skills-sync] updated in {elapsed_ms} ms");
                        state.broadcast("skills-updated", serde_json::json!({}));
                    }
                    Ok(skill_skills::sync::SyncOutcome::Fresh { next_sync_in_secs }) => {
                        info!("[skills-sync] fresh, next check in {next_sync_in_secs} s");
                    }
                    Ok(skill_skills::sync::SyncOutcome::Failed(e)) => {
                        info!("[skills-sync] failed: {e}");
                    }
                    Err(e) => {
                        info!("[skills-sync] task panic: {e}");
                    }
                }
            }

            state.record_task_heartbeat("skills-sync", tick_start.elapsed().as_millis() as u64);
            let sleep_secs = if interval_secs == 0 {
                300
            } else {
                interval_secs.min(3600)
            };
            tokio::time::sleep(Duration::from_secs(sleep_secs)).await;
        }
    });
}

fn spawn_screenshot_worker(state: AppState) {
    use std::sync::Arc;
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let settings = skill_settings::load_settings(&skill_dir);
    let ctx = Arc::new(crate::routes::settings_screenshots::DaemonScreenshotContext {
        config: settings.screenshot,
        state: Some(state.clone()),
        events_tx: state.events_tx.clone(),
        text_embedder: state.text_embedder.clone(),
    });
    let metrics = Arc::new(skill_screenshots::capture::ScreenshotMetrics::default());
    let dir = skill_dir.clone();
    std::thread::Builder::new()
        .name("screenshot-capture".into())
        .spawn(move || {
            skill_screenshots::capture::run_screenshot_worker(ctx, dir, None, metrics);
        })
        .unwrap_or_else(|e| {
            eprintln!("[screenshot] failed to spawn worker: {e}");
            panic!("screenshot worker spawn failed");
        });
    info!("[screenshot] worker spawned");
}

/// Weekly digest notification — fires once per week (Monday 9am local).
/// Sends a summary of the past week's activity as an OS notification.
fn spawn_weekly_digest(state: AppState) {
    tokio::spawn(async move {
        // Wait 30 seconds after startup to avoid competing with other init work.
        tokio::time::sleep(Duration::from_secs(30)).await;
        let mut last_digest_week: i32 = -1; // ISO week number of last sent digest
        loop {
            // Check once per hour if it's time to send the digest.
            tokio::time::sleep(Duration::from_secs(3600)).await;

            let now = skill_time::LocalNow::now();
            // Fire on Monday between 9:00-9:59 AM.
            if now.weekday_from_monday() != 1 || now.hour() != 9 {
                continue;
            }
            // Dedup: only fire once per ISO week (prevents re-fire on daemon restart).
            let iso_week = i32::from(now.iso_week());
            if iso_week == last_digest_week {
                continue;
            }
            last_digest_week = iso_week;

            let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
            let week_start = now.start_of_day_days_ago_unix(7).map_or(0, |t| t as u64);

            let digest = tokio::task::spawn_blocking(move || {
                skill_data::activity_store::ActivityStore::open_readonly(&skill_dir)
                    .map(|s| s.weekly_digest(week_start))
            })
            .await
            .ok()
            .flatten();

            if let Some(d) = digest {
                if d.total_edits == 0 {
                    continue; // No activity — skip.
                }
                let lang = notice_language(&state);
                let body = notice(
                    "app.notify.digestBody",
                    &[
                        ("hours", &(d.total_secs / 3600).to_string()),
                        ("edits", &d.total_edits.to_string()),
                        ("files", &d.total_interactions.to_string()),
                        ("meetings", &d.meeting_count.to_string()),
                        ("peak", &d.peak_hour.to_string()),
                    ],
                    &lang,
                );
                let title = notice("app.notify.digestTitle", &[], &lang);
                state.broadcast(
                    "weekly-digest",
                    serde_json::json!({
                        "title": title,
                        "body": body,
                        "week_start": week_start,
                    }),
                );
                // Also send as OS notification if the app supports it.
                if let Err(e) = skill_data::dnd::send_notification(&title, &body) {
                    eprintln!("[weekly-digest] notification failed: {e}");
                }
            }

            // Dedup handled by ISO week check above — no extra sleep needed.
        }
    });
}

/// Insert an auto-generated EEG label for significant activity state transitions.
/// Labels are stored in the label store alongside manual labels, enabling
/// EEG search to find brain states correlated with coding events.
fn auto_label(skill_dir: &std::path::Path, text: &str, context: &str) {
    let Some(store) = skill_data::label_store::LabelStore::open(skill_dir) else {
        return;
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let _ = store.insert(now, now, now, now, text, context, now);
}

/// Fatigue monitor — checks every 15 minutes for declining focus trend.
/// Broadcasts `fatigue-alert` event and sends OS notification when fatigued.
fn spawn_fatigue_monitor(state: AppState) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(60)).await;
        loop {
            tokio::time::sleep(Duration::from_secs(900)).await; // 15 minutes

            let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
            let alert = tokio::task::spawn_blocking(move || {
                skill_data::activity_store::ActivityStore::open_readonly(&skill_dir).map(|s| s.fatigue_check())
            })
            .await
            .ok()
            .flatten();

            if let Some(a) = alert {
                if a.fatigued {
                    state.broadcast(
                        "fatigue-alert",
                        serde_json::json!({
                            "fatigued": true,
                            "decline_pct": a.focus_decline_pct,
                            "continuous_work_mins": a.continuous_work_mins,
                            "suggestion": a.suggestion,
                        }),
                    );
                    let lang = notice_language(&state);
                    let _ = skill_data::dnd::send_notification(
                        &notice("app.notify.focusTitle", &[], &lang),
                        &notice("app.notify.focusBody", &[], &lang),
                    );
                    // Auto-label for EEG correlation.
                    let sd = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
                    auto_label(
                        &sd,
                        "fatigue detected",
                        &format!(
                            "decline {}%, work {}m",
                            a.focus_decline_pct as i32, a.continuous_work_mins
                        ),
                    );
                }
            }
        }
    });
}

/// Daily brain report — fires at 6pm local, sends summary as notification.
/// If the daemon starts after 18:00, the report fires on the first tick.
fn spawn_daily_brain_report(state: AppState) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let mut last_report_day: i32 = -1;
        loop {
            let now = skill_time::LocalNow::now();
            let day_of_year = i32::from(now.day_of_year());
            // Fire if we're past 18:00 today and haven't reported yet.
            if now.hour() < 18 || day_of_year == last_report_day {
                tokio::time::sleep(Duration::from_secs(3600)).await;
                continue;
            }
            last_report_day = day_of_year;

            let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
            let today_start = now.start_of_day_unix().map_or(0, |t| t as u64);

            let report = tokio::task::spawn_blocking(move || {
                skill_data::activity_store::ActivityStore::open_readonly(&skill_dir)
                    .map(|s| s.daily_brain_report(today_start))
            })
            .await
            .ok()
            .flatten();

            if let Some(r) = report {
                let lang = notice_language(&state);
                let n = |x: f32| format!("{x:.0}");
                let mut parts = vec![notice(
                    "app.notify.reportScore",
                    &[("n", &n(r.productivity_score))],
                    &lang,
                )];
                if !r.best_period.is_empty() {
                    // `morning`, `afternoon`, `evening`, by name.
                    let period = skill_i18n::t_in(&lang, &format!("app.notify.period.{}", r.best_period));
                    parts.push(notice("app.notify.reportBest", &[("period", &period)], &lang));
                }
                if let Some(focus) = r.overall_focus {
                    parts.push(notice("app.notify.reportFocus", &[("n", &n(focus))], &lang));
                }
                let body = parts.join(". ") + ".";
                state.broadcast(
                    "daily-brain-report",
                    serde_json::json!({
                        "day_start": r.day_start,
                        "best_period": r.best_period,
                        "productivity_score": r.productivity_score,
                        "overall_focus": r.overall_focus,
                    }),
                );
                let _ = skill_data::dnd::send_notification(&notice("app.notify.reportTitle", &[], &lang), &body);
            }
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
    });
}
