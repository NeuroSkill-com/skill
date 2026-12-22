//! Per-channel ADS1299 amplifier configuration.
//!
//! The Cyton (and Daisy expansion, Galea) board uses the Texas Instruments
//! [ADS1299](https://www.ti.com/product/ADS1299) 24-bit ADC.  Each of the
//! eight channels on a single ADS1299 can be configured independently for
//! gain, input multiplexer, bias network inclusion, and SRB reference routing.
//!
//! The OpenBCI firmware accepts channel-setting commands of the form:
//! ```text
//! x (CH) (PWR) (GAIN) (INPUT) (BIAS) (SRB2) (SRB1) X
//! ```
//! Use [`ChannelConfig::to_command`] to generate these strings, and
//! [`GainTracker`] to keep the µV scaling factors up-to-date.

/// Per-channel amplifier gain supported by the ADS1299.
///
/// Higher gain increases sensitivity (smaller signals are detectable) but
/// reduces the input range.  For EEG signals (≤ ±200 µV) 24× is typical.
/// For large EMG signals (±1 mV or more) consider 4× or lower.
///
/// | Variant | Multiplier | Max input range (±Vref/gain) |
/// |---------|------------|------------------------------|
/// | `X1`  | 1×  | ±4.5 V |
/// | `X2`  | 2×  | ±2.25 V |
/// | `X4`  | 4×  | ±1.125 V |
/// | `X6`  | 6×  | ±0.75 V |
/// | `X8`  | 8×  | ±0.5625 V |
/// | `X12` | 12× | ±0.375 V |
/// | `X24` | 24× | ±0.1875 V |
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gain {
    X1  = 0,
    X2  = 1,
    X4  = 2,
    X6  = 3,
    X8  = 4,
    X12 = 5,
    X24 = 6,
}

impl Gain {
    /// The numeric multiplier for this gain setting.
    pub fn multiplier(self) -> f64 {
        match self {
            Gain::X1  => 1.0,
            Gain::X2  => 2.0,
            Gain::X4  => 4.0,
            Gain::X6  => 6.0,
            Gain::X8  => 8.0,
            Gain::X12 => 12.0,
            Gain::X24 => 24.0,
        }
    }

    /// The ADS1299 register code (0–6) for this gain setting, used in `x...X` commands.
    pub(crate) fn code(self) -> u8 {
        self as u8
    }
}

impl Default for Gain {
    fn default() -> Self {
        Gain::X24
    }
}

// ─────────────────────────────────────────────────────────────────────────────

/// ADS1299 channel input multiplexer (MUX) setting.
///
/// Controls what signal is routed to the channel's PGA input.
/// `Normal` is the standard choice for EEG/EMG recording; the others are
/// primarily used for calibration or diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputType {
    /// Normal electrode input — the channel measures the voltage between
    /// its `IN+` and `IN−` pins.
    Normal        = 0,
    /// Both inputs shorted together — measures the amplifier's intrinsic
    /// noise floor.
    Shorted       = 1,
    /// BIAS drive measurement.
    BiasMeas      = 2,
    /// Supply mid-point (MVDD) — useful for supply monitoring.
    Mvdd          = 3,
    /// Internal temperature sensor.
    Temp          = 4,
    /// Internal test signal (square wave at `f_CLK / 2^21`).
    TestSig       = 5,
    /// BIAS_DRP — positive drive of the bias signal.
    BiasDrp       = 6,
    /// BIAS_DRN — negative drive of the bias signal.
    BiasDrn       = 7,
}

impl Default for InputType {
    fn default() -> Self {
        InputType::Normal
    }
}

// ─────────────────────────────────────────────────────────────────────────────

