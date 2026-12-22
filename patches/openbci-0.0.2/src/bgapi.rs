//! BGAPI over a Silicon Labs BLED112 dongle: the dongle is a serial port; the session resets it,
//! scans for the device, connects, discovers the device's service, and
//! enables notifications. What is looked for and what the notifications mean
//! belong to a [`Profile`].
//!
//! The same file is shared by the device crates that support the dongle.

#![allow(missing_docs)]

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

// ── Messages ─────────────────────────────────────────────────────────────────

/// Message classes.
pub mod class {
    pub const SYSTEM: u8 = 0;
    pub const CONNECTION: u8 = 3;
    pub const ATTCLIENT: u8 = 4;
    pub const GAP: u8 = 6;
}

/// A command: header (type 0, length, class, id) and payload.
pub fn command(class: u8, id: u8, payload: &[u8]) -> Vec<u8> {
    let len = payload.len();
    let mut v = vec![(len >> 8) as u8 & 0x07, len as u8, class, id];
    v.extend_from_slice(payload);
    v
}

fn array(data: &[u8]) -> Vec<u8> {
    let mut v = vec![data.len() as u8];
    v.extend_from_slice(data);
    v
}

pub fn system_reset(boot_in_dfu: u8) -> Vec<u8> {
    command(class::SYSTEM, 0, &[boot_in_dfu])
}

pub fn gap_discover(mode: u8) -> Vec<u8> {
    command(class::GAP, 2, &[mode])
}

pub fn gap_end_procedure() -> Vec<u8> {
    command(class::GAP, 4, &[])
}

/// `gap_connect_direct(address, addr_type, conn_interval_min,
/// conn_interval_max, timeout, latency)`.
pub fn gap_connect_direct(addr: [u8; 6], addr_type: u8, min: u16, max: u16, timeout: u16, latency: u16) -> Vec<u8> {
    let mut p = addr.to_vec();
    p.push(addr_type);
    for v in [min, max, timeout, latency] {
        p.extend(v.to_le_bytes());
    }
    command(class::GAP, 3, &p)
}

pub fn attclient_read_by_group_type(connection: u8, start: u16, end: u16, uuid: &[u8]) -> Vec<u8> {
    let mut p = vec![connection];
    p.extend(start.to_le_bytes());
    p.extend(end.to_le_bytes());
    p.extend(array(uuid));
    command(class::ATTCLIENT, 1, &p)
}

pub fn attclient_find_information(connection: u8, start: u16, end: u16) -> Vec<u8> {
    let mut p = vec![connection];
    p.extend(start.to_le_bytes());
    p.extend(end.to_le_bytes());
    command(class::ATTCLIENT, 3, &p)
}

pub fn attclient_attribute_write(connection: u8, handle: u16, data: &[u8]) -> Vec<u8> {
    let mut p = vec![connection];
    p.extend(handle.to_le_bytes());
    p.extend(array(data));
    command(class::ATTCLIENT, 5, &p)
}

/// A write without response.
pub fn attclient_write_command(connection: u8, handle: u16, data: &[u8]) -> Vec<u8> {
    let mut p = vec![connection];
    p.extend(handle.to_le_bytes());
    p.extend(array(data));
    command(class::ATTCLIENT, 6, &p)
}

pub fn attclient_execute_write(connection: u8, commit: u8) -> Vec<u8> {
    command(class::ATTCLIENT, 10, &[connection, commit])
}

/// The events the session acts on.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    ConnectionStatus { connection: u8, flags: u8 },
    ConnectionDisconnected { connection: u8 },
    ProcedureCompleted { connection: u8, result: u16 },
    GroupFound { start: u16, end: u16, uuid: Vec<u8> },
    FindInformationFound { chrhandle: u16, uuid: Vec<u8> },
    AttributeValue { handle: u16, value: Vec<u8> },
    ScanResponse { sender: [u8; 6], data: Vec<u8> },
    Other,
}

fn arr(p: &[u8], at: usize) -> Option<Vec<u8>> {
    let n = usize::from(*p.get(at)?);
    p.get(at + 1..at + 1 + n).map(<[u8]>::to_vec)
}

fn u16_at(p: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*p.get(at)?, *p.get(at + 1)?]))
}

