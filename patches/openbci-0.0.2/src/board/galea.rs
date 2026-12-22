//! Galea research headset — 24-channel EEG+EMG over UDP.
//!
//! [Galea](https://galea.co/) is OpenBCI's high-channel-count research headset.
//! Data arrives over UDP (port 2390) in 114-byte packages, up to 25 per
//! datagram.
//!
//! ## Channel assignment
//!
//! | Channels | Signal | Default gain |
//! |---|---|---|
//! | 0–7   | Upper-face EMG (frontalis, corrugator, …) | 4× |
//! | 8–17  | EEG (10-20 montage) | 12× |
//! | 18–21 | Auxiliary EMG | 4× |
//! | 22–23 | Reserved | 12× |
//!
//! ## Package layout (114 bytes, little-endian fields)
//!
//! ```text
//! Byte   0       : package number (rolling 0–255)
//! Bytes  1–4     : EDA, float32, volts
//! Bytes  5–76    : 24 EXG channels × 3 bytes (24-bit signed, big-endian)
//! Byte   77      : battery level (%)
//! Bytes  78–79   : temperature × 100, uint16
//! Bytes  80–83   : PPG red, int32
//! Bytes  84–87   : PPG infrared, int32
//! Bytes  88–95   : device timestamp, uint64, µs
//! Bytes  96–101  : accelerometer X, Y, Z, int16
//! Bytes  102–107 : gyroscope X, Y, Z, int16
//! Bytes  108–113 : magnetometer X, Y (13-bit), Z (15-bit)
//! ```
//!
//! Times are the device's, mapped to the host clock with the mean of the last
//! ten (host − device) offsets, less half the round-trip time `calc_time`
//! measures (three times on start and on stop). The auxiliary data —
//! EDA, PPG, temperature, battery, IMU — is reported every fifth package, on
//! [`GaleaBoard::take_aux_receiver`].

use std::collections::VecDeque;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::{Board, ConfigurableBoard};
use crate::channel_config::{track_sampling_rate, ChannelConfig, CommandType, GainTracker, GALEA_CHANNEL_LETTERS};
use crate::electrode::ElectrodeLayout;
use crate::error::{OpenBciError, Result};
use crate::packet::cast_24bit_to_i32;
use crate::sample::{now, Sample, StreamHandle};

// ─────────────────────────────────────────────────────────────────────────────

/// UDP port on which the Galea streams.
const GALEA_PORT: u16 = 2390;
/// One package.
pub const PACKAGE_SIZE: usize = 114;
/// The most packages one datagram carries.
pub const MAX_PACKAGES: usize = 25;
const MAX_TRANSACTION: usize = PACKAGE_SIZE * MAX_PACKAGES;
/// The socket timeout (s).
const SOCKET_TIMEOUT: Duration = Duration::from_secs(2);
const EDA_COEFFICIENT_1: f64 = 3_724_389.832_78;
const EDA_COEFFICIENT_2: f64 = 1_652_406.914_47;

fn le_i16(b: &[u8]) -> f64 {
    f64::from(i16::from_le_bytes([b[0], b[1]]))
}

/// `cast_13bit_to_int32_swap_order`.
fn le_13bit(b: &[u8]) -> f64 {
    let v = i32::from(b[1]) << 8 | i32::from(b[0]);
    f64::from(if b[1] > 0x0F { v | !0x1FFF } else { v })
}

/// `cast_15bit_to_int32_swap_order`.
fn le_15bit(b: &[u8]) -> f64 {
    let v = i32::from(b[1]) << 8 | i32::from(b[0]);
    f64::from(if b[1] > 0x3F { v | !0x7FFF } else { v })
}

// ─────────────────────────────────────────────────────────────────────────────

/// One package's auxiliary data, sent
/// every fifth package.
#[derive(Debug, Clone)]
pub struct GaleaSample {
    /// The package's EEG/EMG sample.
    pub base: Sample,
    /// EDA in volts.
    pub eda_volts: f32,
    /// EDA as conductance (µS), from the device calibration.
    pub eda_conductance: f64,
    /// Battery level 0-100%.
    pub battery: u8,
    /// Temperature in °C.
    pub temperature_c: f32,
    /// PPG red channel count.
    pub ppg_red: i32,
    /// PPG infrared channel count.
    pub ppg_ir: i32,
    /// Device time, seconds.
    pub device_timestamp: f64,
    /// Host time the datagram arrived, seconds.
    pub pc_timestamp: f64,
    /// Accelerometer [X, Y, Z] in g.
    pub accel: Option<[f64; 3]>,
    /// Gyroscope [X, Y, Z] in °/s.
    pub gyro: Option<[f64; 3]>,
    /// Magnetometer [X, Y, Z].
    pub magnetometer: Option<[f64; 3]>,
}

