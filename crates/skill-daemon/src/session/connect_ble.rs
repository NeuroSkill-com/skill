// SPDX-License-Identifier: GPL-3.0-only
//! BLE device connection functions — Muse, MW75, IDUN, Mendi, Vital, Oura,
//! WHOOP, Ganglion, BrainBit, g.tec Unicorn.

use anyhow::Context as _;
use std::time::Duration;

use skill_devices::session::{DeviceAdapter, DeviceInfo};
use tracing::info;

use crate::state::AppState;

// ── Muse (BLE) ──────────────────────────────────────────────────────────────

pub(super) async fn connect_muse(target: &str, paired_name: Option<String>) -> anyhow::Result<Box<dyn DeviceAdapter>> {
    use skill_devices::muse_rs::prelude::*;
    use skill_devices::session::muse::MuseAdapter;

    // Fast path: if we know the device's name from the paired list, use
    // connect() which polls every 250 ms and exits as soon as the device
    // is found (~250 ms).  Fall back to scan_all() only when the name is
    // unknown (first-time unpaired connect).
    if let Some(name) = paired_name {
        info!(name = %name, "connecting to Muse (fast path)");
        let config = MuseClientConfig {
            name_prefix: name.clone(),
            enable_ppg: true,
            scan_timeout_secs: 5,
            ..Default::default()
        };
        let client = MuseClient::new(config);
        let (rx, handle) = client.connect().await.context("Muse connect")?;
        handle.start(true, false).await.context("Muse start")?;
        let _ = handle.request_device_info().await;
        return Ok(Box::new(MuseAdapter::new(rx, handle)));
    }

    // Slow path: scan for 5 s then filter by UUID.
    info!("scanning for Muse headband (slow path)…");
    let client = MuseClient::new(MuseClientConfig {
        scan_timeout_secs: 5,
        enable_ppg: true,
        ..Default::default()
    });
    let devices = client.scan_all().await.context("Muse scan")?;
    let target_ble_id = target.strip_prefix("ble:").unwrap_or("");
    let device = if !target_ble_id.is_empty() {
        devices
            .into_iter()
            .find(|d| d.id.eq_ignore_ascii_case(target_ble_id))
            .ok_or_else(|| anyhow::anyhow!("Muse {target} not found nearby"))?
    } else {
        devices
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("No Muse device found nearby"))?
    };
    info!(name = %device.name, id = %device.id, "connecting to Muse");
    let (rx, handle) = client.connect_to(device).await.context("Muse connect")?;
    handle.start(true, false).await.context("Muse start")?;
    let _ = handle.request_device_info().await;
    Ok(Box::new(MuseAdapter::new(rx, handle)))
}

// ── MW75 Neuro (BLE) ────────────────────────────────────────────────────────

pub(super) async fn connect_mw75(paired_name: Option<String>) -> anyhow::Result<Box<dyn DeviceAdapter>> {
    use skill_devices::mw75::prelude::*;
    use skill_devices::session::mw75::Mw75Adapter;

    let config = Mw75ClientConfig {
        name_pattern: paired_name.unwrap_or_else(|| "MW75".into()),
        scan_timeout_secs: 5,
        ..Default::default()
    };
    info!(name_pattern = %config.name_pattern, "connecting to MW75 Neuro");
    let client = Mw75Client::new(config);
    let (rx, handle) = client.connect().await.context("MW75 connect")?;
    handle.start().await.context("MW75 activation")?;

    #[cfg(feature = "mw75-rfcomm")]
    let addr = handle.peripheral_id();
    #[cfg(feature = "mw75-rfcomm")]
    handle.disconnect_ble().await.ok();

    let handle = std::sync::Arc::new(handle);

    #[cfg(feature = "mw75-rfcomm")]
    let rfcomm = skill_devices::mw75::rfcomm::start_rfcomm_stream(handle.clone(), &addr)
        .await
        .context("MW75 RFCOMM open")?;

    #[cfg_attr(not(feature = "mw75-rfcomm"), allow(unused_mut))]
    let mut adapter = Mw75Adapter::new(rx, handle, None);
    #[cfg(feature = "mw75-rfcomm")]
    adapter.set_rfcomm(rfcomm);
    Ok(Box::new(adapter))
}

// ── IDUN Guardian (BLE) ──────────────────────────────────────────────────────