/// Configuration for a single ADS1299 channel.
///
/// Used to generate OpenBCI channel-setting commands of the form:
/// ```text
/// x (CHANNEL) (POWER_DOWN) (GAIN_SET) (INPUT_TYPE_SET) (BIAS_SET) (SRB2_SET) (SRB1_SET) X
/// ```
///
/// # Example
/// ```rust
/// use openbci::channel_config::{ChannelConfig, Gain, InputType};
///
/// // High-gain EEG channel included in bias and SRB2 network
/// let cfg = ChannelConfig::default()
///     .gain(Gain::X24)
///     .input_type(InputType::Normal)
///     .bias(true)
///     .srb2(true)
///     .srb1(false);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelConfig {
    /// Whether the channel is powered on (`true`) or off (`false`).
    pub power: bool,
    pub gain: Gain,
    pub input_type: InputType,
    /// Include this channel in the bias signal.
    pub bias: bool,
    /// Connect SRB2 pin to this channel (common reference).
    pub srb2: bool,
    /// Connect all channels to SRB1 (only used in differential mode).
    pub srb1: bool,
}

impl Default for ChannelConfig {
    /// Default Cyton settings: powered on, 24× gain, normal input, bias+SRB2 enabled.
    fn default() -> Self {
        Self {
            power:      true,
            gain:       Gain::X24,
            input_type: InputType::Normal,
            bias:       true,
            srb2:       true,
            srb1:       false,
        }
    }
}

impl ChannelConfig {
    /// Set the amplifier gain.  Affects the µV scale factor used at decode time.
    pub fn gain(mut self, g: Gain) -> Self         { self.gain = g; self }
    /// Set the input multiplexer mode.  Use [`InputType::Normal`] for live EEG/EMG.
    pub fn input_type(mut self, t: InputType) -> Self { self.input_type = t; self }
    /// Power the channel on (`true`, default) or off (`false`).
    ///
    /// A powered-off channel stops consuming current and outputs 0.
    pub fn power(mut self, on: bool) -> Self        { self.power = on; self }
    /// Include (`true`) or exclude (`false`) this channel in the bias drive.
    ///
    /// Channels in the bias network are used to drive the body's common-mode
    /// voltage toward mid-supply, reducing 50/60 Hz interference.
    pub fn bias(mut self, b: bool) -> Self          { self.bias = b; self }
    /// Connect (`true`) or disconnect (`false`) SRB2 as this channel's reference.
    ///
    /// SRB2 is the per-channel reference input.  Typically enabled for EEG so
    /// all channels share the same driven reference electrode.
    pub fn srb2(mut self, s: bool) -> Self          { self.srb2 = s; self }
    /// Connect all channels to SRB1 simultaneously (`true`) for differential mode.
    ///
    /// Rarely needed — only used in specific bipolar measurement configurations.
    /// Default is `false`.
    pub fn srb1(mut self, s: bool) -> Self          { self.srb1 = s; self }

    /// Build the OpenBCI channel-setting command string.
    ///
    /// `channel_letter` — the board's letter for this channel, e.g. `'1'`–`'8'`
    /// for Cyton channels 1–8, or `'Q'`/`'W'`/`'E'`/`'R'`/`'T'`/`'Y'`/`'U'`/`'I'`
    /// for the Daisy channels.
    ///
    /// Returns a 9-character string like `"x1060110X"`.
    pub fn to_command(&self, channel_letter: char) -> String {
        format!(
            "x{}{}{}{}{}{}{}X",
            channel_letter,
            if self.power { '0' } else { '1' }, // 0=powered on, 1=off
            self.gain.code(),
            self.input_type as u8,
            if self.bias  { '1' } else { '0' },
            if self.srb2  { '1' } else { '0' },
            if self.srb1  { '1' } else { '0' },
        )
    }
}

// ─────────────────────────────────────────────────────────────────────────────

/// OpenBCI channel letters used in `x...X` configuration commands.
///
/// Index 0–7 are the Cyton board channels (`'1'`–`'8'`).
/// Index 8–15 are the Daisy expansion channels (`'Q'`/`'W'`/`'E'`/`'R'`/`'T'`/`'Y'`/`'U'`/`'I'`).
///
/// Used by [`ChannelConfig::to_command`] and [`GainTracker::apply_command`].
pub const CHANNEL_LETTERS: [char; 16] = [
    '1','2','3','4','5','6','7','8',      // Cyton   (ADS1299 #1)
    'Q','W','E','R','T','Y','U','I',      // Daisy   (ADS1299 #2)
];