/// Decodes one package: the EXG sample, and the auxiliary data on every
/// fifth package.
pub fn decode_package(b: &[u8], gains: &GainTracker, time_delta: f64, half_rtt: f64, pc_timestamp: f64) -> (Sample, Option<GaleaSample>) {
    let packet_num = b[0];
    const EXG_SCALE: f64 = 4.5 / 8_388_607.0 * 1_000_000.0;
    let mut eeg = vec![0.0f64; 24];
    for (ch, v) in eeg.iter_mut().enumerate() {
        let off = 5 + ch * 3;
        *v = EXG_SCALE / gains.gain_for(ch) * f64::from(cast_24bit_to_i32(&b[off..off + 3]));
    }
    let device_timestamp = u64::from_le_bytes(b[88..96].try_into().expect("8 bytes")) as f64 / 1_000_000.0;
    let mut base = Sample::zeroed(24);
    base.sample_num = packet_num;
    base.eeg = eeg;
    base.timestamp = device_timestamp + time_delta - half_rtt;
    if !packet_num.is_multiple_of(5) {
        return (base, None);
    }
    let eda_volts = f32::from_le_bytes(b[1..5].try_into().expect("4 bytes"));
    let accel_scale = 8.0 / (2f64.powi(16) - 1.0);
    let gyro_scale = 1000.0 / (2f64.powi(16) - 1.0);
    let mag_xy = 2.6 / (2f64.powi(13) - 1.0);
    let mag_z = 5.0 / (2f64.powi(15) - 1.0);
    let aux = GaleaSample {
        base: base.clone(),
        eda_volts,
        eda_conductance: 1_000_000.0 / ((EDA_COEFFICIENT_1 * f64::from(eda_volts)) - EDA_COEFFICIENT_2),
        battery: b[77],
        temperature_c: f32::from(u16::from_le_bytes([b[78], b[79]])) / 100.0,
        ppg_red: i32::from_le_bytes(b[80..84].try_into().expect("4 bytes")),
        ppg_ir: i32::from_le_bytes(b[84..88].try_into().expect("4 bytes")),
        device_timestamp,
        pc_timestamp,
        accel: Some([accel_scale * le_i16(&b[96..]), accel_scale * le_i16(&b[98..]), accel_scale * le_i16(&b[100..])]),
        gyro: Some([gyro_scale * le_i16(&b[102..]), gyro_scale * le_i16(&b[104..]), gyro_scale * le_i16(&b[106..])]),
        magnetometer: Some([mag_xy * le_13bit(&b[108..]), mag_xy * le_13bit(&b[110..]), mag_z * le_15bit(&b[112..])]),
    };
    (base, Some(aux))
}

/// The mean of the last ten (host − device) offsets.
#[derive(Debug, Default)]
struct TimeSync(VecDeque<f64>);

impl TimeSync {
    fn add(&mut self, delta: f64) -> f64 {
        self.0.push_back(delta);
        while self.0.len() > 10 {
            self.0.pop_front();
        }
        self.0.iter().sum::<f64>() / self.0.len() as f64
    }
}

/// Finds a Galea by SSDP (`M-SEARCH`, `LOCATION: http://<ip>`), the one
/// whose USN carries `serial_number` when given.
pub fn find_device(serial_number: &str, timeout: Duration) -> Option<String> {
    let ssdp = if cfg!(windows) { "192.168.137.255" } else { "239.255.255.250" };
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    let _ = sock.set_broadcast(true);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
    let msearch = format!(
        "M-SEARCH * HTTP/1.1\r\nHost: {ssdp}:1900\r\nMAN: ssdp:discover\r\nST: urn:schemas-upnp-org:device:Basic:1\r\nMX: 3\r\n\r\n\r\n"
    );
    sock.send_to(msearch.as_bytes(), (ssdp, 1900)).ok()?;
    let start = Instant::now();
    let mut buf = [0u8; 250];
    while start.elapsed() < timeout {
        let Ok((n, _)) = sock.recv_from(&mut buf) else { continue };
        if n <= 1 {
            continue;
        }
        let resp = String::from_utf8_lossy(&buf[..n]);
        let Some(at) = resp.find("LOCATION: http://") else { continue };
        let ip: String = resp[at + 17..].chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        if ip.split('.').count() != 4 {
            continue;
        }
        if serial_number.is_empty() || resp.contains(&format!("USN: uuid:{serial_number}::upnp:rootdevice")) {
            log::info!("use ip address {ip}");
            return Some(ip);
        }
    }
    log::error!("failed to find ip address");
    None
}