pub(super) async fn connect_idun(
    _state: &AppState,
    paired_name: Option<String>,
) -> anyhow::Result<Box<dyn DeviceAdapter>> {
    use skill_devices::idun::prelude::*;
    use skill_devices::session::idun::IdunAdapter;

    let api_token = skill_settings::keychain::get_idun_api_token();

    info!("connecting to IDUN Guardian…");
    let config = GuardianClientConfig {
        api_token: if api_token.is_empty() { None } else { Some(api_token) },
        name_prefix: paired_name.unwrap_or_else(|| "IGE".into()),
        scan_timeout_secs: 5,
        ..Default::default()
    };
    info!(name_prefix = %config.name_prefix, "connecting to IDUN Guardian");
    let client = GuardianClient::new(config);
    let (rx, handle) = client.connect().await.context("IDUN connect")?;
    Ok(Box::new(IdunAdapter::new(rx, handle)))
}

// ── AWEAR EEG (BLE) ─────────────────────────────────────────────────────────

pub(super) async fn connect_awear(_paired_name: Option<String>) -> anyhow::Result<Box<dyn DeviceAdapter>> {
    use skill_devices::awear::prelude::*;
    use skill_devices::session::awear::AwearAdapter;

    let config = AwearClientConfig::default();
    info!("connecting to AWEAR EEG…");
    let client = AwearClient::new(config);
    let (rx, handle) = client.connect().await.context("AWEAR connect")?;
    // The device runs an HMAC-SHA256 challenge-response handshake after
    // connecting.  Wait for it to complete before requesting data.
    tokio::time::sleep(Duration::from_secs(2)).await;
    handle.start().await.context("AWEAR start streaming")?;
    Ok(Box::new(AwearAdapter::new(rx, handle)))
}

// ── Vital Neuro (BLE) ────────────────────────────────────────────────────────

pub(super) async fn connect_vital(state: &AppState, target: &str) -> anyhow::Result<Box<dyn DeviceAdapter>> {
    use skill_devices::session::vital::VitalAdapter;
    use skill_devices::vital::{VitalClient, VitalClientConfig};

    // Identified by id, never by name: the name lives in the unit's NVS and
    // the owner can change it, so a paired name is only ever a snapshot. The
    // client filters the scan on the service UUID, which is what makes an id
    // enough to tell two headphones apart.
    let target_id = skill_daemon_common::ble_id::canonical_target(target);
    let target_ble_id = target_id.strip_prefix("ble:").map(str::to_owned);

    let client = VitalClient::new(VitalClientConfig {
        scan_timeout_secs: 5,
        ..Default::default()
    });

    // `scan_all` always burns the whole scan window; `connect` returns on the
    // first advertisement. The first match is only *the* match when there is
    // one headset in range, which the scanner already knows — and a powered-on
    // headset advertises continuously, so a second one the scanner has not
    // seen inside the freshness window is not one `connect` could reach
    // either.
    let nearby = crate::scanner::fresh_ids_for_service_kind(state, skill_data::device::DeviceKind::Vital.as_str());
    let first_match_is_safe = match (target_ble_id.as_deref(), nearby.as_slice()) {
        // Nothing to aim at (a manual, non-`ble:` target): first match is the
        // only thing we can do.
        (None, _) => true,
        (Some(_), [only]) => skill_daemon_common::ble_id::same_device(only, &target_id),
        _ => false,
    };

    let (rx, handle) = if first_match_is_safe {
        info!(target = %target_id, "connecting to Vital Neuro (first match)");
        client.connect().await.context("Vital connect")?
    } else {
        let wanted = target_ble_id.clone().unwrap_or_default();
        info!(id = %wanted, nearby = nearby.len(), "scanning for a specific Vital Neuro…");
        let devices = client.scan_all().await.context("Vital scan")?;
        let device = devices
            .into_iter()
            .find(|d| d.id.eq_ignore_ascii_case(&wanted))
            .ok_or_else(|| anyhow::anyhow!("Vital Neuro {target} not found nearby"))?;
        info!(name = %device.name, id = %device.id, "connecting to Vital Neuro");
        client.connect_to(device).await.context("Vital connect")?
    };

    // Read before streaming starts: the device sends no firmware notification,
    // and a GATT read competes with notification traffic once it does.
    let firmware = match handle.firmware_version().await {
        Ok(v) => {
            info!(version = %v.version, built = %v.built, "Vital Neuro firmware");
            Some(v.version)
        }
        Err(e) => {
            info!(error = %e, "Vital firmware version unavailable");
            None
        }
    };

    // Subscribing armed the device's sampler; the mode write is what starts it.
    handle.start().await.context("Vital start streaming")?;

    // Report the paired id rather than the (changeable) name, so the session's
    // device key matches the one the rest of the daemon uses.
    let device_id = target_ble_id.is_some().then(|| target_id.clone());
    Ok(Box::new(VitalAdapter::new(rx, handle, firmware, device_id)))
}

