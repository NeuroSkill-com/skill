//! Binary parsers for AWEAR BLE data packets.

use crate::protocol::{EEG_DC_OFFSET, LUCA_HEADER_SIZE, LUCA_MAGIC};
use crate::types::{DataPacketType, EegReading};

/// A decoded LUCA header (36 bytes).
///
/// Layout:
///
/// | offset | size | field |
/// |---|---|---|
/// | 0  | 4 | `"LUCA"` |
/// | 4  | 4 | [`format`](Self::format), big-endian |
/// | 8  | 4 | [`counter`](Self::counter), little-endian |
/// | 12 | 8 | [`device_id`](Self::device_id) |
/// | 20 | 2 | [`battery_mv`](Self::battery_mv), little-endian |
/// | 22 | 2 | [`rssi`](Self::rssi), little-endian signed |
/// | 24 | 4 | [`from_eeprom`](Self::from_eeprom): 1 for saved EEG, else 0 |
/// | 28 | 4 | [`timestamp`](Self::timestamp), little-endian Unix seconds |
/// | 32 | 2 | [`last_part_size`](Self::last_part_size), little-endian |
/// | 34 | 2 | [`total_parts`](Self::total_parts), little-endian |
///
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LucaHeader {
    /// What the parts that follow carry; see [`LucaFormat`].
    pub format: u32,
    /// Message counter. The device keeps one per format (EEG formats 7
    /// and 8 share one); for EEG it is used to detect lost packets, and for
    /// [`LucaFormat::Handshake`] the first two are the challenge and ready.
    pub counter: u32,
    /// The device's 64-bit ID (`INFO` reports it as `UUID`).
    pub device_id: u64,
    /// Battery voltage in millivolts when the message was sent (0 if unread).
    pub battery_mv: u16,
    /// Last connection RSSI in dBm.
    pub rssi: i16,
    /// The message replays EEG saved in the EEPROM (an `SSE` transfer) rather
    /// than live data. Its [`timestamp`](Self::timestamp) is when the block
    /// was recorded.
    pub from_eeprom: bool,
    /// Device clock at the start of the message, in Unix seconds — the clock
    /// set with `TIME: <secs>`.
    pub timestamp: u32,
    /// Expected length of the final part, in bytes.
    pub last_part_size: u16,
    /// Number of notifications that follow the header.
    pub total_parts: u16,
}

/// The message formats. Anything else is rejected as an invalid format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LucaFormat {
    /// EEG as ASCII hex text (16-bit big-endian samples).
    EegHex,
    /// Handshake text: `AWEAR_CONNECTED:<challenge>` or `AWEAR_READY:…`.
    Handshake,
    /// Text, as format 3.
    Text3,
    /// Text, as format 4.
    Text4,
    /// EEG as raw 16-bit little-endian samples.
    EegInt16,
    /// EEG delta-compressed; see [`decode_eeg_delta`].
    EegDelta,
}

impl LucaFormat {
    pub fn from_u32(v: u32) -> Option<Self> {
        match v {
            1 => Some(Self::EegHex),
            2 => Some(Self::Handshake),
            3 => Some(Self::Text3),
            4 => Some(Self::Text4),
            7 => Some(Self::EegInt16),
            8 => Some(Self::EegDelta),
            _ => None,
        }
    }

    /// Whether the parts are UTF-8 text rather than binary.
    pub fn is_text(self) -> bool {
        matches!(
            self,
            Self::EegHex | Self::Handshake | Self::Text3 | Self::Text4
        )
    }

    /// Whether the message carries EEG samples.
    pub fn is_eeg(self) -> bool {
        matches!(self, Self::EegHex | Self::EegInt16 | Self::EegDelta)
    }
}

/// Parse a LUCA header.
///
/// A notification is a header only when it is exactly 36 bytes and starts
/// with `"LUCA"`; anything else is a part of the current message.
pub fn parse_luca_header(data: &[u8]) -> Option<LucaHeader> {
    if data.len() != LUCA_HEADER_SIZE || &data[..4] != LUCA_MAGIC {
        return None;
    }
    let u32_le = |o: usize| u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
    Some(LucaHeader {
        format: u32::from_be_bytes([data[4], data[5], data[6], data[7]]),
        counter: u32_le(8),
        device_id: u64::from(u32_le(12)) | (u64::from(u32_le(16)) << 32),
        battery_mv: u16::from_le_bytes([data[20], data[21]]),
        rssi: i16::from_le_bytes([data[22], data[23]]),
        from_eeprom: u32_le(24) == 1,
        timestamp: u32_le(28),
        last_part_size: u16::from_le_bytes([data[32], data[33]]),
        total_parts: u16::from_le_bytes([data[34], data[35]]),
    })
}

