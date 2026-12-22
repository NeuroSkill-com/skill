//! Ganglion through a Silicon Labs BLED112 dongle (board id 1).
//!
//! The dongle is a serial port speaking BGAPI (see [`crate::bgapi`]); no
//! system Bluetooth stack is involved. The driver resets the dongle, scans
//! for a Ganglion (a name containing `anglion`, or the one at
//! [`GanglionBledConfig::mac_address`]), connects, finds the Ganglion
//! service's send and receive characteristics, and enables notifications.
//! Packets decode as on the native board ([`crate::packet::decode_ganglion`]),
//! with the time each notification was read.
//!
//! It is for machines whose Bluetooth cannot reach a Ganglion; otherwise use
//! the native board ([`super::ganglion::GanglionBoard`]).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use super::Board;
use crate::bgapi::{BledError, Options, Profile, Session};
use crate::channel_config::track_sampling_rate;
use crate::electrode::ElectrodeLayout;
use crate::error::{OpenBciError, Result};
use crate::packet::{decode_ganglion, GanglionState};
use crate::sample::{Sample, StreamHandle};

const GANGLION_SERVICE_UUID: u16 = 0xFE84;
const SEND_CHAR_UUID: [u8; 16] = [150, 5, 72, 234, 132, 52, 63, 146, 230, 76, 159, 243, 131, 192, 48, 45];
const RECV_CHAR_UUID: [u8; 16] = [150, 5, 72, 234, 132, 52, 63, 146, 230, 76, 159, 243, 130, 192, 48, 45];

/// Which firmware decoding to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GanglionBledFirmware {
    /// From the scan response.
    Auto,
    /// Firmware 2.
    V2,
    /// Firmware 3 (the default).
    #[default]
    V3,
}

/// How to reach the Ganglion.
#[derive(Debug, Clone)]
pub struct GanglionBledConfig {
    /// The dongle's serial port (`COM3`, `/dev/ttyACM0`, …).
    pub serial_port: String,
    /// The Ganglion's address (`AA:BB:CC:DD:EE:FF`); empty finds one by name.
    pub mac_address: String,
    /// Firmware decoding.
    pub firmware: GanglionBledFirmware,
    /// How long each step waits (0–600 s; 0 means 15).
    pub timeout_secs: u64,
}

impl Default for GanglionBledConfig {
    fn default() -> Self {
        Self { serial_port: String::new(), mac_address: String::new(), firmware: GanglionBledFirmware::V3, timeout_secs: 15 }
    }
}

/// The Ganglion half of the BGAPI session.
#[derive(Default)]
struct GanglionProfile {
    firmware: u8,
    send: u16,
    recv: u16,
    packets: Vec<([u8; 20], f64)>,
}

impl Profile for GanglionProfile {
    fn scan(&mut self, sender: [u8; 6], target: Option<[u8; 6]>, name: Option<&str>, data: &[u8]) -> bool {
        let Some(name) = name else { return false };
        // Firmware 3 advertises its name at byte 13.
        let firmware = if data.first() == Some(&20) && data.get(13) == Some(&b'3') { 3 } else { 2 };
        // With an address given, only that device is taken.
        let hit = match target {
            Some(t) => t == sender,
            None => name.contains("anglion"),
        };
        if hit {
            self.firmware = firmware;
        }
        hit
    }

    fn is_service(&self, uuid: &[u8]) -> bool {
        uuid.len() >= 2 && u16::from_le_bytes([uuid[0], uuid[1]]) == GANGLION_SERVICE_UUID
    }

    fn characteristic(&mut self, handle: u16, uuid: &[u8]) {
        if uuid == SEND_CHAR_UUID {
            self.send = handle;
        }
        if uuid == RECV_CHAR_UUID {
            self.recv = handle;
        }
    }

    fn discovered(&self, ccids: usize) -> bool {
        self.send != 0 && self.recv != 0 && ccids > 0
    }

    fn value(&mut self, _handle: u16, value: &[u8], timestamp: f64) {
        let mut v = [0u8; 20];
        let n = value.len().min(20);
        v[..n].copy_from_slice(&value[..n]);
        self.packets.push((v, timestamp));
    }
}

fn ble_err(e: BledError) -> OpenBciError {
    match e {
        BledError::Timeout(_) => OpenBciError::Timeout,
        BledError::InvalidMac(m) => OpenBciError::InvalidConfig(format!("bad mac address {m}")),
        e => OpenBciError::BoardNotReady(e.to_string()),
    }
}

type Shared = Arc<Mutex<Session<GanglionProfile>>>;

#[derive(Default)]
struct FirstData {
    got: Mutex<bool>,
    cv: Condvar,
}

/// A Ganglion through a BLED112 dongle.
pub struct GanglionBledBoard {
    config: GanglionBledConfig,
    electrode_layout: ElectrodeLayout,
    session: Option<Shared>,
    firmware: u8,
    start_command: &'static str,
    stop_command: &'static str,
    sampling_rate: u32,
    streaming: bool,
    keep_alive: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    sample_tx: Option<SyncSender<Sample>>,
    stop_rx: Option<Arc<Mutex<Receiver<()>>>>,
}