// ── Mendi fNIRS (BLE) ────────────────────────────────────────────────────────

pub(super) async fn connect_mendi(paired_name: Option<String>) -> anyhow::Result<Box<dyn DeviceAdapter>> {
    use skill_devices::mendi::prelude::*;
    use skill_devices::session::mendi::MendiAdapter;

    let config = MendiClientConfig {
        name_prefix: paired_name.unwrap_or_else(|| "Mendi".into()),
        scan_timeout_secs: 5,
        ..Default::default()
    };
    info!(name_prefix = %config.name_prefix, "connecting to Mendi");
    let client = MendiClient::new(config);
    let (rx, handle) = client.connect().await.context("Mendi connect")?;
    Ok(Box::new(MendiAdapter::new(rx, handle)))
}

// ── EmotiBit (WiFi or BLE) ───────────────────────────────────────────────────

/// Connect to an EmotiBit board, over BLE (`emotibit-ble` firmware) or WiFi
/// (stock firmware) — whichever is found.
///
/// `target` selects the board: `emotibit:<id or ip>` names one explicitly (the
/// way to address a WiFi board), and a BLE advertised name such as
/// `EmotiBit-BLE-E848` selects that one. A bare `emotibit` or an unrelated
/// paired name takes the first available board.
pub(super) async fn connect_emotibit(
    target: &str,
    paired_name: Option<String>,
) -> anyhow::Result<Box<dyn DeviceAdapter>> {
    use skill_devices::emotibit::prelude::*;
    use skill_devices::session::emotibit::{EmotibitAdapter, EmotibitConfig};

    let device = emotibit_device_filter(target, paired_name.as_deref());
    let config = EmotibitConfig {
        device,
        ..Default::default()
    };
    info!(device = ?config.device, "connecting to EmotiBit…");

    let client = EmotiBitClient::new(config.to_client_config());
    let (rx, handle) = client.connect().await.context("EmotiBit connect")?;
    Ok(Box::new(EmotibitAdapter::new(rx, handle)))
}

/// Which board to restrict the scan to, if any.
///
/// The crate matches `device` against a board's exact id or IP, so only a value
/// that can be one is passed: an explicit `emotibit:<x>`, or a BLE name. A
/// display name that merely resembles a board would otherwise match nothing
/// and fail a connect that "first available" would have satisfied.
fn emotibit_device_filter(target: &str, paired_name: Option<&str>) -> Option<String> {
    const PREFIX: &str = "emotibit:";
    let explicit = target
        .get(PREFIX.len()..)
        .filter(|_| target[..PREFIX.len()].eq_ignore_ascii_case(PREFIX))
        .map(str::trim)
        .filter(|rest| !rest.is_empty());
    if let Some(rest) = explicit {
        return Some(rest.to_string());
    }
    [Some(target), paired_name]
        .into_iter()
        .flatten()
        // The bare firmware name carries no board suffix, so it is not an id.
        .find(|n| *n != skill_devices::emotibit::ble::DEVICE_NAME && skill_devices::emotibit::ble::is_device_name(n))
        .map(str::to_string)
}

// ── WHOOP strap (BLE) ────────────────────────────────────────────────────────

/// Connect to a WHOOP 4.0 / 5.0 / MG strap — no WHOOP account.
///
/// Unlike the ring there is no key to configure: the strap's read surface is
/// open, and `poop` admits no destructive command whatever policy is set.
pub(super) async fn connect_whoop(paired_name: Option<String>) -> anyhow::Result<Box<dyn DeviceAdapter>> {
    use skill_devices::poop::prelude::*;
    use skill_devices::session::whoop::{WhoopAdapter, WhoopConfig};

    // A paired name is only ever a snapshot — the strap's name is user-settable
    // — so it narrows the scan rather than identifying the device. With none,
    // any strap advertising a WHOOP service matches.
    let config = WhoopConfig {
        name_prefix: paired_name,
        ..Default::default()
    };
    info!(name_prefix = ?config.name_prefix, "connecting to WHOOP strap…");

    let client = WhoopClient::new(config.to_client_config());
    let (rx, handle) = client.connect().await.context("WHOOP connect")?;

    // Best-effort identity: the firmware string only exists in the hello, and a
    // strap that declines it is still perfectly usable for streaming.
    if let Err(e) = handle.hello().await {
        info!(error = %e, "WHOOP hello declined; continuing without firmware identity");
    }

    Ok(Box::new(WhoopAdapter::new(rx, handle)))
}

