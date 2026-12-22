//! Ganglion WiFi board — 4-channel EEG via the OpenBCI WiFi Shield.
//!
//! The WiFi Shield reformats the Ganglion's 20-byte BLE packets into the
//! standard 33-byte OpenBCI format before streaming them over TCP.  Only the
//! first 4 EEG channel slots in the packet carry valid data.
//!
//! Decoding: the Ganglion's µV
//! scale, the accelerometer at `(0.02 / 16) / 1.25` g per count with the
//! firmware's axis mix-up undone (X from bytes 28–29, Y from 26–27, Z from
//! 30–31 negated), analog pins in analog mode. Impedance is a separate mode:
//! `send_command("z")` (only while stopped) makes the next stream an impedance
//! stream — ASCII values per channel, reported in [`Sample::resistance`] as
//! `[ch1, ch2, ch3, ch4, ref]` — and `"Z"` turns it off.

use std::io::Read;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::Board;
use super::wifi_shield::{
    connect_wifi_shield, send_wifi_command, wifi_start_stream, wifi_stop_stream, WifiShieldConfig,
};
use crate::electrode::ElectrodeLayout;
use crate::error::{OpenBciError, Result};
use crate::channel_config::track_sampling_rate;
use crate::packet::{cast_16bit_to_i32, cast_24bit_to_i32, END_BYTE_ANALOG, END_BYTE_MAX, END_BYTE_STANDARD, START_BYTE};
use crate::sample::{now, Sample, StreamHandle};

/// The Ganglion's µV per count over the WiFi shield (`1.2 V / (2²³ − 1) / 1.5 / 51`).
pub const GANGLION_WIFI_EEG_SCALE: f64 = (1.2 * 1_000_000.0) / (8_388_607.0 * 1.5 * 51.0);
/// g per count (`(0.02 / 16) / 1.25`; the 1.25 is an experimental correction).
pub const GANGLION_WIFI_ACCEL_SCALE: f64 = (0.02 / 16.0) / 1.25;

/// One 33-byte data packet (start byte first).
pub fn decode_ganglion_wifi(b: &[u8; 33]) -> Option<Sample> {
    if b[0] != START_BYTE || !(END_BYTE_STANDARD..=END_BYTE_MAX).contains(&b[32]) {
        return None;
    }
    let mut s = Sample::zeroed(4);
    s.sample_num = b[1];
    for i in 0..4 {
        s.eeg[i] = GANGLION_WIFI_EEG_SCALE * f64::from(cast_24bit_to_i32(&b[2 + 3 * i..]));
    }
    s.end_byte = b[32];
    s.aux_bytes.copy_from_slice(&b[26..32]);
    if b[32] == END_BYTE_STANDARD {
        let a = |o: usize| GANGLION_WIFI_ACCEL_SCALE * f64::from(cast_16bit_to_i32(&b[o..]));
        s.accel = Some([a(28), a(26), -a(30)]);
    }
    if b[32] == END_BYTE_ANALOG {
        let v = |o: usize| f64::from(cast_16bit_to_i32(&b[o..]));
        s.analog = Some([v(26), v(28), v(30)]);
    }
    s.timestamp = now();
    Some(s)
}

/// One impedance packet: the channel (1–5; 5 is the reference) and its
/// value, ASCII between byte 2 and the last non-zero byte before 21.
pub fn decode_ganglion_wifi_impedance(b: &[u8; 33]) -> Option<(usize, f64)> {
    if b[0] != START_BYTE {
        return None;
    }
    let channel = usize::from(b[1]);
    let mut i = 20;
    while i > 2 && b[i] == 0 {
        i -= 1;
    }
    let text = String::from_utf8_lossy(&b[2..2 + i - 1]);
    let t = text.trim_start();
    let end = t.char_indices().take_while(|(k, c)| c.is_ascii_digit() || (*k == 0 && (*c == '-' || *c == '+'))).count();
    let Ok(v) = t[..end].parse::<i32>() else {
        log::error!("failed to parse impedance data: {text}");
        return None;
    };
    (1..6).contains(&channel).then_some((channel, f64::from(v)))
}

// ─────────────────────────────────────────────────────────────────────────────

