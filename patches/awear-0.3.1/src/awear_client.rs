//! BLE scanning, connection, authentication, and data streaming for AWEAR devices.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use log::{debug, error, info, warn};
use tokio::sync::mpsc;
use uuid::Uuid;
use webbluetooth::chooser::Candidate;
use webbluetooth::stream::StreamExt;
use webbluetooth::uuid::BluetoothUuid;
use webbluetooth::{
    Bluetooth, BluetoothDevice, DeviceFilter, Grant, LeScanOptions, RemoteGattCharacteristic,
    RemoteGattServer, RequestDeviceOptions,
};

use crate::parse;
use crate::platform;
use crate::protocol::*;
use crate::types::*;

// ── GATT helpers ──────────────────────────────────────────────────────────────

// The adapter session is `Bluetooth::shared()`: one per process, cloned by
// every caller. It has to be shared, because an `AwearDevice` is only usable
// through the session that found it and the TUI scans with one `AwearClient`
// and connects with another.

/// What adopting a scanned device grants: the AWEAR service, and nothing else.
///
/// A Web Bluetooth grant covers exactly the services it lists, and
/// `get_primary_service` refuses everything else.
fn awear_grant() -> Result<Grant> {
    Ok(Grant::new().service(AWEAR_SERVICE_UUID)?)
}

/// Pick one characteristic out of a service's discovered set.
fn find_char(chars: &[RemoteGattCharacteristic], uuid: Uuid) -> Result<RemoteGattCharacteristic> {
    let want = BluetoothUuid::from(uuid);
    chars
        .iter()
        .find(|c| *c.uuid() == want)
        .cloned()
        .ok_or_else(|| anyhow!("Characteristic {uuid} not found"))
}

/// Where the dispatcher writes replies (the handshake's `CRPL:`).
///
/// The TX characteristic in use; a recorder in the tests, so the client logic
/// runs against a scripted device with no radio.
pub(crate) trait TxSink {
    async fn write(&self, data: &[u8]) -> Result<()>;
}

impl TxSink for RemoteGattCharacteristic {
    async fn write(&self, data: &[u8]) -> Result<()> {
        Ok(self.write_value_without_response(data).await?)
    }
}

/// A discovered AWEAR device ready for connection.
#[derive(Clone, Debug)]
pub struct AwearDevice {
    pub name: String,
    pub id: String,
    pub rssi: i16,
    pub(crate) device: BluetoothDevice,
}

/// Handle to a connected AWEAR device for sending commands.
pub struct AwearHandle {
    gatt: RemoteGattServer,
    tx_char: RemoteGattCharacteristic,
}

impl AwearHandle {
    /// Send a raw command string to the device.
    pub async fn send_command(&self, cmd: &str) -> Result<()> {
        let data = cmd.as_bytes();
        self.tx_char.write_value_without_response(data).await?;
        debug!("Sent command: {} ({} bytes)", cmd, data.len());
        Ok(())
    }

    /// Send START command to begin EEG streaming.
    pub async fn start(&self) -> Result<()> {
        self.send_command(command::START).await
    }

    /// Send STOP command to halt EEG streaming.
    pub async fn stop(&self) -> Result<()> {
        self.send_command(command::STOP).await
    }

    /// Set the device clock to the current time (`TIME: <unix seconds>`).
    ///
    /// The device stamps what it records with this clock, including EEG kept
    /// in its EEPROM while disconnected.
    pub async fn set_time(&self) -> Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .context("system clock is before the Unix epoch")?
            .as_secs();
        let now = u32::try_from(now).context("time does not fit the device clock")?;
        self.send_command(&command::set_time(now)).await
    }

    /// Ask the device to send the EEG saved in its EEPROM (`SSE:0`), or to
    /// send it and erase it once the transfer completes (`SSE:1`).
    ///
    /// Stop a large transfer with [`AwearHandle::stop_eeprom_sync`].
    pub async fn sync_eeprom(&self, erase_after: bool) -> Result<()> {
        self.send_command(&command::sync_eeprom(erase_after)).await
    }

    /// Stop sending saved EEG (`SSSE`).
    pub async fn stop_eeprom_sync(&self) -> Result<()> {
        self.send_command(command::STOP_EEPROM_SYNC).await
    }

    /// Erase all saved EEG without sending it (`DSE`). Cannot be undone.
    pub async fn erase_eeprom(&self) -> Result<()> {
        self.send_command(command::ERASE_EEPROM).await
    }

    /// Send EEG delta-compressed (`SQE:1`, format 8) or raw (`SQE:0`, format 7).
    pub async fn set_quantized_eeg(&self, on: bool) -> Result<()> {
        self.send_command(&command::quantized_eeg(on)).await
    }

    /// Send saved EEG automatically on every connection (`SSEC:`).
    pub async fn set_sync_on_connect(&self, on: bool) -> Result<()> {
        self.send_command(&command::sync_on_connect(on)).await
    }

    /// Have the device generate `seconds` of test EEG in its EEPROM, stamped
    /// from `start_unix_secs` (`STOP`, then `CEE:<start>:<seconds>`).
    pub async fn generate_test_eeg(&self, start_unix_secs: u32, seconds: u32) -> Result<()> {
        self.stop().await?;
        self.send_command(&command::generate_test_eeg(start_unix_secs, seconds))
            .await
    }

    /// Check if the device is still connected at the BLE adapter level.
    pub fn is_connected(&self) -> bool {
        self.gatt.connected()
    }

    /// Disconnect from the device.
    pub async fn disconnect(&self) -> Result<()> {
        self.gatt.disconnect();
        Ok(())
    }
}