// ── Oura Ring (BLE) ──────────────────────────────────────────────────────────

/// Connect to an Oura ring over its vendor BLE protocol — no Oura account.
///
/// The ring challenges for a 16-byte app-auth key on every connection and
/// answers almost nothing without it, so a missing or malformed key fails here
/// with a message that says what to do rather than producing a session that
/// streams nothing.  The key is a keychain secret (`oura_ring_key`), set in
/// Settings → Device API.
pub(super) async fn connect_oura(target: &str, paired_name: Option<String>) -> anyhow::Result<Box<dyn DeviceAdapter>> {
    use skill_devices::session::oura::{parse_auth_key, OuraAdapter, OuraConfig};

    let hex_key = skill_settings::keychain::get_oura_ring_key();
    let auth_key = if hex_key.trim().is_empty() {
        None
    } else {
        // A bad key is a configuration mistake, not a connect failure: say so
        // here instead of letting the ring reject it as "wrong ring".
        Some(parse_auth_key(&hex_key).context("Oura ring key setting")?)
    };

    // `ble:<id>` is the canonical target once a ring has been seen by the
    // scanner.  Addressing it by id is what makes a bonded, nameless ring
    // connectable at all, and it also stops us picking a different ring in a
    // household with two.
    let device_id = target
        .strip_prefix("ble:")
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let config = OuraConfig {
        name_contains: paired_name.unwrap_or_else(|| "Oura".into()),
        device_id,
        scan_timeout: Duration::from_secs(8),
        auth_key,
        ..Default::default()
    };
    info!(name = %config.name_contains, id = ?config.device_id, "connecting to Oura ring");
    Ok(Box::new(OuraAdapter::connect(config).await?))
}

// ── OpenBCI Ganglion (BLE) ───────────────────────────────────────────────────

pub(super) async fn connect_ganglion(state: &AppState) -> anyhow::Result<Box<dyn DeviceAdapter>> {
    use skill_devices::openbci::board::ganglion::{GanglionBoard, GanglionConfig};
    use skill_devices::openbci::board::Board;
    use skill_devices::session::openbci::OpenBciAdapter;

    let config = {
        let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
        skill_settings::load_settings(&skill_dir).openbci
    };

    info!("connecting to Ganglion (BLE)…");
    let ganglion_config = GanglionConfig {
        scan_timeout: Duration::from_secs(config.scan_timeout_secs as u64),
        ..Default::default()
    };

    let adapter = tokio::task::spawn_blocking(move || -> anyhow::Result<Box<dyn DeviceAdapter>> {
        let mut board = GanglionBoard::new(ganglion_config);
        board.prepare().context("Ganglion prepare")?;
        let stream = board.start_stream().context("Ganglion stream")?;
        let ch: Vec<String> = (1..=4).map(|i| format!("Ch{i}")).collect();
        let desc = OpenBciAdapter::make_descriptor("ganglion", 4, 200.0, ch);
        let info = DeviceInfo {
            name: "Ganglion".into(),
            ..Default::default()
        };
        Ok(Box::new(OpenBciAdapter::start(stream, desc, info)) as Box<dyn DeviceAdapter>)
    })
    .await
    .context("spawn")??;

    Ok(adapter)
}

// ── BrainBit (BLE via NeuroSDK2) ───────────────────────────────────────────

/// A batch of samples from the SDK callback: per sample, the channel values
/// in Volts.
type BrainBitBatch = Vec<Vec<f64>>;