/// Ganglion 4-channel EEG board connected via the OpenBCI WiFi Shield.
///
/// The WiFi Shield forwards the Ganglion's 20-byte BLE packets as standard
/// 33-byte OpenBCI packets over a TCP connection.  Only the first four channel
/// slots carry valid EEG data; the remaining slots (channels 4–7) are zero-padded
/// by the firmware and are discarded by this driver.
///
/// The Ganglion's amplifier gain is hardware-fixed (51×), so the gain tracker
/// is set to `1.0` and the EEG µV scale is baked into [`crate::packet::GANGLION_EEG_SCALE`].
pub struct GanglionWifiBoard {
    wifi_cfg:         GanglionWifiConfig,
    electrode_layout: ElectrodeLayout,
    stream:           Option<TcpStream>,
    impedance:        bool,
    sampling_rate:    u32,
    streaming:        bool,
    keep_alive:       Arc<AtomicBool>,
}

/// Configuration for a WiFi-connected Ganglion board.
#[derive(Debug, Clone)]
pub struct GanglionWifiConfig {
    /// IP address of the OpenBCI WiFi Shield.  An empty string triggers
    /// automatic SSDP discovery on the local network.
    pub shield_ip:    String,
    /// Local TCP port on which this driver listens for incoming stream packets
    /// from the shield.  Default: `3001` (different from Cyton to avoid conflicts).
    pub local_port:   u16,
    /// Timeout in seconds for HTTP requests to the shield's REST API and for
    /// the initial TCP `accept()`.  Default: `10`.
    pub http_timeout: u64,
}

impl Default for GanglionWifiConfig {
    fn default() -> Self {
        Self { shield_ip: String::new(), local_port: 3001, http_timeout: 10 }
    }
}

impl GanglionWifiBoard {
    /// Create a new Ganglion WiFi board driver with the given configuration.
    pub fn new(cfg: GanglionWifiConfig) -> Self {
        Self {
            wifi_cfg:         cfg,
            electrode_layout: ElectrodeLayout::new(4),
            stream:           None,
            impedance:        false,
            sampling_rate:    1600,
            streaming:        false,
            keep_alive:       Arc::new(AtomicBool::new(false)),
        }
    }

    /// Builder: attach an electrode layout describing the 4 channel sites.
    pub fn with_electrode_layout(mut self, layout: ElectrodeLayout) -> Self {
        self.electrode_layout = layout;
        self
    }

    /// Resolved shield IP address (after optional SSDP discovery).
    fn shield_ip(&self) -> &str   { &self.wifi_cfg.shield_ip }
    /// HTTP request timeout in seconds.
    fn http_timeout(&self) -> u64 { self.wifi_cfg.http_timeout }
}

// ─── Board trait ─────────────────────────────────────────────────────────────

impl Board for GanglionWifiBoard {
    fn prepare(&mut self) -> Result<()> {
        if self.stream.is_some() { return Ok(()); }

        let mut shield_cfg = WifiShieldConfig {
            shield_ip:    self.wifi_cfg.shield_ip.clone(),
            local_port:   self.wifi_cfg.local_port,
            http_timeout: self.wifi_cfg.http_timeout,
        };
        let tcp_stream = connect_wifi_shield(&mut shield_cfg)?;
        self.wifi_cfg.shield_ip = shield_cfg.shield_ip;

        // Ganglion default sampling rate via WiFi shield: 1600 Hz raw
        send_wifi_command(self.shield_ip(), "~4", self.http_timeout())?;

        self.stream = Some(tcp_stream);
        Ok(())
    }