/// A complete LUCA message: a header and its reassembled parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LucaMessage {
    pub header: LucaHeader,
    pub format: LucaFormat,
    pub payload: Vec<u8>,
}

/// Reassembles LUCA messages from BLE notifications.
///
/// A header announces `total_parts` notifications; they are concatenated and
/// the message is complete when the last one arrives. A new
/// header discards whatever was pending.
#[derive(Debug, Default)]
pub struct LucaAssembler {
    current: Option<(LucaHeader, LucaFormat)>,
    parts: u16,
    buf: Vec<u8>,
}

/// What one notification amounted to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LucaEvent {
    /// A header, or a part of a message still incomplete.
    Pending,
    /// A header with an unknown format.
    InvalidFormat(u32),
    /// A message with no header to belong to.
    Orphan,
    /// A complete message.
    Message(LucaMessage),
}

impl LucaAssembler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one notification.
    pub fn push(&mut self, data: &[u8]) -> LucaEvent {
        if let Some(header) = parse_luca_header(data) {
            self.parts = 0;
            self.buf.clear();
            let Some(format) = LucaFormat::from_u32(header.format) else {
                self.current = None;
                return LucaEvent::InvalidFormat(header.format);
            };
            // A header announcing no parts is a complete, empty message.
            if header.total_parts == 0 {
                self.current = None;
                return LucaEvent::Message(LucaMessage {
                    header,
                    format,
                    payload: Vec::new(),
                });
            }
            self.current = Some((header, format));
            return LucaEvent::Pending;
        }

        let Some((header, format)) = self.current else {
            return LucaEvent::Orphan;
        };
        self.buf.extend_from_slice(data);
        self.parts += 1;
        if self.parts < header.total_parts {
            return LucaEvent::Pending;
        }
        if header.last_part_size != 0 && data.len() != header.last_part_size as usize {
            log::warn!(
                "LUCA: final part is {} bytes, header said {}",
                data.len(),
                header.last_part_size
            );
        }
        self.current = None;
        self.parts = 0;
        LucaEvent::Message(LucaMessage {
            header,
            format,
            payload: std::mem::take(&mut self.buf),
        })
    }
}

/// A firmware or bootloader version, packed as the device reports it:
/// `major << 24 | minor << 16 | patch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct FirmwareVersion {
    pub major: u8,
    pub minor: u8,
    pub patch: u16,
}

impl FirmwareVersion {
    pub fn from_u32(v: u32) -> Self {
        Self {
            major: (v >> 24) as u8,
            minor: (v >> 16) as u8,
            patch: v as u16,
        }
    }
}

impl std::fmt::Display for FirmwareVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Which hardware answered the handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardType {
    /// A production AWEAR device (`A`).
    Awear,
    /// A development kit (`D`).
    DevKit,
    Unknown,
}

/// What the device reports once it has accepted the challenge reply:
/// `AWEAR_READY:<reply>:<board>:<firmware>:<part size>:<bootloader>[:<challenge>]`.
///
/// The numbers are decimal. Only the fields that are present are filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadyInfo {
    /// The device's copy of the challenge reply (the hex after `CRPL:`). The
    /// connection is refused unless it matches what was sent.
    pub reply_echo: String,
    pub board: BoardType,
    pub firmware: Option<FirmwareVersion>,
    /// Size of a full message part, in bytes (the BLE payload the device uses).
    pub part_size: Option<u16>,
    pub bootloader: Option<FirmwareVersion>,
    /// A further challenge, when the device sends one.
    pub challenge: Option<String>,
}

/// Parse an `AWEAR_READY:` message. `None` if it is not one.
pub fn parse_ready(text: &str) -> Option<ReadyInfo> {
    let rest = text
        .trim()
        .strip_prefix(crate::protocol::AWEAR_READY_PREFIX)?;
    let fields: Vec<&str> = rest.split(':').map(str::trim).collect();
    let field = |i: usize| fields.get(i).copied().filter(|f| !f.is_empty());
    let version = |i: usize| field(i)?.parse::<u32>().ok().map(FirmwareVersion::from_u32);
    Some(ReadyInfo {
        reply_echo: field(0).unwrap_or_default().to_string(),
        board: match field(1) {
            Some("A") => BoardType::Awear,
            Some("D") => BoardType::DevKit,
            _ => BoardType::Unknown,
        },
        firmware: version(2),
        part_size: field(3).and_then(|f| f.parse().ok()),
        bootloader: version(4),
        challenge: field(5).map(str::to_string),
    })
}