/// An event from its header and payload; responses and other events are
/// `Other`.
pub fn parse_event(hdr: [u8; 4], p: &[u8]) -> Event {
    if hdr[0] & 0x80 == 0 {
        return Event::Other;
    }
    let ev = match (hdr[2], hdr[3]) {
        (class::CONNECTION, 0) => p.get(..2).map(|b| Event::ConnectionStatus { connection: b[0], flags: b[1] }),
        (class::CONNECTION, 4) => p.first().map(|&c| Event::ConnectionDisconnected { connection: c }),
        (class::ATTCLIENT, 1) => {
            Some(Event::ProcedureCompleted { connection: *p.first().unwrap_or(&0), result: u16_at(p, 1).unwrap_or(1) })
        }
        (class::ATTCLIENT, 2) => (|| Some(Event::GroupFound { start: u16_at(p, 1)?, end: u16_at(p, 3)?, uuid: arr(p, 5)? }))(),
        (class::ATTCLIENT, 4) => (|| Some(Event::FindInformationFound { chrhandle: u16_at(p, 1)?, uuid: arr(p, 3)? }))(),
        (class::ATTCLIENT, 5) => (|| Some(Event::AttributeValue { handle: u16_at(p, 1)?, value: arr(p, 4)? }))(),
        (class::GAP, 0) => (|| {
            let sender: [u8; 6] = p.get(2..8)?.try_into().ok()?;
            Some(Event::ScanResponse { sender, data: arr(p, 10)? })
        })(),
        _ => None,
    };
    ev.unwrap_or(Event::Other)
}

/// The complete local name (AD type 0x09) in a scan response.
pub fn scan_name(data: &[u8]) -> Option<String> {
    let mut i = 0;
    let mut name = None;
    while i < data.len() {
        let len = data[i] as i8;
        i += 1;
        if len <= 0 {
            continue;
        }
        let len = len as usize;
        if i + len > data.len() {
            break;
        }
        let ty = data[i];
        i += 1;
        if ty == 0x09 {
            name = Some(String::from_utf8_lossy(&data[i..i + len - 1]).into_owned());
        }
        i += len - 1;
    }
    name
}

/// `AA:BB:CC:DD:EE:FF` as BGAPI's little-endian address.
pub fn parse_mac(mac: &str) -> Option<[u8; 6]> {
    let parts: Vec<u8> = mac.split(':').map(|p| u8::from_str_radix(p, 16)).collect::<std::result::Result<_, _>>().ok()?;
    if parts.len() != 6 {
        return None;
    }
    let mut a = [0u8; 6];
    for i in 0..6 {
        a[5 - i] = parts[i];
    }
    Some(a)
}

/// BGAPI's 128-bit UUID bytes (little-endian) as the usual string.
pub fn uuid_string(u: &[u8]) -> String {
    let h: Vec<String> = u.iter().rev().map(|b| format!("{b:02x}")).collect();
    let h = h.concat();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

/// Seconds since the Unix epoch.
pub fn timestamp() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

// ── Session ──────────────────────────────────────────────────────────────────

/// What a session fails with.
#[derive(Debug)]
pub enum BledError {
    /// The dongle's serial port could not be opened or failed.
    Port(String),
    /// The dongle did not answer in time.
    Timeout(&'static str),
    /// A bad `AA:BB:CC:DD:EE:FF`.
    InvalidMac(String),
    /// A characteristic the device must have was not found.
    NotFound(&'static str),
}

impl std::fmt::Display for BledError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Port(p) => write!(
                f,
                "unable to open {p}; make sure the BLED112 port name is right, you may open it, and no other app holds it"
            ),
            Self::Timeout(what) => write!(f, "no answer from the dongle: {what}"),
            Self::InvalidMac(m) => write!(f, "bad mac address {m}"),
            Self::NotFound(what) => write!(f, "{what} not found"),
        }
    }
}

impl std::error::Error for BledError {}

pub type Result<T> = std::result::Result<T, BledError>;

