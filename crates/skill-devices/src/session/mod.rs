// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//
//! Unified device session abstraction.
//!
//! This module defines a device-agnostic event vocabulary and the
//! [`DeviceAdapter`] trait that each hardware driver implements.  The app
//! session runner consumes a `Box<dyn DeviceAdapter>` and drives the shared
//! DSP / CSV / DND / emit pipeline without knowing which headset is connected.
//!
//! ## Capability model
//!
//! Instead of compile-time feature flags, each adapter declares its
//! [`DeviceCaps`] at construction time.  The session runner inspects caps to
//! decide which event types to expect, which CSV columns to create, and
//! whether PPG / IMU visualisation should be enabled.
//!
//! ## Adapter implementations
//!
//! * [`antneuro::AntNeuroAdapter`] — ANT Neuro eego amplifiers (8–256 ch, USB)
//! * [`awear::AwearAdapter`]  — AWEAR EEG wearable (1 ch @ 256 Hz)
//! * [`cognionics::CognionicsAdapter`] — CGX Quick-20/20r/32r/8r (8–30 ch @ 500 Hz)
//! * [`muse::MuseAdapter`]   — Muse 2 / Muse S (4 ch @ 256 Hz, PPG, IMU)
//! * [`mw75::Mw75Adapter`]   — Neurable MW75 Neuro (12 ch @ 500 Hz)
//! * [`openbci::OpenBciAdapter`] — Ganglion / Cyton / Galea (4–24 ch)
//! * [`oura::OuraAdapter`] — Oura Ring 3/4/5 (vitals + motion, no EEG)
//! * [`emotibit::EmotibitAdapter`] — EmotiBit boards over WiFi or BLE (vitals + motion, no EEG)
//! * [`whoop::WhoopAdapter`] — WHOOP 4.0 / 5.0 / MG straps (vitals, no EEG)
//! * [`vital::VitalAdapter`] — Vital Neuro headphones (3 ch @ 250 Hz, IMU)

pub mod antneuro;
pub mod awear;
pub mod cognionics;
pub mod emotibit;
pub mod emotiv;
pub mod idun;
pub mod iroh_remote;
pub mod mendi;
pub mod muse;
pub mod mw75;
pub mod openbci;
pub mod oura;
pub mod vital;
pub mod whoop;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests;

use std::time::{SystemTime, UNIX_EPOCH};

use bitflags::bitflags;

// ── Capability flags ──────────────────────────────────────────────────────────

bitflags! {
    /// Data streams a device can produce.
    ///
    /// Declared by each adapter at construction time; inspected by the
    /// generic session runner to decide which processing paths to enable.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    pub struct DeviceCaps: u32 {
        /// Multi-channel EEG voltage data.
        const EEG     = 0b0000_0001;
        /// Optical PPG (photoplethysmography) data.
        const PPG     = 0b0000_0010;
        /// Inertial measurement unit (accelerometer, gyroscope, magnetometer).
        const IMU     = 0b0000_0100;
        /// Battery level / telemetry.
        const BATTERY = 0b0000_1000;
        /// Device-specific metadata (e.g. Muse Control JSON responses).
        const META    = 0b0001_0000;
        /// Functional near-infrared spectroscopy optical channels.
        const FNIRS   = 0b0010_0000;
        /// Derived vitals (heart rate, SpO2, skin temperature) reported by the
        /// device itself rather than computed here from a raw waveform.
        const VITALS  = 0b0100_0000;
    }
}

// ── Device descriptor ─────────────────────────────────────────────────────────

/// Static properties of a connected device.
///
/// Built by the adapter at construction time and returned by
/// [`DeviceAdapter::descriptor`].
#[derive(Debug, Clone)]
pub struct DeviceDescriptor {
    /// Short device-kind tag used in logs and status (`"muse"`, `"mw75"`, …).
    pub kind: &'static str,
    /// Capabilities this device supports.
    pub caps: DeviceCaps,
    /// Total EEG channel count on the hardware.
    pub eeg_channels: usize,
    /// Hardware EEG sample rate in Hz.
    pub eeg_sample_rate: f64,
    /// Human-readable EEG channel labels (length == `eeg_channels`).
    pub channel_names: Vec<String>,
    /// Number of channels routed through the DSP pipeline
    /// (`min(eeg_channels, EEG_CHANNELS)`).
    pub pipeline_channels: usize,
    /// Human-readable PPG channel labels (if available).
    pub ppg_channel_names: Vec<String>,
    /// Human-readable IMU channel labels (if available).
    pub imu_channel_names: Vec<String>,
    /// Human-readable fNIRS channel labels (if available).
    pub fnirs_channel_names: Vec<String>,
}