/// AWEAR BLE client for scanning and connecting.
pub struct AwearClient {
    pub config: AwearClientConfig,
}

impl AwearClient {
    pub fn new(config: AwearClientConfig) -> Self {
        Self { config }
    }

    /// Scan for all nearby AWEAR devices, strongest signal first.
    ///
    /// Every device returned has already been granted access to the AWEAR
    /// service, so [`AwearClient::connect_to`] does not have to scan again.
    pub async fn scan_all(&self) -> Result<Vec<AwearDevice>> {
        let bluetooth = Bluetooth::shared();

        // Waits for the adapter's first state report — what the old macOS
        // "wait for poweredOn" polling loop was doing by hand.
        bluetooth
            .availability()
            .await
            .context("Bluetooth is not usable")?;

        info!(
            "Starting AWEAR device scan ({}s timeout)",
            self.config.scan_timeout_secs
        );

        // Unfiltered, because the name match below is a case-insensitive
        // substring and a scan filter can only express a case-sensitive
        // prefix. The name often arrives in a scan response after the first
        // advertisement, so sightings are merged per id and matched at the end.
        let mut scan = bluetooth
            .request_le_scan(LeScanOptions::accept_all_advertisements())
            .await?;
        let mut seen: BTreeMap<String, Candidate> = BTreeMap::new();
        let window = Duration::from_secs(self.config.scan_timeout_secs);
        let _ = platform::timeout(window, async {
            while let Some(candidate) = scan.next().await {
                match seen.get_mut(&candidate.id) {
                    Some(known) => known.merge(candidate),
                    None => {
                        seen.insert(candidate.id.clone(), candidate);
                    }
                }
            }
        })
        .await;
        scan.stop(); // stop the radio before connecting to anything

        let prefix = self.config.name_prefix.to_uppercase();
        let grant = awear_grant()?;
        let mut devices = Vec::new();

        for (id, candidate) in seen {
            let Some(name) = candidate.name.clone() else {
                continue;
            };
            if !name.to_uppercase().contains(&prefix) {
                continue;
            }
            let rssi = candidate
                .rssi()
                .map_or(-127, |r| r.clamp(i16::MIN as i32, i16::MAX as i32) as i16);
            if rssi < self.config.min_rssi {
                continue;
            }
            // A scan grants nothing, so each sighting is adopted into a device
            // with the grant it will need once connected.
            match bluetooth.adopt_candidate(&candidate, grant.clone()).await {
                Ok(device) => {
                    info!("Found AWEAR device: {} (RSSI={})", name, rssi);
                    devices.push(AwearDevice {
                        name,
                        id,
                        rssi,
                        device,
                    });
                }
                Err(e) => warn!("{name} ({id}) could not be adopted: {e}"),
            }
        }

        devices.sort_by_key(|d| std::cmp::Reverse(d.rssi));
        info!("AWEAR devices found: {}", devices.len());
        Ok(devices)
    }