/// The device-specific half of a session.
pub trait Profile: Send {
    /// A scan response: `true` adopts `sender` as the device. `target` is the
    /// address asked for, if any.
    fn scan(&mut self, sender: [u8; 6], target: Option<[u8; 6]>, name: Option<&str>, data: &[u8]) -> bool;
    /// Is this primary-service UUID the device's?
    fn is_service(&self, uuid: &[u8]) -> bool;
    /// A characteristic of the service (CCCDs are kept by the session).
    fn characteristic(&mut self, handle: u16, uuid: &[u8]);
    /// Has discovery found everything, given the CCCDs seen so far?
    fn discovered(&self, ccids: usize) -> bool;
    /// A notification, with the time it was read.
    fn value(&mut self, handle: u16, value: &[u8], timestamp: f64);
}

/// How the dongle is driven for a device.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// `gap_address_type_public` (0) or `_random` (1) for the first connect;
    /// reconnects after a disconnect are random.
    pub address_type: u8,
    /// Wait before each attempt to reopen the port after the reset.
    pub reset_delay: Duration,
    /// Wait after reopening it.
    pub reset_settle: Duration,
}

/// What the event handlers are waiting for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    None,
    OpenCalled,
    InitialConnection,
    WriteToClientChar,
    ConfigCalled,
    GetDataCalled,
    CloseCalled,
}

const UART_TIMEOUT: Duration = Duration::from_millis(1000);
const GAP_DISCOVER_OBSERVATION: u8 = 2;
const GAP_ADDRESS_TYPE_RANDOM: u8 = 1;
const CONNECTION_CONNECTED: u8 = 1;
const CLIENT_CHARACTERISTIC_UUID: u16 = 0x2902;

type Port = Box<dyn serialport::SerialPort>;

fn baud() -> u32 {
    if cfg!(windows) {
        256_000
    } else {
        230_400
    }
}

fn open_port(name: &str) -> Option<Port> {
    serialport::new(name, baud()).timeout(UART_TIMEOUT).open().ok()
}

/// A BGAPI session with one device.
pub struct Session<P: Profile> {
    port_name: String,
    port: Option<Port>,
    timeout: Duration,
    options: Options,
    done: bool,
    failed: bool,
    phase: Phase,
    target: Option<[u8; 6]>,
    /// The device's address.
    pub address: [u8; 6],
    /// The connection handle.
    pub connection: u8,
    handle_start: u16,
    handle_end: u16,
    /// The client characteristic configuration descriptors found.
    pub ccids: BTreeSet<u16>,
    /// The device half.
    pub profile: P,
}

impl<P: Profile> Session<P> {
    /// Opens `port_name`, resets the dongle, scans for the device (the one at
    /// `mac` when given), connects and discovers it. Each step waits up to
    /// `timeout`.
    pub fn open(port_name: &str, mac: &str, timeout: Duration, options: Options, profile: P) -> Result<Self> {
        let target = if mac.is_empty() {
            None
        } else {
            Some(parse_mac(&mac.to_lowercase()).ok_or_else(|| BledError::InvalidMac(mac.into()))?)
        };
        let port = open_port(port_name).ok_or_else(|| BledError::Port(port_name.into()))?;
        let mut s = Self {
            port_name: port_name.into(),
            port: Some(port),
            timeout,
            options,
            done: false,
            failed: false,
            phase: Phase::None,
            target,
            address: target.unwrap_or_default(),
            connection: u8::MAX,
            handle_start: 0,
            handle_end: 0,
            ccids: BTreeSet::new(),
            profile,
        };
        s.reset()?;
        s.arm(Phase::OpenCalled);
        s.send(&gap_discover(GAP_DISCOVER_OBSERVATION));
        s.wait("device not found")?;
        s.send(&gap_end_procedure());
        s.arm(Phase::InitialConnection);
        let cmd = gap_connect_direct(s.address, options.address_type, 10, 76, 100, 0);
        s.send(&cmd);
        s.wait("connection")?;
        s.arm(Phase::OpenCalled);
        let cmd = attclient_read_by_group_type(s.connection, 0x0001, 0xFFFF, &[0x00, 0x28]);
        s.send(&cmd);
        s.wait("service discovery")?;
        Ok(s)
    }

    fn send(&mut self, bytes: &[u8]) {
        let ok = self.port.as_mut().is_some_and(|p| p.write_all(bytes).is_ok());
        if !ok {
            self.failed = true;
        }
    }