impl GanglionBledBoard {
    /// A driver for `config`; nothing is opened until [`Board::prepare`].
    pub fn new(config: GanglionBledConfig) -> Self {
        Self {
            config,
            electrode_layout: ElectrodeLayout::new(4),
            session: None,
            firmware: 3,
            start_command: "b",
            stop_command: "s",
            sampling_rate: 200,
            streaming: false,
            keep_alive: Arc::new(AtomicBool::new(false)),
            thread: None,
            sample_tx: None,
            stop_rx: None,
        }
    }

    /// Builder: attach an electrode layout describing the 4 channel sites.
    pub fn with_electrode_layout(mut self, layout: ElectrodeLayout) -> Self {
        self.electrode_layout = layout;
        self
    }

    /// The firmware in use (2 or 3).
    pub fn firmware(&self) -> u8 {
        self.firmware
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(if self.config.timeout_secs == 0 { 15 } else { self.config.timeout_secs })
    }

    fn session(&self) -> Result<&Shared> {
        self.session.as_ref().ok_or(OpenBciError::BoardNotPrepared)
    }

    /// `call_config`: a write with response on the send characteristic.
    fn write(&self, cmd: &str) -> Result<()> {
        let mut s = self.session()?.lock().expect("session");
        let send = s.profile.send;
        s.write(send, cmd.as_bytes()).map_err(ble_err)
    }

    /// `start_streaming_prepared`: the start command, notifications on, the
    /// reader, and up to `timeout` for the first data.
    fn start_prepared(&mut self) -> Result<()> {
        let session = Arc::clone(self.session()?);
        {
            let mut s = session.lock().expect("session");
            let send = s.profile.send;
            s.write(send, self.start_command.as_bytes()).map_err(ble_err)?;
            s.enable_notifications(false, true).map_err(ble_err)?;
            s.streaming();
            s.profile.packets.clear();
        }
        let tx = self.sample_tx.clone().ok_or(OpenBciError::NotStreaming)?;
        let stop_rx = self.stop_rx.clone();
        let keep_alive = Arc::clone(&self.keep_alive);
        let first = Arc::new(FirstData::default());
        let first_t = Arc::clone(&first);
        let firmware = self.firmware;
        keep_alive.store(true, Ordering::Release);
        self.thread = Some(std::thread::spawn(move || {
            let mut state = GanglionState::default();
            while keep_alive.load(Ordering::Acquire) {
                if stop_rx.as_ref().is_some_and(|r| r.lock().map(|r| r.try_recv().is_ok()).unwrap_or(true)) {
                    keep_alive.store(false, Ordering::Release);
                    break;
                }
                let packets = {
                    let mut s = session.lock().expect("session");
                    if s.read_message(Duration::from_millis(100)).is_err() {
                        break;
                    }
                    std::mem::take(&mut s.profile.packets)
                };
                for (p, ts) in packets {
                    {
                        let mut g = first_t.got.lock().expect("first");
                        if !*g {
                            *g = true;
                            first_t.cv.notify_all();
                        }
                    }
                    if p[0] > 205 {
                        log::warn!("unknown packet type {}: {:?}", p[0], &p[..]);
                        continue;
                    }
                    for mut sample in decode_ganglion(&p, &mut state, firmware) {
                        sample.timestamp = ts;
                        if tx.send(sample).is_err() {
                            return;
                        }
                    }
                }
            }
        }));
        let g = first.got.lock().expect("first");
        let (g, _) = first.cv.wait_timeout_while(g, self.timeout(), |got| !*got).expect("first");
        if !*g {
            drop(g);
            log::error!("no data received in {} sec, stopping thread", self.timeout().as_secs());
            self.streaming = true;
            let _ = self.stop_stream();
            return Err(OpenBciError::Timeout);
        }
        self.streaming = true;
        Ok(())
    }

    /// The reader stopped; `call_stop`: the stop command, confirmed.
    fn stop_reader(&mut self) -> Result<()> {
        self.keep_alive.store(false, Ordering::Release);
        self.streaming = false;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let mut s = self.session()?.lock().expect("session");
        let send = s.profile.send;
        let r = if cfg!(target_os = "linux") {
            s.write_until_confirmed(send, self.stop_command.as_bytes())
        } else {
            s.write(send, self.stop_command.as_bytes())
        };
        s.profile.packets.clear();
        r.map_err(ble_err)
    }
}

