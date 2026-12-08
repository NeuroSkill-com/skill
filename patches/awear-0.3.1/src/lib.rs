//! # awear
//!
//! Rust client library for [AWEAR](https://www.awear.us) EEG devices over Bluetooth Low Energy.
//!
//! Handles BLE scanning, connection, HMAC-SHA256 challenge-response authentication,
//! LUCA protocol parsing, and real-time EEG data streaming via an async event channel.
//!
//! ## Quick Start
//!
//! ```no_run
//! use awear::prelude::*;
//!
//! #[tokio::main]
//! async fn main() -> anyhow::Result<()> {
//!     let client = AwearClient::new(AwearClientConfig::default());
//!     let (mut rx, handle) = client.connect().await?;
//!     while let Some(event) = rx.recv().await {
//!         match event {
//!             // Streaming is accepted once the handshake has completed.
//!             AwearEvent::Ready => {
//!                 handle.set_time().await?;
//!                 handle.start().await?;
//!             }
//!             AwearEvent::Eeg(r) => println!("EEG: {} samples", r.samples.len()),
//!             AwearEvent::Battery(b) => println!("Battery: {}%", b),
//!             AwearEvent::Disconnected => break,
//!             _ => {}
//!         }
//!     }
//!     Ok(())
//! }
//! ```

pub mod awear_client;
pub mod parse;
pub mod protocol;
pub mod types;

// Spawning and timers differ between a native runtime and a browser event
// loop. Internal: which one is in use is not something a caller chooses.
mod platform;

pub mod prelude {
    pub use crate::awear_client::{AwearClient, AwearDevice, AwearHandle};
    pub use crate::parse::{BoardType, FirmwareVersion, ReadyInfo};
    pub use crate::protocol::{compute_challenge_reply, AWEAR_SERVICE_UUID, EEG_FREQUENCY};
    pub use crate::types::{
        AwearClientConfig, AwearEvent, DataPacketType, DeviceInfo, DeviceStatus, DiscoveredDevice,
        EegReading, PacketStats,
    };
}