pub(super) async fn connect_brainbit(target: &str) -> anyhow::Result<Box<dyn DeviceAdapter>> {
    use brainbit::prelude::*;

    info!("scanning for BrainBit…");
    let (sample_tx, sample_rx) = tokio::sync::mpsc::channel::<BrainBitBatch>(64);
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();

    let target_addr = target.strip_prefix("brainbit:").unwrap_or("").to_string();

    let (device_name, channel_names, sample_rate, keepalive_thread) =
        tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
            let scanner = Scanner::new(&crate::scanner::BRAINBIT_FAMILIES).context("BrainBit scanner")?;
            scanner.start().context("BrainBit scan start")?;
            std::thread::sleep(std::time::Duration::from_secs(5));
            scanner.stop().context("BrainBit scan stop")?;
            let devices = scanner.devices().context("BrainBit devices")?;
            if devices.is_empty() {
                anyhow::bail!("No BrainBit device found nearby");
            }
            // Pick matching device or first.
            let info = if !target_addr.is_empty() {
                devices
                    .iter()
                    .find(|d| d.address_str() == target_addr)
                    .or(devices.first())
            } else {
                devices.first()
            }
            .ok_or_else(|| anyhow::anyhow!("No matching BrainBit device"))?;

            let mut device = BrainBitDevice::connect(&scanner, info).context("BrainBit connect")?;
            let name = device.name().unwrap_or_else(|_| "BrainBit".into());
            let addr = device.address().unwrap_or_default();
            let family = device.family();

            // The callbacks run on the SDK's thread, so they must not block:
            // a full channel drops the batch (counted, logged at most every
            // 5 s) instead of stalling the SDK.
            let forward = {
                let tx = sample_tx;
                let mut dropped: u64 = 0;
                let mut last_report = std::time::Instant::now();
                move |batch: BrainBitBatch| {
                    if let Err(tokio::sync::mpsc::error::TrySendError::Full(batch)) = tx.try_send(batch) {
                        dropped += batch.len() as u64;
                        if last_report.elapsed() >= std::time::Duration::from_secs(5) {
                            tracing::warn!(dropped, "BrainBit samples dropped: the session is not keeping up");
                            last_report = std::time::Instant::now();
                        }
                    }
                }
            };

            let (channel_names, sample_rate) = if family == SensorFamily::LEBrainBit {
                let mut forward = forward;
                device
                    .on_signal(move |samples| forward(samples.iter().map(|s| s.channels.to_vec()).collect()))
                    .context("BrainBit on_signal")?;
                let names: Vec<String> = brainbit::device::BRAINBIT_CHANNEL_NAMES
                    .iter()
                    .map(ToString::to_string)
                    .collect();
                (names, f64::from(brainbit::device::BRAINBIT_SAMPLING_RATE))
            } else {
                // BrainBit 2 / Pro / Flex: the channels are the device's own.
                let names: Vec<String> = device
                    .supported_channels_bb2()
                    .context("BrainBit channels")?
                    .iter()
                    .map(|c| c.name_str())
                    .collect();
                let rate = device
                    .sampling_frequency()
                    .ok()
                    .and_then(|f| f.to_hz())
                    .map_or(f64::from(brainbit::device::BRAINBIT_SAMPLING_RATE), f64::from);
                let mut forward = forward;
                device
                    .on_signal_bb2(move |samples| forward(samples.iter().map(|s| s.channels.clone()).collect()))
                    .context("BrainBit on_signal_bb2")?;
                (names, rate)
            };
            if channel_names.is_empty() {
                anyhow::bail!("BrainBit reported no EEG channels");
            }
            device.start_signal().context("BrainBit start_signal")?;
            info!(name = %name, addr = %addr, family = ?family, channels = channel_names.len(), rate = sample_rate, "BrainBit streaming");

            // Keep scanner/device alive until adapter disconnects.
            let keepalive_thread = std::thread::Builder::new()
                .name("brainbit-keepalive".to_string())
                .spawn(move || {
                    let _ = stop_rx.recv();
                    drop(device);
                    drop(scanner);
                })
                .context("spawn keepalive")?;

            Ok((name, channel_names, sample_rate, keepalive_thread))
        })
        .await
        .context("spawn")??;

    use skill_devices::session::{DeviceCaps, DeviceDescriptor};
    let desc = DeviceDescriptor {
        kind: "brainbit",
        eeg_channels: channel_names.len(),
        eeg_sample_rate: sample_rate,
        pipeline_channels: channel_names.len(),
        channel_names,
        caps: DeviceCaps::EEG,
        ppg_channel_names: Vec::new(),
        imu_channel_names: Vec::new(),
        fnirs_channel_names: Vec::new(),
    };
    Ok(Box::new(BrainBitAdapter {
        name: device_name,
        desc,
        rx: sample_rx,
        pending: std::collections::VecDeque::new(),
        stop_tx: Some(stop_tx),
        keepalive_thread: Some(keepalive_thread),
        connected_sent: false,
    }))
}