// ── Unified event types ───────────────────────────────────────────────────────

/// Information about a newly connected device.
#[derive(Debug, Clone, Default)]
pub struct DeviceInfo {
    pub name: String,
    pub id: String,
    pub serial_number: Option<String>,
    pub firmware_version: Option<String>,
    pub hardware_version: Option<String>,
    pub bootloader_version: Option<String>,
    pub mac_address: Option<String>,
    pub headset_preset: Option<String>,
}

/// A normalised multi-channel EEG data frame.
///
/// All adapters emit frames where `channels.len() == descriptor.eeg_channels`.
/// Muse's per-electrode delivery is accumulated inside [`muse::MuseAdapter`]
/// and emitted as aligned multi-channel frames.
#[derive(Debug, Clone)]
pub struct EegFrame {
    /// Channel values in µV.  Length equals the device's channel count.
    pub channels: Vec<f64>,
    /// Timestamp in seconds since Unix epoch.
    pub timestamp_s: f64,
}

/// A normalised PPG (optical) data frame.
#[derive(Debug, Clone)]
pub struct PpgFrame {
    /// Optical channel index: 0 = ambient, 1 = infrared, 2 = red.
    pub channel: usize,
    /// Raw sample values (typically 6 per notification at 64 Hz).
    pub samples: Vec<f64>,
    /// Timestamp in seconds since Unix epoch for the first sample.
    pub timestamp_s: f64,
}

/// A normalised inertial measurement.
#[derive(Debug, Clone)]
pub struct ImuFrame {
    /// When the reading was taken, Unix seconds, for sources that say
    /// (an LSL stream stamps every sample). `None`: the session stamps the
    /// frame with the time it arrived.
    pub timestamp_s: Option<f64>,
    /// Accelerometer reading in g (X, Y, Z).
    pub accel: [f32; 3],
    /// Gyroscope reading in °/s (X, Y, Z), if available.
    pub gyro: Option<[f32; 3]>,
    /// Magnetometer reading in gauss (X, Y, Z), if available.
    pub mag: Option<[f32; 3]>,
}

/// A battery / telemetry update.
#[derive(Debug, Clone)]
pub struct BatteryFrame {
    /// State-of-charge in percent (0–100).
    pub level_pct: f32,
    /// Fuel-gauge terminal voltage in mV (Muse Classic only).
    pub voltage_mv: Option<f32>,
    /// Raw temperature ADC value (Muse Classic only).
    pub temperature_raw: Option<u16>,
}

/// The unified event enum.
///
/// Every [`DeviceAdapter`] translates its vendor-specific events into this
/// vocabulary.  The session runner processes these without knowing which
/// hardware is connected.
#[derive(Debug, Clone)]
pub enum DeviceEvent {
    /// BLE / transport link established.
    Connected(DeviceInfo),
    /// BLE / transport link lost.
    Disconnected,
    /// One aligned multi-channel EEG sample.
    Eeg(EegFrame),
    /// One PPG optical packet.
    Ppg(PpgFrame),
    /// One inertial measurement.
    Imu(ImuFrame),
    /// Battery / telemetry update.
    Battery(BatteryFrame),
    /// Device-specific opaque metadata (e.g. Muse Control JSON).
    Meta(serde_json::Value),
    /// One fNIRS optical frame (multi-channel raw photodetector counts).
    Fnirs(FnirsFrame),
    /// Device-reported vitals (heart rate, SpO2, skin temperature).
    Vitals(VitalsFrame),
    /// A scalar sensor stream with no dedicated event (electrodermal activity,
    /// raw PPG counts, humidity, ...).
    Sensor(SensorFrame),
    /// An event marker from the source or from software running beside it
    /// (stimulus onset, button press, experiment phase).
    Marker(MarkerFrame),
}

/// One event marker: something that happened at an instant, to be laid over
/// the signal. Recorded to the `_markers` sidecar and kept as a label.
#[derive(Debug, Clone, PartialEq)]
pub struct MarkerFrame {
    /// When it happened, in seconds since the Unix epoch.
    pub timestamp_s: f64,
    /// The marker itself: a name, or a code as text (`"42"`).
    pub text: String,
    /// Where it came from, e.g. the name of the LSL marker stream.
    pub source: String,
}