impl Board for GanglionBledBoard {
    fn prepare(&mut self) -> Result<()> {
        if self.session.is_some() {
            return Ok(());
        }
        log::info!("Ganglion over a BLED112 dongle (board id 1)");
        if self.config.timeout_secs > 600 {
            return Err(OpenBciError::InvalidConfig("timeout must be 0–600 s".into()));
        }
        if self.config.serial_port.is_empty() {
            return Err(OpenBciError::InvalidConfig("the BLED112 serial port is required".into()));
        }
        if self.config.mac_address.is_empty() {
            log::info!("mac address is not specified, try to find ganglion without it");
        }
        let options = Options {
            address_type: 1,
            reset_delay: Duration::from_millis(500),
            reset_settle: Duration::ZERO,
        };
        let mut s = Session::open(
            &self.config.serial_port,
            &self.config.mac_address,
            self.timeout(),
            options,
            GanglionProfile::default(),
        )
        .map_err(ble_err)?;
        // `open_ble_dev`: notifications on (one execute_write after them).
        s.enable_notifications(true, false).map_err(ble_err)?;
        self.firmware = match self.config.firmware {
            GanglionBledFirmware::V2 => 2,
            GanglionBledFirmware::V3 => 3,
            GanglionBledFirmware::Auto => {
                log::info!("detected firmware version {}", s.profile.firmware);
                s.profile.firmware
            }
        };
        self.session = Some(Arc::new(Mutex::new(s)));
        Ok(())
    }

    fn start_stream(&mut self) -> Result<StreamHandle> {
        if self.streaming {
            return Err(OpenBciError::AlreadyStreaming);
        }
        self.session()?;
        let (sample_tx, sample_rx) = std::sync::mpsc::sync_channel::<Sample>(512);
        let (stop_tx, stop_rx) = std::sync::mpsc::sync_channel::<()>(1);
        self.sample_tx = Some(sample_tx);
        self.stop_rx = Some(Arc::new(Mutex::new(stop_rx)));
        if let Err(e) = self.start_prepared() {
            self.sample_tx = None;
            return Err(e);
        }
        Ok(StreamHandle { receiver: sample_rx, stop_tx: Some(stop_tx) })
    }

    fn stop_stream(&mut self) -> Result<()> {
        if !self.streaming {
            return Err(OpenBciError::NotStreaming);
        }
        let r = self.stop_reader();
        self.sample_tx = None;
        self.stop_rx = None;
        r
    }

    fn release(&mut self) -> Result<()> {
        if self.streaming {
            let _ = self.stop_stream();
        }
        if let Some(s) = self.session.take() {
            s.lock().expect("session").close();
        }
        Ok(())
    }

    /// `get_firmware_version` answers 2 or 3;
    /// `z` / `Z` switch impedance mode (the start and stop commands become
    /// `z` / `Z` or `b` / `s`); anything else is written to the board and a
    /// `~N` changes the tracked rate. While streaming, the stream is
    /// stopped, configured and restarted on the same [`StreamHandle`].
    fn send_command(&mut self, cmd: &str) -> Result<String> {
        if cmd == "get_firmware_version" {
            return Ok(self.firmware.to_string());
        }
        self.session()?;
        let was_streaming = self.streaming;
        if was_streaming {
            self.stop_reader()?;
        }
        let mut res = Ok(());
        if cmd.starts_with('z') {
            (self.start_command, self.stop_command) = ("z", "Z");
        } else if cmd.starts_with('Z') {
            (self.start_command, self.stop_command) = ("b", "s");
        } else {
            res = self.write(cmd);
            if res.is_ok() {
                if let Some(r) = track_sampling_rate(true, cmd) {
                    self.sampling_rate = r;
                }
            }
        }
        res?;
        if was_streaming {
            self.start_prepared()?;
        }
        Ok(String::new())
    }

    fn electrode_layout(&self) -> &ElectrodeLayout {
        &self.electrode_layout
    }
    fn set_electrode_layout(&mut self, l: ElectrodeLayout) {
        self.electrode_layout = l;
    }
    fn channel_count(&self) -> usize {
        4
    }
    fn sampling_rate(&self) -> u32 {
        self.sampling_rate
    }
}

impl Drop for GanglionBledBoard {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_finds_a_ganglion() {
        let mut p = GanglionProfile::default();
        let mut data = vec![20u8; 20];
        data[13] = b'3';
        assert!(!p.scan([1; 6], None, Some("Muse"), &data));
        assert!(p.scan([1; 6], None, Some("Ganglion-1234"), &data));
        assert_eq!(p.firmware, 3);
        assert!(!p.scan([1; 6], Some([2; 6]), Some("Ganglion-1234"), &data));
        assert!(p.is_service(&[0x84, 0xFE]));
        p.characteristic(7, &SEND_CHAR_UUID);
        assert!(!p.discovered(1));
        p.characteristic(8, &RECV_CHAR_UUID);
        assert!(p.discovered(1) && !p.discovered(0));
        p.value(8, &[1, 2, 3], 5.0);
        assert_eq!(p.packets[0].0[..4], [1, 2, 3, 0]);
        let _ = crate::bgapi::timestamp();
    }

    #[test]
    fn impedance_keeps_other_channels() {
        let mut st = GanglionState::default();
        let a = decode_ganglion(b"\xCB1234Z\0\0\0\0\0\0\0\0\0\0\0\0\0\0", &mut st, 3);
        let b = decode_ganglion(b"\xCD99Z\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0", &mut st, 3);
        assert_eq!(a[0].resistance.as_ref().unwrap()[2], 1234.0);
        assert_eq!(b[0].resistance.as_ref().unwrap(), &vec![0.0, 0.0, 1234.0, 0.0, 99.0]);
    }
}