/// Minimal DeviceAdapter for BrainBit.
struct BrainBitAdapter {
    name: String,
    desc: skill_devices::session::DeviceDescriptor,
    rx: tokio::sync::mpsc::Receiver<BrainBitBatch>,
    /// Samples of the last batch not yet emitted (Volts), with their timestamps.
    pending: std::collections::VecDeque<(Vec<f64>, f64)>,
    stop_tx: Option<std::sync::mpsc::Sender<()>>,
    keepalive_thread: Option<std::thread::JoinHandle<()>>,
    connected_sent: bool,
}

#[async_trait::async_trait]
impl skill_devices::session::DeviceAdapter for BrainBitAdapter {
    fn descriptor(&self) -> &skill_devices::session::DeviceDescriptor {
        &self.desc
    }

    async fn next_event(&mut self) -> Option<skill_devices::session::DeviceEvent> {
        use skill_devices::session::*;
        if !self.connected_sent {
            self.connected_sent = true;
            return Some(DeviceEvent::Connected(DeviceInfo {
                name: self.name.clone(),
                ..Default::default()
            }));
        }
        // Every sample of a batch becomes a frame; the batch arrives when its
        // last sample does, so earlier ones are spaced back at the device rate.
        while self.pending.is_empty() {
            let samples = self.rx.recv().await?;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            let n = samples.len();
            let period = 1.0 / self.desc.eeg_sample_rate;
            self.pending.extend(
                samples
                    .into_iter()
                    .enumerate()
                    .map(|(i, s)| (s, now - (n - 1 - i) as f64 * period)),
            );
        }
        let (volts, ts) = self.pending.pop_front()?;
        // BrainBit sends in Volts; convert to µV.
        let channels: Vec<f64> = volts.iter().map(|&v| v * 1e6).collect();
        Some(DeviceEvent::Eeg(EegFrame {
            channels,
            timestamp_s: ts,
        }))
    }

    async fn disconnect(&mut self) {
        self.rx.close();
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.keepalive_thread.take() {
            let _ = tokio::task::spawn_blocking(move || {
                let _ = handle.join();
            })
            .await;
        }
    }
}

// ── g.tec Unicorn Hybrid Black (BLE) ──────────────────────────────────────

pub(super) async fn connect_gtec(target: &str) -> anyhow::Result<Box<dyn DeviceAdapter>> {
    use gtec::prelude::*;

    let serial = target.strip_prefix("gtec:").unwrap_or("").to_string();
    info!(serial = %serial, "connecting to g.tec Unicorn");

    let (sample_tx, sample_rx) = tokio::sync::mpsc::channel::<gtec::device::Scan>(512);

    let (device_serial, read_thread) = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let serial = if serial.is_empty() {
            let serials = UnicornDevice::scan(true).context("scan")?;
            serials
                .into_iter()
                .next()
                .ok_or_else(|| anyhow::anyhow!("No g.tec Unicorn found"))?
        } else {
            serial
        };

        let mut device = UnicornDevice::open(&serial).context("open")?;
        device.start_acquisition(false).context("start")?;

        let dev_serial = serial.clone();
        let tx = sample_tx;
        // Blocking reader thread.
        let read_thread = std::thread::Builder::new()
            .name("gtec-read".to_string())
            .spawn(move || {
                while let Ok(scan) = device.get_single_scan() {
                    if tx.blocking_send(scan).is_err() {
                        break;
                    }
                }
            })
            .context("spawn reader")?;

        Ok((dev_serial, read_thread))
    })
    .await
    .context("spawn")??;

    info!(serial = %device_serial, "g.tec Unicorn connected");

    use skill_devices::session::{DeviceCaps, DeviceDescriptor};
    let desc = DeviceDescriptor {
        kind: "gtec",
        eeg_channels: 8,
        eeg_sample_rate: 250.0,
        channel_names: gtec::types::EEG_CHANNEL_NAMES.iter().map(ToString::to_string).collect(),
        caps: DeviceCaps::EEG,
        pipeline_channels: 8,
        ppg_channel_names: Vec::new(),
        imu_channel_names: Vec::new(),
        fnirs_channel_names: Vec::new(),
    };
    Ok(Box::new(GtecAdapter {
        name: format!("g.tec Unicorn ({device_serial})"),
        desc,
        rx: sample_rx,
        read_thread: Some(read_thread),
        connected_sent: false,
    }))
}