/// Decode an EEG message's payload into samples.
///
/// Every format's raw values are shifted by [`EEG_DC_OFFSET`]. Returns `None`
/// if a shifted sample leaves the 16-bit range.
/// The `decode_eeg_*` functions give the unshifted values.
pub fn decode_eeg(format: LucaFormat, payload: &[u8]) -> Option<Vec<i16>> {
    let raw = match format {
        LucaFormat::EegHex => decode_eeg_hex(payload)?,
        LucaFormat::EegInt16 => decode_eeg_int16(payload),
        LucaFormat::EegDelta => decode_eeg_delta(payload)?,
        _ => return None,
    };
    raw.into_iter()
        .map(|v| v.checked_sub(EEG_DC_OFFSET))
        .collect()
}

/// Format 1: ASCII hex text, two characters per byte, 16-bit big-endian
/// samples.
pub fn decode_eeg_hex(payload: &[u8]) -> Option<Vec<i16>> {
    let text = std::str::from_utf8(payload).ok()?;
    let bytes = hex::decode(text.trim()).ok()?;
    Some(
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&b| i16::from_be_bytes(b))
            .collect(),
    )
}

/// Format 7: raw 16-bit little-endian samples. A trailing odd byte is
/// ignored.
pub fn decode_eeg_int16(payload: &[u8]) -> Vec<i16> {
    payload
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&b| i16::from_le_bytes(b))
        .collect()
}

/// Format 8: delta-compressed samples.
///
/// Each sample is one of:
/// * `0xxxxxxx` — a 7-bit signed delta added to the previous sample;
/// * `1hhhhhhh llllllll` — an absolute value `hhhhhhh llllllll` (15 bits).
///
/// The running value starts at 0. A two-byte code cut off by the end of the
/// payload ends the block. Returns `None` if a delta would leave the 16-bit
/// range.
pub fn decode_eeg_delta(payload: &[u8]) -> Option<Vec<i16>> {
    let mut samples = Vec::with_capacity(payload.len());
    let mut value: i32 = 0;
    let mut i = 0;
    while i < payload.len() {
        let b = payload[i];
        if b & 0x80 == 0 {
            // Sign-extend the 7-bit delta.
            let delta = if b < 0x40 { b as i32 } else { b as i32 - 0x80 };
            value += delta;
            if !(i16::MIN as i32..=i16::MAX as i32).contains(&value) {
                return None;
            }
            i += 1;
        } else {
            let Some(&lo) = payload.get(i + 1) else { break };
            value = (((b & 0x7f) as i32) << 8) | lo as i32;
            i += 2;
        }
        samples.push(value as i16);
    }
    Some(samples)
}

/// Finalize a format-1 EEG block from accumulated hex-encoded data.
///
/// Kept for callers of earlier versions; [`decode_eeg`] covers every format.
pub fn parse_luca_eeg_block(raw_buf: &[u8], sequence: u32) -> Option<EegReading> {
    let samples = decode_eeg_hex(raw_buf).unwrap_or_else(|| {
        raw_buf
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&b| i16::from_be_bytes(b))
            .collect()
    });
    if samples.is_empty() {
        return None;
    }
    Some(EegReading {
        sequence,
        timestamp: 0,
        from_eeprom: false,
        samples,
    })
}

/// Parse a legacy EEG data packet (non-LUCA).
///
/// Format: `[type(1)] [counter(1)] [ch1(3)] [ch2(3)] …`
/// Each channel is 24-bit signed big-endian.
pub fn parse_legacy_eeg(data: &[u8]) -> Option<(u8, Vec<i32>)> {
    if data.len() < 2 {
        return None;
    }
    let counter = data[1];
    let payload = &data[2..];
    let mut channels = Vec::new();
    let mut i = 0;
    while i + 2 < payload.len() {
        let raw =
            ((payload[i] as i32) << 16) | ((payload[i + 1] as i32) << 8) | (payload[i + 2] as i32);
        // Sign extend from 24-bit
        let raw = if raw & 0x80_0000 != 0 {
            raw - 0x100_0000
        } else {
            raw
        };
        channels.push(raw);
        i += 3;
    }
    Some((counter, channels))
}

/// Parse battery packet: `[type(1)] [level(1)]`.
pub fn parse_battery(data: &[u8]) -> Option<u8> {
    if data.len() >= 2 && data[0] == DataPacketType::Battery as u8 {
        Some(data[1])
    } else {
        None
    }
}

/// Parse signal packet: `[type(1)] [rssi(1)]` (signed i8).
pub fn parse_signal(data: &[u8]) -> Option<i8> {
    if data.len() >= 2 && data[0] == DataPacketType::Signal as u8 {
        Some(data[1] as i8)
    } else {
        None
    }
}