    /// Scan and connect to the strongest discovered device.
    ///
    /// In a browser this opens the browser's device chooser instead, because a
    /// page cannot scan: see [`AwearClient::request`]. Call it from a click.
    pub async fn connect(&self) -> Result<(mpsc::Receiver<AwearEvent>, AwearHandle)> {
        #[cfg(target_arch = "wasm32")]
        {
            let device = self.request().await?;
            return self.connect_to(device).await;
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.connect_strongest().await
    }

    /// Ask for one AWEAR device through the platform's device request — the
    /// browser's chooser on the web, the first match within the scan timeout
    /// natively.
    ///
    /// The request names the AWEAR service, because a Web Bluetooth grant
    /// covers exactly the services listed and `get_primary_service` refuses
    /// everything else. Matching is by name prefix, which is case-sensitive.
    pub async fn request(&self) -> Result<AwearDevice> {
        let bluetooth = Bluetooth::shared();
        bluetooth
            .availability()
            .await
            .context("Bluetooth is not usable")?;
        let options = RequestDeviceOptions::new()
            .filter(DeviceFilter::new().name_prefix(self.config.name_prefix.clone()))
            .optional_service(AWEAR_SERVICE_UUID)?;
        let chooser = webbluetooth::chooser::FirstMatch::with_timeout(Duration::from_secs(
            self.config.scan_timeout_secs,
        ));
        let device = bluetooth
            .request_device_with(options, &chooser)
            .await
            .map_err(|e| anyhow!("No AWEAR device chosen: {e}"))?;
        let id = device.id().to_owned();
        let name = device.name().unwrap_or_else(|| id.clone());
        info!("Requested AWEAR device: {name}");
        // A request reports no signal strength.
        Ok(AwearDevice {
            name,
            id,
            rssi: 0,
            device,
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn connect_strongest(&self) -> Result<(mpsc::Receiver<AwearEvent>, AwearHandle)> {
        let devices = self.scan_all().await?;
        let device = devices
            .into_iter()
            .next()
            .context("No AWEAR devices found")?;
        self.connect_to(device).await
    }

    /// Connect to a specific AWEAR device.
    pub async fn connect_to(
        &self,
        device: AwearDevice,
    ) -> Result<(mpsc::Receiver<AwearEvent>, AwearHandle)> {
        let device_name = device.name.clone();
        let gatt = device.device.gatt();

        info!("Connecting to AWEAR device: {}", device_name);

        // `connect()` has no deadline of its own — it waits for the peripheral
        // to come into range for as long as that takes — so one is imposed.
        platform::timeout(
            Duration::from_secs(self.config.connect_timeout_secs),
            gatt.connect(),
        )
        .await
        .map_err(|_| anyhow!("Connection timeout"))?
        .context("Connection failed")?;

        info!("Connected, discovering services...");

        let service = platform::timeout(
            Duration::from_secs(15),
            gatt.get_primary_service(AWEAR_SERVICE_UUID),
        )
        .await
        .map_err(|_| anyhow!("Service discovery timeout"))?
        .context("Service discovery failed")?;
        let chars = service.get_characteristics(None).await?;

        // Find TX and RX characteristics
        let tx_char =
            find_char(&chars, AWEAR_TX_CHARACTERISTIC).context("TX characteristic not found")?;
        let rx_char =
            find_char(&chars, AWEAR_RX_CHARACTERISTIC).context("RX characteristic not found")?;

        info!(
            "AWEAR service discovered — TX={} RX={}",
            tx_char.uuid(),
            rx_char.uuid()
        );

        // Subscribe to RX notifications
        let notifications = rx_char.start_notifications().await?.boxed();

        let (tx, rx) = mpsc::channel::<AwearEvent>(512);

        // Disconnect watcher: fires when the BLE link drops, often sooner than
        // the notification stream closes. The dispatcher still sends its own
        // `Disconnected` when the stream ends; receivers stop at the first.
        let disconnect_tx = tx.clone();
        let device_id = device.id.clone();
        let mut disconnects = device.device.watch_disconnect();
        platform::spawn(async move {
            if disconnects.next().await.is_some() {
                info!("Device {device_id} disconnected");
                let _ = disconnect_tx.send(AwearEvent::Disconnected).await;
            }
        });

        // Spawn notification dispatcher
        let tx_clone = tx.clone();
        let tx_char_clone = tx_char.clone();
        let device_name_clone = device_name.clone();

        platform::spawn(async move {
            if let Err(e) =
                notification_dispatcher(notifications, tx_clone, tx_char_clone, device_name_clone)
                    .await
            {
                error!("Notification dispatcher error: {}", e);
            }
        });

        let _ = tx.send(AwearEvent::Connected(device_name)).await;

        let handle = AwearHandle { gatt, tx_char };

        Ok((rx, handle))
    }
}

/// Background task that receives BLE notifications and dispatches events.
///
/// Every message arrives LUCA-framed: a 36-byte header, then the number of
/// parts it announces. [`parse::LucaAssembler`] rebuilds the messages; this
/// loop acts on them.
pub(crate) async fn notification_dispatcher<N, T>(
    mut notifications: N,
    tx: mpsc::Sender<AwearEvent>,
    tx_char: T,
    device_name: String,
) -> Result<()>
where
    N: webbluetooth::stream::Stream<Item = Vec<u8>> + Unpin,
    T: TxSink,
{
    let mut assembler = parse::LucaAssembler::new();
    let mut device_ready = false;
    let mut handshake = Handshake::default();
    let mut last_counter: Option<u32> = None;
    // The last battery and signal reported, so header values that repeat
    // every second are only reported when they change.
    let mut last_status: (u16, i16) = (0, 0);
    let mut lost_packets: u64 = 0;

    info!("Waiting for AWEAR handshake...");

    while let Some(value) = notifications.next().await {
        let data = &value[..];
        if data.is_empty() {
            continue;
        }

        let message = match assembler.push(data) {
            parse::LucaEvent::Message(m) => m,
            parse::LucaEvent::Pending => continue,
            parse::LucaEvent::InvalidFormat(f) => {
                warn!("Invalid data format: {f}");
                continue;
            }
            parse::LucaEvent::Orphan => {
                // Unframed, newline-terminated text: handled the same as a
                // text message, for devices that send it that way.
                if data.last() == Some(&b'\n') {
                    let text = String::from_utf8_lossy(data).trim().to_string();
                    handle_text(&text, &tx, &tx_char, &mut device_ready, &mut handshake).await;
                } else {
                    debug!("Data with no LUCA header ({} bytes)", data.len());
                }
                continue;
            }
        };

        // Live messages carry the battery and signal in their header.
        let h = &message.header;
        if !h.from_eeprom && h.battery_mv != 0 && (h.battery_mv, h.rssi) != last_status {
            if h.battery_mv != last_status.0 {
                let pct = parse::battery_mv_to_percent(u32::from(h.battery_mv));
                let _ = tx.send(AwearEvent::Battery(pct)).await;
            }
            if h.rssi != last_status.1 {
                let rssi = h.rssi.clamp(i8::MIN.into(), i8::MAX.into()) as i8;
                let _ = tx.send(AwearEvent::Signal(rssi)).await;
            }
            last_status = (h.battery_mv, h.rssi);
        }

        if message.format.is_eeg() {
            if !device_ready {
                continue;
            }
            let counter = message.header.counter;
            if let Some(prev) = last_counter {
                let expected = prev.wrapping_add(1);
                if counter != expected {
                    if counter <= prev {
                        warn!("Duplicated EEG packet: {counter} after {prev}");
                    } else {
                        lost_packets += u64::from(counter - expected);
                        warn!("Lost EEG packets: {lost_packets}");
                    }
                }
            }
            last_counter = Some(counter);

            match parse::decode_eeg(message.format, &message.payload) {
                Some(samples) if !samples.is_empty() => {
                    let reading = EegReading {
                        sequence: counter,
                        timestamp: message.header.timestamp,
                        from_eeprom: message.header.from_eeprom,
                        samples,
                    };
                    let _ = tx.send(AwearEvent::Eeg(reading)).await;
                }
                Some(_) => {}
                None => warn!(
                    "Undecodable EEG block ({:?}, {} bytes)",
                    message.format,
                    message.payload.len()
                ),
            }
            continue;
        }

        let text = String::from_utf8_lossy(&message.payload).trim().to_string();
        handle_text(&text, &tx, &tx_char, &mut device_ready, &mut handshake).await;
    }

    info!("Device {} disconnected", device_name);
    let _ = tx.send(AwearEvent::Disconnected).await;
    Ok(())
}

/// Handshake state: the reply sent, which the ready packet must echo.
#[derive(Default)]
struct Handshake {
    reply: Option<String>,
}

/// Act on one text message: the handshake, battery and signal reports, or
/// anything else as [`AwearEvent::Misc`].
async fn handle_text<T: TxSink>(
    text: &str,
    tx: &mpsc::Sender<AwearEvent>,
    tx_char: &T,
    device_ready: &mut bool,
    handshake: &mut Handshake,
) {
    if let Some(challenge) = text.strip_prefix(AWEAR_CONNECTED_PREFIX) {
        info!("Received handshake: AWEAR_CONNECTED:{}", challenge);
        if challenge.len() == 8 {
            if let Some(reply) = compute_challenge_reply(challenge) {
                info!("Sending challenge reply: {}", reply);
                handshake.reply = reply
                    .strip_prefix(CHALLENGE_REPLY_PREFIX)
                    .map(str::to_string);
                if let Err(e) = tx_char.write(reply.as_bytes()).await {
                    error!("Failed to send CRPL: {}", e);
                }
            }
        }
        return;
    }

    if let Some(info) = parse::parse_ready(text) {
        // The device must echo the reply that was sent, or the connection is
        // refused.
        if handshake.reply.as_deref() != Some(info.reply_echo.as_str()) {
            warn!("Invalid ReadyPacket: cannot connect ({text})");
            let _ = tx
                .send(AwearEvent::Status("Invalid ReadyPacket".into()))
                .await;
            return;
        }
        info!(
            "Device authenticated: board={:?} firmware={} bootloader={}",
            info.board,
            info.firmware.map_or("?".into(), |v| v.to_string()),
            info.bootloader.map_or("?".into(), |v| v.to_string()),
        );
        *device_ready = true;
        let _ = tx.send(AwearEvent::DeviceInfo(info)).await;
        let _ = tx.send(AwearEvent::Ready).await;
        return;
    }

    if text == AWEAR_LOW_POWER_MESSAGE {
        warn!("Device reported low power and will disconnect");
        let _ = tx.send(AwearEvent::Status(text.to_string())).await;
        return;
    }

    if let Some(mv_str) = text.strip_prefix("Battery mV:") {
        if let Ok(mv) = mv_str.trim().parse::<u32>() {
            let _ = tx
                .send(AwearEvent::Battery(parse::battery_mv_to_percent(mv)))
                .await;
        }
        return;
    }

    if let Some(rssi_str) = text.strip_prefix("RSSI DBm:") {
        if let Ok(rssi) = rssi_str.trim().parse::<i8>() {
            let _ = tx.send(AwearEvent::Signal(rssi)).await;
        }
        return;
    }

    if !text.is_empty() {
        debug!("RX text: {}", text);
        let _ = tx.send(AwearEvent::Misc(text.to_string())).await;
    }
}

// ── Mock-device tests ─────────────────────────────────────────────────────────
//
// The dispatcher is the whole of the client's protocol logic, and it takes its
// notifications as a stream and its writes through `TxSink`. Here a scripted
// device stands in for both, framing its messages the way a real one does
// (a LUCA header, then the parts), so the tests exercise exactly the code a
// real connection runs — no radio involved.
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};
    use std::task::{Context as TaskContext, Poll};
    use webbluetooth::stream::Stream;

    /// The radio: notifications delivered in order, then the link closes.
    struct MockLink(VecDeque<Vec<u8>>);

    impl Stream for MockLink {
        type Item = Vec<u8>;
        fn poll_next(mut self: Pin<&mut Self>, _: &mut TaskContext<'_>) -> Poll<Option<Vec<u8>>> {
            Poll::Ready(self.0.pop_front())
        }
    }

    /// Records everything the client writes to the device.
    #[derive(Clone, Default)]
    struct Recorder(Arc<Mutex<Vec<Vec<u8>>>>);

    impl TxSink for Recorder {
        async fn write(&self, data: &[u8]) -> Result<()> {
            self.0.lock().unwrap().push(data.to_vec());
            Ok(())
        }
    }

    /// A scripted AWEAR device: builds the notifications it would send.
    #[derive(Default)]
    struct MockDevice {
        notifications: Vec<Vec<u8>>,
        /// Largest part, as a BLE MTU would cap it.
        part_size: usize,
    }

    impl MockDevice {
        fn new() -> Self {
            Self {
                notifications: Vec::new(),
                part_size: 20,
            }
        }

        fn header(format: u32, counter: u32, timestamp: u32, last: u16, parts: u16) -> Vec<u8> {
            Self::header_with(format, counter, timestamp, last, parts, 0, 0, false)
        }

        #[allow(clippy::too_many_arguments)]
        fn header_with(
            format: u32,
            counter: u32,
            timestamp: u32,
            last: u16,
            parts: u16,
            battery_mv: u16,
            rssi: i16,
            saved: bool,
        ) -> Vec<u8> {
            let mut d = vec![0u8; 36];
            d[20..22].copy_from_slice(&battery_mv.to_le_bytes());
            d[22..24].copy_from_slice(&rssi.to_le_bytes());
            d[24] = u8::from(saved);
            d[..4].copy_from_slice(b"LUCA");
            d[4..8].copy_from_slice(&format.to_be_bytes());
            d[8..12].copy_from_slice(&counter.to_le_bytes());
            d[28..32].copy_from_slice(&timestamp.to_le_bytes());
            d[32..34].copy_from_slice(&last.to_le_bytes());
            d[34..36].copy_from_slice(&parts.to_le_bytes());
            d
        }

        /// One LUCA message: a header, then the payload in parts.
        fn message(mut self, format: u32, counter: u32, timestamp: u32, payload: &[u8]) -> Self {
            let parts: Vec<&[u8]> = payload.chunks(self.part_size).collect();
            let last = parts.last().map_or(0, |p| p.len());
            self.notifications.push(Self::header(
                format,
                counter,
                timestamp,
                last as u16,
                parts.len() as u16,
            ));
            self.notifications.extend(parts.iter().map(|p| p.to_vec()));
            self
        }

        /// An EEG block with the header fields the device fills in: the
        /// battery and RSSI, and whether it is replayed from the EEPROM.
        fn eeg_full(
            mut self,
            counter: u32,
            ts: u32,
            raw: &[i16],
            mv: u16,
            rssi: i16,
            saved: bool,
        ) -> Self {
            let payload: Vec<u8> = raw.iter().flat_map(|v| v.to_le_bytes()).collect();
            let parts: Vec<&[u8]> = payload.chunks(self.part_size).collect();
            let last = parts.last().map_or(0, |p| p.len()) as u16;
            self.notifications.push(Self::header_with(
                7,
                counter,
                ts,
                last,
                parts.len() as u16,
                mv,
                rssi,
                saved,
            ));
            self.notifications.extend(parts.iter().map(|p| p.to_vec()));
            self
        }

        fn raw(mut self, data: &[u8]) -> Self {
            self.notifications.push(data.to_vec());
            self
        }

        fn challenge(self, challenge: &str) -> Self {
            self.message(
                2,
                1,
                0,
                format!("{AWEAR_CONNECTED_PREFIX}{challenge}").as_bytes(),
            )
        }

        /// A full handshake: challenge, then a ready packet echoing the
        /// reply the client should have sent.
        fn ready(self) -> Self {
            self.challenge(CHALLENGE)
                .message(2, 2, 0, ready_packet(CHALLENGE).as_bytes())
        }

        fn text(self, text: &str) -> Self {
            self.message(4, 0, 0, text.as_bytes())
        }

        fn eeg_int16(self, counter: u32, timestamp: u32, raw: &[i16]) -> Self {
            let payload: Vec<u8> = raw.iter().flat_map(|v| v.to_le_bytes()).collect();
            self.message(7, counter, timestamp, &payload)
        }

        fn eeg_delta(self, counter: u32, raw: &[i16]) -> Self {
            self.message(8, counter, 0, &encode_delta(raw))
        }

        fn eeg_hex(self, counter: u32, raw: &[i16]) -> Self {
            let bytes: Vec<u8> = raw.iter().flat_map(|v| v.to_be_bytes()).collect();
            self.message(1, counter, 0, hex::encode_upper(bytes).as_bytes())
        }

        /// Run the client against this script; return what it emitted and
        /// what it wrote back.
        async fn run(self) -> (Vec<AwearEvent>, Vec<Vec<u8>>) {
            let (tx, mut rx) = mpsc::channel(1024);
            let recorder = Recorder::default();
            let link = MockLink(self.notifications.into());
            notification_dispatcher(link, tx, recorder.clone(), "AWEAR-TEST".into())
                .await
                .unwrap();
            let mut events = Vec::new();
            while let Ok(event) = rx.try_recv() {
                events.push(event);
            }
            let writes = recorder.0.lock().unwrap().clone();
            (events, writes)
        }
    }

    const CHALLENGE: &str = "1A2B3C4D";
    /// Firmware 1.4.12, bootloader 2.0.0.
    const FIRMWARE: u32 = (1 << 24) | (4 << 16) | 12;
    const BOOTLOADER: u32 = 2 << 24;

    fn reply_hex(challenge: &str) -> String {
        compute_challenge_reply(challenge).unwrap()[CHALLENGE_REPLY_PREFIX.len()..].to_string()
    }

    fn ready_packet(challenge: &str) -> String {
        format!(
            "AWEAR_READY:{}:A:{FIRMWARE}:244:{BOOTLOADER}",
            reply_hex(challenge)
        )
    }

    /// The device's format-8 encoding, for building test traffic: the first
    /// sample absolute, then a 7-bit delta where it fits and a 15-bit
    /// absolute value where it does not.
    fn encode_delta(raw: &[i16]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut prev: i32 = 0;
        for (i, &v) in raw.iter().enumerate() {
            let delta = v as i32 - prev;
            if i > 0 && (-64..=63).contains(&delta) {
                out.push((delta & 0x7f) as u8);
            } else {
                assert!((0..=0x7fff).contains(&v), "absolute codes are 15-bit");
                out.push(0x80 | (v >> 8) as u8);
                out.push(v as u8);
            }
            prev = v as i32;
        }
        out
    }

    fn eeg(events: &[AwearEvent]) -> Vec<&EegReading> {
        events
            .iter()
            .filter_map(|e| match e {
                AwearEvent::Eeg(r) => Some(r),
                _ => None,
            })
            .collect()
    }

    fn shifted(raw: &[i16]) -> Vec<i16> {
        raw.iter().map(|v| v - EEG_DC_OFFSET).collect()
    }

    /// Enough samples to need several parts.
    fn waveform(n: usize) -> Vec<i16> {
        (0..n)
            .map(|i| 8000 + ((i as i16 * 37) % 200) - 100)
            .collect()
    }

    #[tokio::test]
    async fn handshake_replies_with_crpl_then_reports_ready() {
        let (events, writes) = MockDevice::new().ready().run().await;
        assert_eq!(
            writes,
            vec![compute_challenge_reply(CHALLENGE).unwrap().into_bytes()]
        );
        let AwearEvent::DeviceInfo(info) = &events[0] else {
            panic!("{events:?}")
        };
        assert_eq!(info.board, crate::parse::BoardType::Awear);
        assert_eq!(info.firmware.unwrap().to_string(), "1.4.12");
        assert_eq!(info.bootloader.unwrap().to_string(), "2.0.0");
        assert_eq!(info.part_size, Some(244));
        assert!(matches!(events[1], AwearEvent::Ready));
        assert!(matches!(events.last(), Some(AwearEvent::Disconnected)));
    }

    #[tokio::test]
    async fn ready_with_wrong_echo_is_refused() {
        let raw = waveform(4);
        let (events, _) = MockDevice::new()
            .challenge(CHALLENGE)
            .message(2, 2, 0, ready_packet("00000000").as_bytes())
            .eeg_int16(1, 0, &raw)
            .run()
            .await;
        assert!(!events.iter().any(|e| matches!(e, AwearEvent::Ready)));
        assert!(matches!(&events[0], AwearEvent::Status(s) if s == "Invalid ReadyPacket"));
        assert!(eeg(&events).is_empty());
    }

    #[tokio::test]
    async fn malformed_challenge_gets_no_reply() {
        let (_, writes) = MockDevice::new().challenge("XYZ").run().await;
        assert!(writes.is_empty());
    }

    #[tokio::test]
    async fn eeg_before_ready_is_ignored() {
        let raw = waveform(8);
        let (events, _) = MockDevice::new()
            .eeg_int16(1, 0, &raw)
            .ready()
            .eeg_int16(2, 0, &raw)
            .run()
            .await;
        let readings = eeg(&events);
        assert_eq!(readings.len(), 1);
        assert_eq!(readings[0].sequence, 2);
    }

    #[tokio::test]
    async fn int16_block_across_parts() {
        let raw = waveform(256);
        let (events, _) = MockDevice::new()
            .ready()
            .eeg_int16(7, 1_760_000_000, &raw)
            .run()
            .await;
        let readings = eeg(&events);
        assert_eq!(readings.len(), 1);
        assert_eq!(readings[0].sequence, 7);
        assert_eq!(readings[0].timestamp, 1_760_000_000);
        assert_eq!(readings[0].samples, shifted(&raw));
    }

    #[tokio::test]
    async fn delta_block_round_trips() {
        // Includes jumps too large for a delta, forcing absolute codes.
        let mut raw = waveform(256);
        raw[100] = 20000;
        raw[101] = 500;
        let (events, _) = MockDevice::new().ready().eeg_delta(1, &raw).run().await;
        assert_eq!(eeg(&events)[0].samples, shifted(&raw));
    }

    #[tokio::test]
    async fn hex_block_decodes() {
        let raw = waveform(64);
        let (events, _) = MockDevice::new().ready().eeg_hex(1, &raw).run().await;
        assert_eq!(eeg(&events)[0].samples, shifted(&raw));
    }

    #[tokio::test]
    async fn packet_loss_and_duplicates_keep_the_data() {
        let raw = waveform(4);
        let (events, _) = MockDevice::new()
            .ready()
            .eeg_int16(1, 0, &raw)
            .eeg_int16(2, 0, &raw)
            .eeg_int16(5, 0, &raw) // 3 and 4 lost
            .eeg_int16(5, 0, &raw) // duplicate
            .run()
            .await;
        let seqs: Vec<u32> = eeg(&events).iter().map(|r| r.sequence).collect();
        assert_eq!(seqs, vec![1, 2, 5, 5]);
    }

    #[tokio::test]
    async fn eeprom_replay_is_flagged_with_its_recorded_time() {
        let raw = waveform(256);
        let (events, _) = MockDevice::new()
            .ready()
            .eeg_full(1, 1_700_000_000, &raw, 0, 0, true)
            .eeg_full(2, 1_760_000_000, &raw, 0, 0, false)
            .run()
            .await;
        let r = eeg(&events);
        assert!(r[0].from_eeprom && !r[1].from_eeprom);
        assert_eq!(
            (r[0].timestamp, r[1].timestamp),
            (1_700_000_000, 1_760_000_000)
        );
    }

    #[tokio::test]
    async fn header_battery_and_signal_reported_on_change() {
        let raw = waveform(4);
        let (events, _) = MockDevice::new()
            .ready()
            .eeg_full(1, 0, &raw, 3700, -60, false)
            .eeg_full(2, 0, &raw, 3700, -60, false) // unchanged: nothing new
            .eeg_full(3, 0, &raw, 3700, -55, false) // signal only
            .eeg_full(4, 0, &raw, 4000, -55, true) // saved: ignored
            .run()
            .await;
        let status: Vec<String> = events
            .iter()
            .filter_map(|e| match e {
                AwearEvent::Battery(p) => Some(format!("bat {p}")),
                AwearEvent::Signal(s) => Some(format!("sig {s}")),
                _ => None,
            })
            .collect();
        assert_eq!(status, ["bat 50", "sig -60", "sig -55"]);
    }

    #[tokio::test]
    async fn out_of_range_block_is_dropped() {
        let (events, _) = MockDevice::new()
            .ready()
            .eeg_int16(1, 0, &[-30000])
            .run()
            .await;
        assert!(eeg(&events).is_empty());
    }

    #[tokio::test]
    async fn battery_signal_status_and_misc_text() {
        let (events, _) = MockDevice::new()
            .text("Battery mV: 3700")
            .text("RSSI DBm: -61")
            .text(AWEAR_LOW_POWER_MESSAGE)
            .text("Unknown command: FOO")
            .run()
            .await;
        assert!(matches!(events[0], AwearEvent::Battery(50)));
        assert!(matches!(events[1], AwearEvent::Signal(-61)));
        assert!(matches!(&events[2], AwearEvent::Status(s) if s == AWEAR_LOW_POWER_MESSAGE));
        assert!(matches!(&events[3], AwearEvent::Misc(s) if s == "Unknown command: FOO"));
    }

    #[tokio::test]
    async fn long_text_spans_parts() {
        let long = "x".repeat(70);
        let (events, _) = MockDevice::new().text(&long).run().await;
        assert!(matches!(&events[0], AwearEvent::Misc(s) if *s == long));
    }

    #[tokio::test]
    async fn invalid_format_and_orphan_parts_are_skipped() {
        let raw = waveform(4);
        let (events, _) = MockDevice::new()
            .ready()
            .message(5, 0, 0, &[1, 2, 3, 4]) // format 5 is rejected
            .raw(&[0xde, 0xad]) // no header to belong to
            .eeg_int16(1, 0, &raw)
            .run()
            .await;
        assert_eq!(eeg(&events).len(), 1);
        assert!(!events.iter().any(|e| matches!(e, AwearEvent::Misc(_))));
    }

    #[tokio::test]
    async fn interrupted_message_is_discarded() {
        let raw = waveform(64);
        let mut device = MockDevice::new().ready().eeg_int16(1, 0, &raw);
        // Cut the first block short, then send a complete one.
        device.notifications.pop();
        let (events, _) = device.eeg_int16(2, 0, &raw).run().await;
        let readings = eeg(&events);
        assert_eq!(readings.len(), 1);
        assert_eq!(readings[0].sequence, 2);
    }

    #[tokio::test]
    async fn unframed_text_still_works() {
        let (events, writes) = MockDevice::new()
            .raw(b"AWEAR_CONNECTED:00000000\n")
            .raw(format!("{}\n", ready_packet("00000000")).as_bytes())
            .run()
            .await;
        assert_eq!(writes.len(), 1);
        assert!(events.iter().any(|e| matches!(e, AwearEvent::Ready)));
    }

    #[tokio::test]
    async fn closed_link_reports_disconnected_once_at_the_end() {
        let (events, _) = MockDevice::new().ready().run().await;
        let n = events
            .iter()
            .filter(|e| matches!(e, AwearEvent::Disconnected))
            .count();
        assert_eq!(n, 1);
        assert!(matches!(events.last(), Some(AwearEvent::Disconnected)));
    }
}