#[derive(Default)]
struct FirstData {
    got: Mutex<bool>,
    cv: Condvar,
}

/// Galea 24-channel EEG+EMG board.
///
/// # Channel layout
/// - Channels 0-7   → 8 EMG channels (gain 4×)
/// - Channels 8-17  → 10 EEG channels (gain 12×)
/// - Channels 18-21 → 4 auxiliary EMG channels (gain 4×)
/// - Channels 22-23 → 2 reserved channels
pub struct GaleaBoard {
    ip_address: String,
    serial_number: String,
    timeout: Duration,
    electrode_layout: ElectrodeLayout,
    gains: Arc<Mutex<GainTracker>>,
    socket: Option<UdpSocket>,
    streaming: bool,
    keep_alive: Arc<AtomicBool>,
    /// Half the last measured round trip (s), as `f64` bits.
    half_rtt: Arc<AtomicU64>,
    sampling_rate: u32,
    thread: Option<JoinHandle<()>>,
    aux_rx: Option<std::sync::mpsc::Receiver<GaleaSample>>,
}

impl GaleaBoard {
    /// Create a new Galea board driver.
    ///
    /// `ip_address` — the board's IP (empty = find it by SSDP).
    pub fn new(ip_address: impl Into<String>) -> Self {
        Self {
            ip_address: ip_address.into(),
            serial_number: String::new(),
            timeout: Duration::from_secs(5),
            electrode_layout: Self::default_layout(),
            gains: Arc::new(Mutex::new(GainTracker::galea())),
            socket: None,
            streaming: false,
            keep_alive: Arc::new(AtomicBool::new(false)),
            half_rtt: Arc::new(AtomicU64::new(0f64.to_bits())),
            sampling_rate: 250,
            thread: None,
            aux_rx: None,
        }
    }

    /// Builder: the serial number discovery must match.
    pub fn with_serial_number(mut self, serial: impl Into<String>) -> Self {
        self.serial_number = serial.into();
        self
    }