    fn start_stream(&mut self) -> Result<StreamHandle> {
        if self.streaming { return Err(OpenBciError::AlreadyStreaming); }
        let tcp = self.stream.as_ref().ok_or(OpenBciError::BoardNotPrepared)?;

        let impedance = self.impedance;
        if impedance {
            send_wifi_command(self.shield_ip(), "z", self.http_timeout())?;
        } else {
            wifi_start_stream(self.shield_ip(), self.http_timeout())?;
        }

        let mut reader = tcp.try_clone()?;
        let (sample_tx, sample_rx) = std::sync::mpsc::sync_channel::<Sample>(512);
        let (stop_tx, stop_rx)     = std::sync::mpsc::sync_channel::<()>(1);
        let keep_alive = self.keep_alive.clone();

        keep_alive.store(true, Ordering::Release);

        std::thread::spawn(move || {
            let mut buf = [0u8; 33];
            let mut resistance = vec![0.0; 5];

            'outer: loop {
                if stop_rx.try_recv().is_ok() || !keep_alive.load(Ordering::Acquire) { break; }

                let mut remaining = 33usize;
                let mut pos       = 0usize;
                while remaining > 0 {
                    if stop_rx.try_recv().is_ok() { break 'outer; }
                    match reader.read(&mut buf[pos..pos + remaining]) {
                        Ok(n) if n > 0 => { pos += n; remaining -= n; }
                        _ => continue 'outer,
                    }
                }

                if impedance {
                    if let Some((ch, v)) = decode_ganglion_wifi_impedance(&buf) {
                        resistance[ch - 1] = v;
                        let mut s = Sample::zeroed(4);
                        s.resistance = Some(resistance.clone());
                        s.timestamp = now();
                        if sample_tx.send(s).is_err() { break; }
                    }
                } else if let Some(sample) = decode_ganglion_wifi(&buf) {
                    if sample_tx.send(sample).is_err() { break; }
                }
            }
        });

        self.streaming = true;
        Ok(StreamHandle { receiver: sample_rx, stop_tx: Some(stop_tx) })
    }

    fn stop_stream(&mut self) -> Result<()> {
        if !self.streaming { return Err(OpenBciError::NotStreaming); }
        self.keep_alive.store(false, Ordering::Release);
        // The board rarely takes 'Z'; send it, then stop anyway.
        if self.impedance {
            let _ = send_wifi_command(self.shield_ip(), "Z", self.http_timeout());
        }
        wifi_stop_stream(self.shield_ip(), self.http_timeout())?;
        self.streaming = false;
        Ok(())
    }

    fn release(&mut self) -> Result<()> {
        if self.streaming { let _ = self.stop_stream(); }
        self.stream = None;
        Ok(())
    }

    /// `z` / `Z` switch the next stream to impedance or back (refused while
    /// streaming); anything else goes to the board.
    fn send_command(&mut self, cmd: &str) -> Result<String> {
        if cmd.is_empty() {
            return Err(OpenBciError::InvalidConfig("empty command".into()));
        }
        if cmd.starts_with(['z', 'Z']) {
            if self.streaming {
                return Err(OpenBciError::InvalidConfig(
                    "For Ganglion WIFI impedance works only if streaming is stopped".into(),
                ));
            }
            self.impedance = cmd.starts_with('z');
            return Ok(String::new());
        }
        send_wifi_command(self.shield_ip(), cmd, self.http_timeout())?;
        if let Some(r) = track_sampling_rate(true, cmd) {
            self.sampling_rate = r;
        }
        Ok(String::new())
    }

    fn electrode_layout(&self) -> &ElectrodeLayout        { &self.electrode_layout }
    fn set_electrode_layout(&mut self, l: ElectrodeLayout) { self.electrode_layout = l; }
    fn channel_count(&self) -> usize                       { 4 }
    fn sampling_rate(&self) -> u32                         { self.sampling_rate }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_packets() {
        let mut b = [0u8; 33];
        b[0] = START_BYTE;
        b[1] = 7;
        b[2..5].copy_from_slice(&[0x00, 0x00, 0x01]);
        b[26..28].copy_from_slice(&[0x00, 0x02]); // → Y
        b[28..30].copy_from_slice(&[0x00, 0x01]); // → X
        b[30..32].copy_from_slice(&[0x00, 0x03]); // → −Z
        b[32] = END_BYTE_STANDARD;
        let s = decode_ganglion_wifi(&b).unwrap();
        assert_eq!(s.eeg[0], GANGLION_WIFI_EEG_SCALE);
        assert_eq!(s.accel.unwrap(), [GANGLION_WIFI_ACCEL_SCALE, 2.0 * GANGLION_WIFI_ACCEL_SCALE, -3.0 * GANGLION_WIFI_ACCEL_SCALE]);
        let mut z = [0u8; 33];
        z[0] = START_BYTE;
        z[1] = 2;
        z[2..7].copy_from_slice(b"1234Z");
        assert_eq!(decode_ganglion_wifi_impedance(&z), Some((2, 1234.0)));
    }
}