struct GtecAdapter {
    name: String,
    desc: skill_devices::session::DeviceDescriptor,
    rx: tokio::sync::mpsc::Receiver<gtec::device::Scan>,
    read_thread: Option<std::thread::JoinHandle<()>>,
    connected_sent: bool,
}

#[async_trait::async_trait]
impl skill_devices::session::DeviceAdapter for GtecAdapter {
    fn descriptor(&self) -> &skill_devices::session::DeviceDescriptor {
        &self.desc
    }

    async fn next_event(&mut self) -> Option<skill_devices::session::DeviceEvent> {
        use skill_devices::session::*;
        if !self.connected_sent {
            self.connected_sent = true;
            return Some(DeviceEvent::Connected(DeviceInfo {
                name: self.name.clone(),
                ..Default::default()
            }));
        }
        let scan = self.rx.recv().await?;
        let eeg = scan.eeg();
        let channels: Vec<f64> = eeg.iter().map(|&v| v as f64).collect();
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        Some(DeviceEvent::Eeg(EegFrame {
            channels,
            timestamp_s: ts,
        }))
    }

    async fn disconnect(&mut self) {
        self.rx.close();
        if let Some(handle) = self.read_thread.take() {
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                tokio::task::spawn_blocking(move || {
                    let _ = handle.join();
                }),
            )
            .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skill_devices::session::DeviceAdapter;

    #[test]
    fn emotibit_filter_takes_an_explicit_id_or_ip() {
        assert_eq!(
            emotibit_device_filter("emotibit:MD-V6-0000356", None).as_deref(),
            Some("MD-V6-0000356")
        );
        assert_eq!(
            emotibit_device_filter("EmotiBit:192.168.1.40", None).as_deref(),
            Some("192.168.1.40")
        );
    }

    #[test]
    fn emotibit_filter_takes_a_ble_board_name() {
        assert_eq!(
            emotibit_device_filter("EmotiBit-BLE-E848", None).as_deref(),
            Some("EmotiBit-BLE-E848")
        );
        // A paired name is used when the target itself says nothing.
        assert_eq!(
            emotibit_device_filter("emotibit", Some("EmotiBit-BLE-A1B2")).as_deref(),
            Some("EmotiBit-BLE-A1B2")
        );
    }

    /// A value the crate could not match would fail a connect that "first
    /// available" would have satisfied.
    #[test]
    fn emotibit_filter_ignores_names_that_cannot_be_an_id() {
        assert_eq!(emotibit_device_filter("emotibit", None), None);
        assert_eq!(emotibit_device_filter("emotibit:", None), None);
        assert_eq!(emotibit_device_filter("emotibit:   ", None), None);
        assert_eq!(emotibit_device_filter("EmotiBit-BLE", None), None);
        assert_eq!(emotibit_device_filter("EmotiBit", Some("My wristband")), None);
    }

    #[tokio::test]
    async fn brainbit_adapter_emits_connected_first() {
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        let desc = skill_devices::session::DeviceDescriptor {
            kind: "brainbit",
            eeg_channels: 4,
            eeg_sample_rate: 250.0,
            channel_names: vec!["O1".into(), "T3".into(), "T4".into(), "O2".into()],
            caps: skill_devices::session::DeviceCaps::EEG,
            pipeline_channels: 4,
            ppg_channel_names: Vec::new(),
            imu_channel_names: Vec::new(),
            fnirs_channel_names: Vec::new(),
        };
        let mut adapter = BrainBitAdapter {
            name: "TestBrainBit".into(),
            desc,
            rx,
            pending: std::collections::VecDeque::new(),
            stop_tx: None,
            keepalive_thread: None,
            connected_sent: false,
        };
        // First event should be Connected
        let ev = adapter.next_event().await;
        assert!(matches!(ev, Some(skill_devices::session::DeviceEvent::Connected(_))));
        assert!(adapter.connected_sent);
        // Drop tx to signal end
        drop(tx);
        let ev = adapter.next_event().await;
        assert!(ev.is_none());
    }

    #[tokio::test]
    async fn gtec_adapter_emits_connected_first() {
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        let desc = skill_devices::session::DeviceDescriptor {
            kind: "gtec",
            eeg_channels: 8,
            eeg_sample_rate: 250.0,
            channel_names: (1..=8).map(|i| format!("Ch{i}")).collect(),
            caps: skill_devices::session::DeviceCaps::EEG,
            pipeline_channels: 8,
            ppg_channel_names: Vec::new(),
            imu_channel_names: Vec::new(),
            fnirs_channel_names: Vec::new(),
        };
        let mut adapter = GtecAdapter {
            name: "TestGtec".into(),
            desc,
            rx,
            read_thread: None,
            connected_sent: false,
        };
        let ev = adapter.next_event().await;
        assert!(matches!(ev, Some(skill_devices::session::DeviceEvent::Connected(_))));
        drop(tx);
        let ev = adapter.next_event().await;
        assert!(ev.is_none());
    }

    #[tokio::test]
    async fn brainbit_adapter_descriptor_matches() {
        let (_tx, rx) = tokio::sync::mpsc::channel(16);
        let desc = skill_devices::session::DeviceDescriptor {
            kind: "brainbit",
            eeg_channels: 4,
            eeg_sample_rate: 250.0,
            channel_names: vec!["O1".into(), "T3".into(), "T4".into(), "O2".into()],
            caps: skill_devices::session::DeviceCaps::EEG,
            pipeline_channels: 4,
            ppg_channel_names: Vec::new(),
            imu_channel_names: Vec::new(),
            fnirs_channel_names: Vec::new(),
        };
        let adapter = BrainBitAdapter {
            name: "TestBB".into(),
            desc,
            rx,
            pending: std::collections::VecDeque::new(),
            stop_tx: None,
            keepalive_thread: None,
            connected_sent: false,
        };
        let d = adapter.descriptor();
        assert_eq!(d.kind, "brainbit");
        assert_eq!(d.eeg_channels, 4);
        assert_eq!(d.eeg_sample_rate, 250.0);
    }

    #[tokio::test]
    async fn brainbit_adapter_disconnect_is_safe_when_empty() {
        let (_tx, rx) = tokio::sync::mpsc::channel(16);
        let desc = skill_devices::session::DeviceDescriptor {
            kind: "brainbit",
            eeg_channels: 4,
            eeg_sample_rate: 250.0,
            channel_names: vec!["O1".into(), "T3".into(), "T4".into(), "O2".into()],
            caps: skill_devices::session::DeviceCaps::EEG,
            pipeline_channels: 4,
            ppg_channel_names: Vec::new(),
            imu_channel_names: Vec::new(),
            fnirs_channel_names: Vec::new(),
        };
        let mut adapter = BrainBitAdapter {
            name: "TestBB".into(),
            desc,
            rx,
            pending: std::collections::VecDeque::new(),
            stop_tx: None,
            keepalive_thread: None,
            connected_sent: false,
        };
        // Should not panic even with no stop_tx or thread
        adapter.disconnect().await;
    }

    #[tokio::test]
    async fn gtec_adapter_descriptor_has_correct_channels() {
        let (_tx, rx) = tokio::sync::mpsc::channel(16);
        let ch: Vec<String> = (1..=8).map(|i| format!("Ch{i}")).collect();
        let desc = skill_devices::session::DeviceDescriptor {
            kind: "gtec",
            eeg_channels: 8,
            eeg_sample_rate: 250.0,
            channel_names: ch,
            caps: skill_devices::session::DeviceCaps::EEG,
            pipeline_channels: 8,
            ppg_channel_names: Vec::new(),
            imu_channel_names: Vec::new(),
            fnirs_channel_names: Vec::new(),
        };
        let adapter = GtecAdapter {
            name: "TestGtec".into(),
            desc,
            rx,
            read_thread: None,
            connected_sent: false,
        };
        assert_eq!(adapter.descriptor().eeg_channels, 8);
        assert_eq!(adapter.descriptor().channel_names.len(), 8);
    }

    #[tokio::test]
    async fn gtec_adapter_disconnect_is_safe() {
        let (_tx, rx) = tokio::sync::mpsc::channel(16);
        let desc = skill_devices::session::DeviceDescriptor {
            kind: "gtec",
            eeg_channels: 8,
            eeg_sample_rate: 250.0,
            channel_names: (1..=8).map(|i| format!("Ch{i}")).collect(),
            caps: skill_devices::session::DeviceCaps::EEG,
            pipeline_channels: 8,
            ppg_channel_names: Vec::new(),
            imu_channel_names: Vec::new(),
            fnirs_channel_names: Vec::new(),
        };
        let mut adapter = GtecAdapter {
            name: "TestGtec".into(),
            desc,
            rx,
            read_thread: None,
            connected_sent: false,
        };
        adapter.disconnect().await;
    }
}