/// Convert battery mV to a rough percentage (linear over 3200–4200 mV).
///
/// An estimate: the device reports millivolts. It treats anything at or below
/// 3549 mV as low battery.
pub fn battery_mv_to_percent(mv: u32) -> u8 {
    if mv <= 3200 {
        0
    } else if mv >= 4200 {
        100
    } else {
        ((mv - 3200) / 10).min(100) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(format: u32, counter: u32, ts: u32, last: u16, parts: u16) -> [u8; 36] {
        let mut d = [0u8; 36];
        d[..4].copy_from_slice(b"LUCA");
        d[4..8].copy_from_slice(&format.to_be_bytes());
        d[8..12].copy_from_slice(&counter.to_le_bytes());
        d[28..32].copy_from_slice(&ts.to_le_bytes());
        d[32..34].copy_from_slice(&last.to_le_bytes());
        d[34..36].copy_from_slice(&parts.to_le_bytes());
        d
    }

    #[test]
    fn luca_header_valid() {
        let h = parse_luca_header(&header(7, 42, 1_760_000_000, 24, 3)).unwrap();
        assert_eq!((h.format, h.counter, h.timestamp), (7, 42, 1_760_000_000));
        assert_eq!((h.last_part_size, h.total_parts), (24, 3));
        assert_eq!((h.battery_mv, h.rssi, h.device_id), (0, 0, 0));
        assert!(!h.from_eeprom);
    }

    #[test]
    fn luca_header_status_fields() {
        let mut d = header(7, 0, 0, 0, 1);
        d[12..20].copy_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes());
        d[20..22].copy_from_slice(&3912u16.to_le_bytes());
        d[22..24].copy_from_slice(&(-58i16).to_le_bytes());
        let h = parse_luca_header(&d).unwrap();
        assert_eq!(
            (h.device_id, h.battery_mv, h.rssi),
            (0x1122_3344_5566_7788, 3912, -58)
        );
        d[24] = 1;
        assert!(parse_luca_header(&d).unwrap().from_eeprom);
    }

    #[test]
    fn luca_header_wrong_magic() {
        let mut data = header(1, 0, 0, 0, 1);
        data[..4].copy_from_slice(b"NOPE");
        assert!(parse_luca_header(&data).is_none());
    }

    #[test]
    fn luca_header_must_be_exactly_36_bytes() {
        assert!(parse_luca_header(b"LUCA").is_none());
        let mut long = header(1, 0, 0, 0, 1).to_vec();
        long.push(0);
        assert!(parse_luca_header(&long).is_none());
    }

    #[test]
    fn assembler_joins_parts() {
        let mut a = LucaAssembler::new();
        assert_eq!(a.push(&header(7, 5, 0, 2, 2)), LucaEvent::Pending);
        assert_eq!(a.push(&[1, 0, 2, 0]), LucaEvent::Pending);
        let LucaEvent::Message(m) = a.push(&[3, 0]) else {
            panic!()
        };
        assert_eq!(m.format, LucaFormat::EegInt16);
        assert_eq!(m.header.counter, 5);
        assert_eq!(decode_eeg_int16(&m.payload), vec![1, 2, 3]);
        assert_eq!(
            decode_eeg(m.format, &m.payload).unwrap(),
            vec![1 - EEG_DC_OFFSET, 2 - EEG_DC_OFFSET, 3 - EEG_DC_OFFSET]
        );
        assert_eq!(a.push(&[9]), LucaEvent::Orphan);
    }

    #[test]
    fn assembler_text_message() {
        let mut a = LucaAssembler::new();
        a.push(&header(2, 1, 0, 0, 1));
        let LucaEvent::Message(m) = a.push(b"AWEAR_CONNECTED:1234ABCD") else {
            panic!()
        };
        assert_eq!(m.format, LucaFormat::Handshake);
        assert_eq!(m.payload, b"AWEAR_CONNECTED:1234ABCD");
    }

    #[test]
    fn assembler_rejects_unknown_format() {
        let mut a = LucaAssembler::new();
        assert_eq!(a.push(&header(5, 0, 0, 0, 1)), LucaEvent::InvalidFormat(5));
        assert_eq!(a.push(&[0]), LucaEvent::Orphan);
    }

    #[test]
    fn assembler_new_header_discards_pending() {
        let mut a = LucaAssembler::new();
        a.push(&header(7, 0, 0, 0, 3));
        a.push(&[1, 0]);
        a.push(&header(7, 1, 0, 0, 1));
        let LucaEvent::Message(m) = a.push(&[4, 0]) else {
            panic!()
        };
        assert_eq!(m.payload, vec![4, 0]);
    }

    #[test]
    fn ready_packet_fields() {
        let v = (1u32 << 24) | (4 << 16) | 12;
        let info = parse_ready(&format!(
            "AWEAR_READY:0011AABB22CC33DD:A:{v}:244:{}:9F00AA11",
            2u32 << 24
        ))
        .unwrap();
        assert_eq!(info.reply_echo, "0011AABB22CC33DD");
        assert_eq!(info.board, BoardType::Awear);
        assert_eq!(info.firmware.unwrap().to_string(), "1.4.12");
        assert_eq!(info.part_size, Some(244));
        assert_eq!(info.bootloader.unwrap().to_string(), "2.0.0");
        assert_eq!(info.challenge.as_deref(), Some("9F00AA11"));
    }

    #[test]
    fn ready_packet_short_and_dev_kit() {
        let info = parse_ready("AWEAR_READY:ABC:D").unwrap();
        assert_eq!(info.board, BoardType::DevKit);
        assert_eq!(info.firmware, None);
        assert!(parse_ready("AWEAR_CONNECTED:1234").is_none());
    }

    #[test]
    fn int16_is_little_endian() {
        assert_eq!(
            decode_eeg_int16(&[0x00, 0x01, 0xff, 0xff, 0x7f]),
            vec![256, -1]
        );
    }

    #[test]
    fn delta_decoding() {
        // absolute 0x0102, +1, -1, -64, +63, absolute 0x7fff
        let data = [0x81, 0x02, 0x01, 0x7f, 0x40, 0x3f, 0xff, 0xff];
        assert_eq!(
            decode_eeg_delta(&data).unwrap(),
            vec![0x0102, 0x0103, 0x0102, 0x0102 - 64, 0x0102 - 1, 0x7fff]
        );
    }

    #[test]
    fn delta_truncated_absolute_ends_block() {
        assert_eq!(decode_eeg_delta(&[0x05, 0x80]).unwrap(), vec![5]);
    }

    #[test]
    fn dc_offset_underflow_is_rejected() {
        // -30000 - 7350 does not fit an i16.
        let raw = (-30000i16).to_le_bytes();
        assert!(decode_eeg(LucaFormat::EegInt16, &raw).is_none());
    }

    #[test]
    fn delta_overflow_is_rejected() {
        // 0x7fff then +1
        assert!(decode_eeg_delta(&[0xff, 0xff, 0x01]).is_none());
    }

    #[test]
    fn eeg_block_hex_encoded() {
        // Two 16-bit BE samples: 0x0100 (256) and 0xFF00 (-256)
        let hex_data = b"0100FF00";
        let reading = parse_luca_eeg_block(hex_data, 7).unwrap();
        assert_eq!(reading.sequence, 7);
        assert_eq!(reading.samples.len(), 2);
        assert_eq!(reading.samples[0], 0x0100);
        assert_eq!(reading.samples[1], -256);
    }

    #[test]
    fn eeg_block_empty() {
        assert!(parse_luca_eeg_block(b"", 0).is_none());
    }

    #[test]
    fn legacy_eeg_24bit_signed() {
        // type=0x01, counter=5, one channel: 0xFF0001 → sign-extended = -65535
        let data = [0x01, 5, 0xFF, 0x00, 0x01];
        let (counter, channels) = parse_legacy_eeg(&data).unwrap();
        assert_eq!(counter, 5);
        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0], 0xFF0001_i32 - 0x1000000);
    }

    #[test]
    fn legacy_eeg_positive() {
        // type=0x01, counter=0, one channel: 0x000100 = 256
        let data = [0x01, 0, 0x00, 0x01, 0x00];
        let (_, channels) = parse_legacy_eeg(&data).unwrap();
        assert_eq!(channels[0], 256);
    }

    #[test]
    fn parse_battery_valid() {
        assert_eq!(parse_battery(&[0x02, 85]), Some(85));
    }

    #[test]
    fn parse_battery_wrong_type() {
        assert_eq!(parse_battery(&[0x01, 85]), None);
    }

    #[test]
    fn parse_signal_valid() {
        assert_eq!(parse_signal(&[0x03, 0xD0]), Some(-48)); // 0xD0 as i8
    }

    #[test]
    fn battery_mv_boundaries() {
        assert_eq!(battery_mv_to_percent(3000), 0);
        assert_eq!(battery_mv_to_percent(3200), 0);
        assert_eq!(battery_mv_to_percent(3700), 50);
        assert_eq!(battery_mv_to_percent(4200), 100);
        assert_eq!(battery_mv_to_percent(5000), 100);
    }
}