/// Gain multipliers indexed by the ADS1299 gain code (0–6).
///
/// `GAIN_VALUES[gain_code]` gives the numeric multiplier.
pub const GAIN_VALUES: [f64; 7] = [1.0, 2.0, 4.0, 6.0, 8.0, 12.0, 24.0];

/// Decode a gain code (0–6) back to its numeric multiplier.
///
/// Returns `1.0` for any code outside the valid range.
pub fn gain_from_code(code: u8) -> f64 {
    GAIN_VALUES.get(code as usize).copied().unwrap_or(1.0)
}

// ─────────────────────────────────────────────────────────────────────────────

/// Galea's channel letters: the Cyton and Daisy ones, then eight more.
pub const GALEA_CHANNEL_LETTERS: [char; 24] = [
    '1','2','3','4','5','6','7','8',
    'Q','W','E','R','T','Y','U','I',
    'A','S','D','G','H','J','K','L',
];

/// What a configuration string is, for the gain tracker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandType {
    /// No `x…X` channel setting in it.
    NotChannelCommand,
    /// A well-formed channel setting, applied.
    Valid,
    /// A malformed channel setting (bad field, unknown channel).
    Invalid,
}

/// Which board's defaults and single-letter commands the tracker follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrackerKind {
    /// Cyton / Cyton+Daisy: `d` restores 24× everywhere.
    Cyton,
    /// Galea: `d`/`o` restore 4× EMG, 12× EEG; `f`/`g` set 1×.
    Galea,
    /// Gains fixed (Ganglion): single-letter commands change nothing.
    Fixed,
}

/// Galea's default gains: channels 1–8 EMG 4×, 9–18 EEG 12×, 19–22 AUX EMG
/// 4×, 23–24 reserved 12×.
pub fn galea_default_gains() -> Vec<f64> {
    (0..24)
        .map(|i| match i {
            0..=7 => 4.0,
            8..=17 => 12.0,
            18..=21 => 4.0,
            _ => 12.0,
        })
        .collect()
}

/// Tracks the ADS1299 gain setting for each channel (Cyton, Cyton+Daisy and
/// Galea variants).
///
/// Because the gain affects the µV scale factor, the driver must know the
/// current gain of every channel at decode time.  `GainTracker` parses
/// `x...X` command strings as they are sent and updates its internal table;
/// a failed send can be rolled back with [`GainTracker::revert`].
///
/// Boards initialise this with the factory-default gain (24× for Cyton).
#[derive(Debug, Clone)]
pub struct GainTracker {
    gains: Vec<f64>,
    old_gains: Vec<f64>,
    letters: Vec<char>,
    kind: TrackerKind,
}

impl GainTracker {
    /// Create a new `GainTracker` with an explicit per-channel gain table,
    /// Cyton's channel letters and Cyton's `d` (all 24×).
    ///
    /// `default_gains` should have one entry per channel, ordered by channel
    /// index.
    pub fn new(default_gains: Vec<f64>) -> Self {
        Self { old_gains: default_gains.clone(), gains: default_gains, letters: CHANNEL_LETTERS.to_vec(), kind: TrackerKind::Cyton }
    }

    /// Galea's tracker: 24 channels, its letters and defaults.
    pub fn galea() -> Self {
        let g = galea_default_gains();
        Self { old_gains: g.clone(), gains: g, letters: GALEA_CHANNEL_LETTERS.to_vec(), kind: TrackerKind::Galea }
    }

    /// A tracker whose gains no command changes (Ganglion).
    pub fn fixed(gains: Vec<f64>) -> Self {
        Self { old_gains: gains.clone(), gains, letters: Vec::new(), kind: TrackerKind::Fixed }
    }

    /// Return the current gain multiplier for channel `channel_idx` (0-based).
    ///
    /// Returns `1.0` if `channel_idx` is out of range.
    pub fn gain_for(&self, channel_idx: usize) -> f64 {
        self.gains.get(channel_idx).copied().unwrap_or(1.0)
    }