    /// `uart_rx`: exactly `buf.len()` bytes, or `Ok(false)` when a read times
    /// out (what it read so far is dropped).
    fn rx(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<bool> {
        let p = self.port.as_mut().ok_or_else(|| std::io::Error::other("port closed"))?;
        let _ = p.set_timeout(timeout);
        let mut got = 0;
        while got < buf.len() {
            match p.read(&mut buf[got..]) {
                Ok(0) => return Ok(false),
                Ok(n) => got += n,
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => return Ok(false),
                Err(e) => return Err(e),
            }
        }
        Ok(true)
    }

    /// `read_message`: one message, handled; `Ok(false)` on a timeout, `Err`
    /// when the port fails.
    pub fn read_message(&mut self, timeout: Duration) -> Result<bool> {
        let mut hdr = [0u8; 4];
        match self.rx(&mut hdr, timeout) {
            Ok(true) => {}
            Ok(false) => return Ok(false),
            Err(_) => {
                self.failed = true;
                return Err(BledError::Port(self.port_name.clone()));
            }
        }
        // Only `lolen` bytes are read.
        let mut payload = vec![0u8; usize::from(hdr[1])];
        if !payload.is_empty() && !matches!(self.rx(&mut payload, UART_TIMEOUT), Ok(true)) {
            self.failed = true;
            return Err(BledError::Port(self.port_name.clone()));
        }
        self.handle(parse_event(hdr, &payload));
        Ok(true)
    }

    /// Handles one event.
    pub fn handle(&mut self, ev: Event) {
        match ev {
            Event::ConnectionStatus { connection, flags } => {
                if flags & CONNECTION_CONNECTED != 0 {
                    self.connection = connection;
                    if self.phase == Phase::InitialConnection {
                        self.done = true;
                    }
                }
            }
            Event::ConnectionDisconnected { .. } => {
                // Reconnect. These connection parameters are known to work;
                // other values lose packages.
                let cmd = gap_connect_direct(self.address, GAP_ADDRESS_TYPE_RANDOM, 10, 76, 100, 0);
                self.send(&cmd);
            }
            Event::GroupFound { start, end, uuid } => {
                if !uuid.is_empty() && self.profile.is_service(&uuid) {
                    self.handle_start = start;
                    self.handle_end = end;
                }
            }
            Event::ProcedureCompleted { connection, result } => match self.phase {
                Phase::WriteToClientChar | Phase::ConfigCalled if result == 0 => self.done = true,
                Phase::OpenCalled if self.handle_start != 0 && self.handle_end != 0 => {
                    let cmd = attclient_find_information(connection, self.handle_start, self.handle_end);
                    self.send(&cmd);
                }
                _ => {}
            },
            Event::FindInformationFound { chrhandle, uuid } => {
                if self.phase != Phase::OpenCalled {
                    return;
                }
                if uuid.len() == 2 && u16::from_le_bytes([uuid[0], uuid[1]]) == CLIENT_CHARACTERISTIC_UUID {
                    self.ccids.insert(chrhandle);
                }
                if uuid.len() == 16 {
                    self.profile.characteristic(chrhandle, &uuid);
                }
                if self.profile.discovered(self.ccids.len()) {
                    self.done = true;
                }
            }
            Event::AttributeValue { handle, value } => self.profile.value(handle, &value, timestamp()),
            Event::ScanResponse { sender, data } => {
                if self.phase == Phase::OpenCalled {
                    let name = scan_name(&data);
                    if self.profile.scan(sender, self.target, name.as_deref(), &data) {
                        self.address = sender;
                        self.done = true;
                    }
                }
            }
            Event::Other => {}
        }
    }

    /// `wait_for_callback`: reads until a handler is done, the port fails, or
    /// the timeout passes.
    fn wait(&mut self, what: &'static str) -> Result<()> {
        let start = Instant::now();
        while start.elapsed() < self.timeout && !self.done && !self.failed {
            if self.read_message(UART_TIMEOUT).is_err() {
                break;
            }
        }
        if self.failed {
            Err(BledError::Port(self.port_name.clone()))
        } else if self.done {
            Ok(())
        } else {
            Err(BledError::Timeout(what))
        }
    }

    fn arm(&mut self, phase: Phase) {
        self.done = false;
        self.phase = phase;
    }

    /// `reset_ble_dev`: resets the dongle and reopens its port.
    fn reset(&mut self) -> Result<()> {
        self.send(&system_reset(0));
        self.port = None;
        for _ in 0..5 {
            std::thread::sleep(self.options.reset_delay);
            if let Some(p) = open_port(&self.port_name) {
                self.port = Some(p);
                std::thread::sleep(self.options.reset_settle);
                self.failed = false;
                return Ok(());
            }
        }
        Err(BledError::Port(self.port_name.clone()))
    }

    /// Writes `0x0001` to each CCCD and waits for each; `execute` adds an
    /// `execute_write`, `strict` stops at the first failure.
    pub fn enable_notifications(&mut self, execute: bool, strict: bool) -> Result<()> {
        for ccid in self.ccids.clone() {
            self.arm(Phase::WriteToClientChar);
            let cmd = attclient_attribute_write(self.connection, ccid, &[0x01, 0x00]);
            self.send(&cmd);
            if execute {
                let cmd = attclient_execute_write(self.connection, 1);
                self.send(&cmd);
            }
            let r = self.wait("enabling notifications");
            if strict {
                r?;
            }
        }
        Ok(())
    }

    /// A write with response, waited for.
    pub fn write(&mut self, handle: u16, data: &[u8]) -> Result<()> {
        if handle == 0 {
            return Err(BledError::NotFound("the command characteristic"));
        }
        self.arm(Phase::ConfigCalled);
        let cmd = attclient_attribute_write(self.connection, handle, data);
        self.send(&cmd);
        self.wait("write")
    }

    /// The stop used on Linux: the write resent until the dongle confirms
    /// it, then the port drained.
    pub fn write_until_confirmed(&mut self, handle: u16, data: &[u8]) -> Result<()> {
        if handle == 0 {
            return Err(BledError::NotFound("the command characteristic"));
        }
        self.arm(Phase::ConfigCalled);
        let start = Instant::now();
        while !self.done && !self.failed && start.elapsed() < self.timeout {
            let cmd = attclient_attribute_write(self.connection, handle, data);
            self.send(&cmd);
            let _ = self.read_message(Duration::from_millis(100));
        }
        let mut b = [0u8; 1];
        while matches!(self.rx(&mut b, Duration::from_millis(1000)), Ok(true)) {}
        if self.done {
            Ok(())
        } else {
            Err(BledError::Timeout("write"))
        }
    }

    /// A write without response.
    pub fn write_command(&mut self, handle: u16, data: &[u8]) -> Result<()> {
        if handle == 0 {
            return Err(BledError::NotFound("the command characteristic"));
        }
        let cmd = attclient_write_command(self.connection, handle, data);
        self.send(&cmd);
        if self.failed {
            Err(BledError::Port(self.port_name.clone()))
        } else {
            Ok(())
        }
    }

    /// Marks the session as reading data.
    pub fn streaming(&mut self) {
        self.phase = Phase::GetDataCalled;
    }

    /// Closes the port.
    pub fn close(&mut self) {
        self.phase = Phase::CloseCalled;
        self.connection = u8::MAX;
        self.handle_start = 0;
        self.handle_end = 0;
        self.port = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_and_events() {
        assert_eq!(system_reset(0), [0, 1, 0, 0, 0]);
        assert_eq!(attclient_write_command(1, 0x0102, &[7]), [0, 5, 4, 6, 1, 2, 1, 1, 7]);
        assert_eq!(parse_mac("AA:BB:CC:DD:EE:01"), Some([1, 0xEE, 0xDD, 0xCC, 0xBB, 0xAA]));
        let ev = parse_event([0x80, 7, 4, 5], &[0, 0x21, 0, 1, 2, 9, 8]);
        assert_eq!(ev, Event::AttributeValue { handle: 0x21, value: vec![9, 8] });
        assert_eq!(scan_name(&[2, 1, 6, 4, 9, b'a', b'b', b'c']).as_deref(), Some("abc"));
        let mut u: Vec<u8> = (0..16).collect();
        u.reverse();
        assert_eq!(uuid_string(&u), "00010203-0405-0607-0809-0a0b0c0d0e0f");
    }
}