/// Vitals a device derives on its own, rather than a raw waveform this app
/// computes them from.
///
/// A wearable like the Oura ring does its own beat detection and reports a
/// heart rate with the inter-beat interval behind it; there is no PPG waveform
/// on the wire to feed [`PpgFrame`] and the PPG DSP path.  Every field is
/// optional because a single reading rarely carries all of them — a live beat
/// has `hr_bpm` and `ibi_ms`, while a cached SpO2 poll has only `spo2_pct`.
#[derive(Debug, Clone, Default)]
pub struct VitalsFrame {
    /// Timestamp in seconds since Unix epoch.
    pub timestamp_s: f64,
    /// Instantaneous heart rate in beats per minute.
    pub hr_bpm: Option<f64>,
    /// The inter-beat interval this heart rate came from, in milliseconds.
    pub ibi_ms: Option<f64>,
    /// Blood-oxygen saturation in percent.
    pub spo2_pct: Option<f64>,
    /// Skin temperature in degrees Celsius.
    pub temperature_c: Option<f64>,
}

/// A run of samples from one scalar sensor channel that has no event of its own.
///
/// Electrodermal activity is the motivating case: it is slow, one value per
/// sample, and neither a PPG waveform (the PPG path assumes a fixed 64 Hz) nor
/// a vital the device derived. Anything that fits that shape can ride here
/// without a new event type, a new file or a new column: the recorder writes
/// each sample as one `(timestamp, channel, unit, value)` row, so channels of
/// different rates share one file.
#[derive(Debug, Clone)]
pub struct SensorFrame {
    /// Stable machine id of the channel, e.g. `"eda"` or `"ppg_ir"`. It is the
    /// `channel` column on disk, so renaming one orphans past recordings.
    pub channel: String,
    /// Physical unit (`"µS"`, `"°C"`), or empty when the device does not say.
    pub unit: String,
    /// `(timestamp_s, value)` pairs, oldest first. Timestamps are seconds since
    /// the Unix epoch and are per sample, because a batch spans real time.
    pub samples: Vec<(f64, f64)>,
}

/// A single fNIRS (functional near-infrared spectroscopy) optical frame.
///
/// Channels are device-specific and described by
/// [`DeviceDescriptor::fnirs_channel_names`].  Raw ADC counts are stored
/// as-is; the host layer is responsible for normalisation and ΔHbO/ΔHbR
/// computation.
#[derive(Debug, Clone)]
pub struct FnirsFrame {
    /// Raw ADC values in channel order matching `fnirs_channel_names`.
    pub channels: Vec<f64>,
    /// Device-side timestamp in seconds since Unix epoch (or session start).
    pub timestamp_s: f64,
}

// ── DeviceAdapter trait ───────────────────────────────────────────────────────

/// Trait that each device driver implements to plug into the generic session
/// runner.
///
/// An adapter owns its vendor event channel and connection handle.  It
/// translates vendor events into [`DeviceEvent`]s on each call to
/// [`next_event`](DeviceAdapter::next_event).
///
/// The trait is object-safe so the session runner can work with
/// `Box<dyn DeviceAdapter>`.
#[async_trait::async_trait]
pub trait DeviceAdapter: Send {
    /// Static descriptor for this device (caps, channel count, sample rate, …).
    fn descriptor(&self) -> &DeviceDescriptor;

    /// Receive the next event, translating from the vendor format.
    ///
    /// Returns `None` when the event stream is exhausted (channel closed or
    /// device disconnected).
    async fn next_event(&mut self) -> Option<DeviceEvent>;

    /// Cleanly disconnect the device.
    ///
    /// Called by the session runner when the user cancels or after the event
    /// loop exits.  Implementations should be idempotent.
    async fn disconnect(&mut self);

    /// For a source whose EEG samples are integers: the microvolts one count
    /// stands for (`0.001` when the source counts nanovolts). Every sample in
    /// an [`EegFrame`] is then a whole number of counts times this, and a
    /// recording can store the counts themselves — exact, and smaller.
    /// `None` (the default) for sources that deliver real numbers.
    fn eeg_scale_uv(&self) -> Option<f64> {
        None
    }
}

// ── Helpers ───────────────────────────────────────────────────────────────────

/// Current UNIX timestamp in seconds with sub-second precision.
pub fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}