    /// Builder: how long discovery waits (1–600 s; 5 by default).
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        let secs = timeout.as_secs();
        self.timeout = if (1..=600).contains(&secs) { timeout } else { Duration::from_secs(5) };
        self
    }

    /// Builder: attach a custom electrode layout.
    ///
    /// The default layout already annotates channels 0–7 as EMG and 8–17 as
    /// EEG with generated labels (`"EMG1"`, `"EEG1"`, …).  Use this method to
    /// override with named 10-20 positions or custom labels.
    pub fn with_electrode_layout(mut self, layout: ElectrodeLayout) -> Self {
        self.electrode_layout = layout;
        self
    }

    /// Build the default electrode layout with signal-type annotations for all
    /// 24 Galea channels.
    fn default_layout() -> ElectrodeLayout {
        use crate::electrode::{Electrode, SignalType};
        let mut layout = ElectrodeLayout::new(24);
        for i in 0..8 {
            layout.set_electrode(i, Electrode { label: format!("EMG{}", i + 1), signal_type: SignalType::Emg, note: None });
        }
        for i in 8..18 {
            layout.set_electrode(i, Electrode { label: format!("EEG{}", i - 7), signal_type: SignalType::Eeg, note: None });
        }
        for i in 18..22 {
            layout.set_electrode(i, Electrode { label: format!("AUX{}", i - 17), signal_type: SignalType::Emg, note: None });
        }
        layout
    }

    /// The auxiliary data stream of the current `start_stream` (once).
    pub fn take_aux_receiver(&mut self) -> Option<std::sync::mpsc::Receiver<GaleaSample>> {
        self.aux_rx.take()
    }

    /// The current gains, as `get_gains` answers them (`4, 4, …`).
    pub fn gains_string(&self) -> String {
        self.gains.lock().expect("gains").gains_string()
    }

    /// `calc_time`: measures the round trip with the device's clock
    /// (`F4444444`), keeps half of it for the timestamps, and returns
    /// `{"pc_timestamp":…,"rtt":…,"timestamp_device":…}`.
    pub fn calc_time(&mut self) -> Result<String> {
        let sock = self.socket.as_ref().ok_or(OpenBciError::BoardNotPrepared)?;
        let start = now();
        if sock.send(b"F4444444")? != 8 {
            return Err(OpenBciError::BoardNotReady("failed to send time calc command to device".into()));
        }
        let mut b = [0u8; 8];
        let n = sock.recv(&mut b)?;
        let done = now();
        if n != 8 {
            return Err(OpenBciError::BoardNotReady(format!("failed to recv resp from time calc command, resp size {n}")));
        }
        let duration = done - start;
        // The 8 bytes are a native-endian double.
        let timestamp_device = f64::from_ne_bytes(b) / 1000.0;
        let half = duration / 2.0;
        self.half_rtt.store(half.to_bits(), Ordering::SeqCst);
        let resp = format!(
            "{{\"pc_timestamp\":{},\"rtt\":{},\"timestamp_device\":{}}}",
            start + half,
            duration,
            timestamp_device
        );
        log::info!("calc_time output: {resp}");
        Ok(resp)
    }

    /// `config_board`'s reply loop: datagrams until one is not data.
    fn read_response(&self) -> Result<String> {
        let sock = self.socket.as_ref().ok_or(OpenBciError::BoardNotPrepared)?;
        let mut b = vec![0u8; MAX_TRANSACTION];
        for _ in 0..25 {
            let n = sock.recv(&mut b)?;
            if n % PACKAGE_SIZE != 0 {
                return Ok(String::from_utf8_lossy(&b[..n]).into_owned());
            }
        }
        Err(OpenBciError::AlreadyStreaming)
    }
}

// ─── Board trait ─────────────────────────────────────────────────────────────

impl Board for GaleaBoard {
    /// Finds the device (when no IP is given), opens the socket, and sets
    /// the defaults (`d`) and 250 Hz (`~6`).
    fn prepare(&mut self) -> Result<()> {
        if self.socket.is_some() {
            return Ok(());
        }
        if self.ip_address.is_empty() {
            self.ip_address = find_device(&self.serial_number, self.timeout)
                .ok_or_else(|| OpenBciError::InvalidConfig("no Galea found; give its IP address".into()))?;
        }
        let sock = UdpSocket::bind("0.0.0.0:0")?;
        sock.connect(format!("{}:{}", self.ip_address, GALEA_PORT))?;
        sock.set_read_timeout(Some(SOCKET_TIMEOUT))?;
        self.socket = Some(sock);
        for cmd in ["d", "~6"] {
            if let Err(e) = self.send_command(cmd) {
                self.socket = None;
                return Err(OpenBciError::BoardNotReady(format!("{cmd}: {e}")));
            }
        }
        Ok(())
    }