    fn apply_single(&mut self, c: &[u8]) -> CommandType {
        let bit = |b: u8| b == b'0' || b == b'1';
        if !bit(c[5]) || !bit(c[6]) || !bit(c[7]) || !(b'0'..=b'7').contains(&c[4]) || !(b'0'..=b'6').contains(&c[3]) || !bit(c[2]) {
            return CommandType::Invalid;
        }
        let Some(idx) = self.letters.iter().position(|&l| l == c[1] as char) else {
            return CommandType::Invalid;
        };
        if idx >= self.gains.len() {
            return CommandType::Invalid;
        }
        self.old_gains[idx] = self.gains[idx];
        self.gains[idx] = GAIN_VALUES[usize::from(c[3] - b'0')];
        CommandType::Valid
    }

    /// Applies a configuration string: the board's single-letter defaults, then
    /// every `x…X` setting in `cmd`; the type of the last one.
    pub fn apply_config(&mut self, cmd: &str) -> CommandType {
        let b = cmd.as_bytes();
        if b.len() == 1 {
            match (self.kind, b[0]) {
                (TrackerKind::Cyton, b'd') => {
                    self.old_gains.clone_from(&self.gains);
                    self.gains.iter_mut().for_each(|g| *g = 24.0);
                }
                (TrackerKind::Galea, b'f' | b'g') => {
                    self.old_gains.clone_from(&self.gains);
                    self.gains.iter_mut().for_each(|g| *g = 1.0);
                }
                (TrackerKind::Galea, b'o' | b'd') => {
                    self.old_gains.clone_from(&self.gains);
                    self.gains = galea_default_gains();
                }
                _ => {}
            }
        }
        if self.kind == TrackerKind::Fixed {
            return CommandType::NotChannelCommand;
        }
        let mut res = CommandType::NotChannelCommand;
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'x' && b.len() >= i + 9 && b[i + 8] == b'X' {
                let c: [u8; 9] = b[i..i + 9].try_into().expect("9 bytes");
                res = self.apply_single(&c);
                i += 9;
            } else {
                i += 1;
            }
        }
        res
    }

    /// Applies `cmd` ([`GainTracker::apply_config`]); kept for existing
    /// callers.
    ///
    /// Always returns `true` (kept for forward-compatibility).
    pub fn apply_command(&mut self, cmd: &str) -> bool {
        self.apply_config(cmd);
        true
    }

    /// Undoes the last change (`revert_config`), after a failed send.
    pub fn revert(&mut self) {
        self.gains.clone_from(&self.old_gains);
    }

    /// `get_gains_string`: `24, 24, …`.
    pub fn gains_string(&self) -> String {
        self.gains.iter().map(|g| format!("{}", *g as i64)).collect::<Vec<_>>().join(", ")
    }

    /// Return a slice of all current gain multipliers, ordered by channel index.
    pub fn gains(&self) -> &[f64] {
        &self.gains
    }
}

/// The sampling rate a `~N` command selects: Cyton-family / Galea, or
/// Ganglion.
pub fn sampling_rate_for_command(ganglion: bool, command: char) -> Option<u32> {
    let table: &[(char, u32)] = if ganglion {
        &[('0', 25600), ('1', 12800), ('2', 6400), ('3', 3200), ('4', 1600), ('5', 800), ('6', 400), ('7', 200)]
    } else {
        &[('0', 16000), ('1', 8000), ('2', 4000), ('3', 2000), ('4', 1000), ('5', 500), ('6', 250)]
    };
    table.iter().find(|(c, _)| *c == command).map(|(_, r)| *r)
}

/// `track_openbci_sampling_rate`: the rate the first known `~N` in `config`
/// selects.
pub fn track_sampling_rate(ganglion: bool, config: &str) -> Option<u32> {
    let b: Vec<char> = config.chars().collect();
    b.windows(2).find_map(|w| if w[0] == '~' { sampling_rate_for_command(ganglion, w[1]) } else { None })
}