    /// Measures the round trip three times, starts the stream (`b`), and
    /// waits up to 3 s for data.
    fn start_stream(&mut self) -> Result<StreamHandle> {
        if self.socket.is_none() {
            return Err(OpenBciError::BoardNotPrepared);
        }
        if self.streaming {
            return Err(OpenBciError::AlreadyStreaming);
        }
        for _ in 0..3 {
            self.calc_time()?;
        }
        let sock = self.socket.as_ref().ok_or(OpenBciError::BoardNotPrepared)?;
        if sock.send(b"b")? != 1 {
            return Err(OpenBciError::BoardNotReady("Failed to send a command to board".into()));
        }
        let reader = sock.try_clone()?;
        let (sample_tx, sample_rx) = std::sync::mpsc::sync_channel::<Sample>(512);
        let (aux_tx, aux_rx) = std::sync::mpsc::sync_channel::<GaleaSample>(512);
        let (stop_tx, stop_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let keep_alive = self.keep_alive.clone();
        let gains = Arc::clone(&self.gains);
        let half_rtt = Arc::clone(&self.half_rtt);
        let first = Arc::new(FirstData::default());
        let first_t = Arc::clone(&first);
        keep_alive.store(true, Ordering::Release);
        self.thread = Some(std::thread::spawn(move || {
            let mut buf = vec![0u8; MAX_TRANSACTION];
            let mut sync = TimeSync::default();
            loop {
                if stop_rx.try_recv().is_ok() || !keep_alive.load(Ordering::Acquire) {
                    break;
                }
                let Ok(n) = reader.recv(&mut buf) else { continue };
                if n == 0 || n % PACKAGE_SIZE != 0 {
                    log::warn!("received: {}", String::from_utf8_lossy(&buf[..n]));
                    continue;
                }
                let num = n / PACKAGE_SIZE;
                let pc_ts = now();
                let last = (num - 1) * PACKAGE_SIZE;
                let last_device = u64::from_le_bytes(buf[last + 88..last + 96].try_into().expect("8 bytes")) as f64 / 1_000_000.0;
                let time_delta = sync.add(pc_ts - last_device);
                {
                    let mut g = first_t.got.lock().expect("first");
                    if !*g {
                        log::info!("received first package with {n} bytes streaming is started");
                        *g = true;
                        first_t.cv.notify_all();
                    }
                }
                let half = f64::from_bits(half_rtt.load(Ordering::SeqCst));
                let gains = gains.lock().expect("gains").clone();
                for p in 0..num {
                    let o = p * PACKAGE_SIZE;
                    let (sample, aux) = decode_package(&buf[o..o + PACKAGE_SIZE], &gains, time_delta, half, pc_ts);
                    if sample_tx.send(sample).is_err() {
                        return;
                    }
                    if let Some(a) = aux {
                        let _ = aux_tx.try_send(a);
                    }
                }
            }
        }));
        self.streaming = true;
        self.aux_rx = Some(aux_rx);
        let g = first.got.lock().expect("first");
        let (g, _) = first.cv.wait_timeout_while(g, Duration::from_secs(3), |got| !*got).expect("first");
        if !*g {
            drop(g);
            let _ = self.stop_stream();
            return Err(OpenBciError::Timeout);
        }
        Ok(StreamHandle { receiver: sample_rx, stop_tx: Some(stop_tx) })
    }

    /// Stops the stream (`s`), drains the socket, and measures the round
    /// trip again.
    fn stop_stream(&mut self) -> Result<()> {
        if !self.streaming {
            return Err(OpenBciError::NotStreaming);
        }
        self.keep_alive.store(false, Ordering::Release);
        self.streaming = false;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let sock = self.socket.as_ref().ok_or(OpenBciError::BoardNotPrepared)?;
        if sock.send(b"s")? != 1 {
            return Err(OpenBciError::BoardNotReady("Failed to send a command to board".into()));
        }
        let mut b = vec![0u8; MAX_TRANSACTION];
        let mut drained = false;
        for _ in 0..25 {
            if sock.recv(&mut b).is_err() {
                drained = true;
                break;
            }
        }
        if !drained {
            return Err(OpenBciError::BoardNotReady("Command 's' was sent but streaming is still running.".into()));
        }
        for _ in 0..3 {
            if self.calc_time().is_err() {
                break;
            }
        }
        Ok(())
    }

    fn release(&mut self) -> Result<()> {
        if self.streaming {
            let _ = self.stop_stream();
        }
        self.socket = None;
        Ok(())
    }

    /// `config_board`: `calc_time` and `get_gains` answered here; anything
    /// else is checked against the gain tracker, sent, and (when not
    /// streaming) answered by the device — `A…` accepted, `I…` refused.
    fn send_command(&mut self, cmd: &str) -> Result<String> {
        if self.socket.is_none() {
            return Err(OpenBciError::BoardNotPrepared);
        }
        if cmd == "calc_time" {
            if self.streaming {
                return Err(OpenBciError::AlreadyStreaming);
            }
            return self.calc_time();
        }
        if cmd == "get_gains" {
            return Ok(self.gains_string());
        }
        if self.gains.lock().expect("gains").apply_config(cmd) == CommandType::Invalid {
            return Err(OpenBciError::InvalidConfig(format!("invalid channel setting in {cmd}")));
        }
        let sent = self.socket.as_ref().expect("checked").send(cmd.as_bytes());
        if !matches!(sent, Ok(n) if n == cmd.len()) {
            self.gains.lock().expect("gains").revert();
            return Err(OpenBciError::BoardNotReady("Failed to send a command to board".into()));
        }
        if self.streaming {
            if let Some(r) = track_sampling_rate(false, cmd) {
                self.sampling_rate = r;
            }
            log::warn!(
                "reconfiguring device during the streaming may lead to inconsistent data, it's recommended to call stop_stream before config_board"
            );
            return Ok(String::new());
        }
        let resp = self.read_response()?;
        match resp.as_bytes().first() {
            Some(b'A') => {
                if let Some(r) = track_sampling_rate(false, cmd) {
                    self.sampling_rate = r;
                }
                Ok(resp)
            }
            Some(b'I') => Err(OpenBciError::InvalidConfig(resp)),
            _ => Ok(resp),
        }
    }

    fn electrode_layout(&self) -> &ElectrodeLayout {
        &self.electrode_layout
    }
    fn set_electrode_layout(&mut self, l: ElectrodeLayout) {
        self.electrode_layout = l;
    }
    fn channel_count(&self) -> usize {
        24
    }
    fn sampling_rate(&self) -> u32 {
        self.sampling_rate
    }
}

// ─── ConfigurableBoard ────────────────────────────────────────────────────────

impl ConfigurableBoard for GaleaBoard {
    fn apply_channel_config(&mut self, channel: usize, config: &ChannelConfig) -> Result<()> {
        if channel >= 24 {
            return Err(OpenBciError::ChannelOutOfRange(channel, 24));
        }
        let cmd = config.to_command(GALEA_CHANNEL_LETTERS[channel]);
        self.send_command(&cmd)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(num: u8, device_us: u64) -> Vec<u8> {
        let mut b = vec![0u8; PACKAGE_SIZE];
        b[0] = num;
        b[1..5].copy_from_slice(&0.5f32.to_le_bytes());
        b[5..8].copy_from_slice(&[0x00, 0x00, 0x01]);
        b[77] = 88;
        b[78..80].copy_from_slice(&3650u16.to_le_bytes());
        b[80..84].copy_from_slice(&1000i32.to_le_bytes());
        b[88..96].copy_from_slice(&device_us.to_le_bytes());
        b[96..98].copy_from_slice(&(-2i16).to_le_bytes());
        b[108..110].copy_from_slice(&[0xFF, 0x1F]); // 13-bit −1
        b[112..114].copy_from_slice(&[0xFF, 0x7F]); // 15-bit −1
        b
    }

    #[test]
    fn packages_decode() {
        let g = GainTracker::galea();
        let (s, aux) = decode_package(&package(5, 2_000_000), &g, 100.0, 0.01, 102.0);
        assert_eq!(s.eeg[0], 4.5 / 8_388_607.0 * 1e6 / 4.0);
        assert_eq!(s.timestamp, 2.0 + 100.0 - 0.01);
        let a = aux.unwrap();
        assert_eq!((a.battery, a.temperature_c, a.ppg_red), (88, 36.5, 1000));
        assert_eq!(a.accel.unwrap()[0], -2.0 * 8.0 / 65535.0);
        assert_eq!(a.magnetometer.unwrap()[0], -2.6 / 8191.0);
        assert_eq!(a.magnetometer.unwrap()[2], -5.0 / 32767.0);
        assert!((a.eda_conductance - 1e6 / (3_724_389.832_78 * 0.5 - 1_652_406.914_47)).abs() < 1e-12);
        assert!(decode_package(&package(6, 0), &g, 0.0, 0.0, 0.0).1.is_none());
        let mut t = TimeSync::default();
        for i in 0..15 {
            t.add(f64::from(i));
        }
        assert_eq!(t.add(15.0), (6..=15).sum::<i32>() as f64 / 10.0);
    }

    #[test]
    fn galea_gains() {
        let mut g = GainTracker::galea();
        assert_eq!(g.apply_config("xA060110X"), CommandType::Valid);
        assert_eq!(g.gain_for(16), 24.0);
        assert_eq!(g.apply_config("xA090110X"), CommandType::Invalid);
        g.apply_config("f");
        assert_eq!(g.gain_for(0), 1.0);
        g.apply_config("d");
        assert_eq!((g.gain_for(0), g.gain_for(8), g.gain_for(23)), (4.0, 12.0, 12.0));
        assert!(g.gains_string().starts_with("4, 4, 4, 4, 4, 4, 4, 4, 12"));
        assert_eq!(track_sampling_rate(false, "~5"), Some(500));
    }
}
