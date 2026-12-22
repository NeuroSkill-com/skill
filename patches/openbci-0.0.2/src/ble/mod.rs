//! The Bluetooth layer: the one place that names `webbluetooth`.
//!
//! [`crate::board::ganglion`] talks to a device only through what this module
//! exports, so moving to another `webbluetooth` version means writing one file
//! here, not editing the client. Which file is built is a Cargo feature —
//! `wb-006` for `webbluetooth` 0.0.6.
//!
//! # The contract
//!
//! Every implementation exports the same names with the same signatures. The
//! compiler holds them to it: the client is built against whichever one is
//! selected.
//!
//! | Item | What it is |
//! |---|---|
//! | `parse_uuid(s)` | a UUID from a 128-bit or 16-bit string or an assigned-numbers name |
//! | `ready()` | waits for the adapter's first report; errors if Bluetooth is unusable |
//! | `scan(filters, window, services)` | every device matching any of `filters` seen in `window`, each granted `services` |
//! | `request_first(filters, services, timeout)` | the first device matching any of `filters`, granted `services` |
//! | `sightings(filters, window)` | every device seen in `window`, as merged [`Sighting`]s |
//! | `first_sighting(filters, timeout, accept)` | the first [`Sighting`] `accept` takes |
//! | `adopt(id, services)` | a device known by id, without a scan |
//! | `adopt_unrestricted(id)` | the same, granted every service |
//! | `Device` | `Clone + Debug`; `id`, `name`, `address`, `connected`, `disconnect`, `connect`, `link`, `disconnects` |
//! | `Link` | the GATT connection: `connected`, `disconnect`, `disconnect_and_wait`, `characteristics`, `primary_service` |
//! | `Service` | `characteristics` |
//! | `Char` | `uuid`, `can_notify`, `notifications`, `stop_notifications`, `is_notifying`, `read`, `write`, `write_without_response`, `can_write_without_response`, `max_write_length` |
//! | `Notifications` | `(Uuid, Vec<u8>)` from one or several characteristics: `next`, `merge` |
//! | `Disconnects` | `()` per link drop: `next` |
//!
//! An implementation provides what this crate uses of that; the compiler
//! reports anything it leaves out, and anything it adds that nothing calls.
//!
//! UUIDs cross the boundary as [`uuid::Uuid`], values as `Vec<u8>`, errors as
//! [`anyhow::Error`]: nothing of a particular `webbluetooth` version does.

use uuid::Uuid;

// ── Selection ─────────────────────────────────────────────────────────────────
//
// Newest first, each excluding the ones above it, so that enabling two `wb-*`
// features builds the newer rather than failing: Cargo unifies features across
// a dependency graph, and two crates asking for different ones is normal.
// A new version goes at the top, e.g.
//
//     #[cfg(feature = "wb-007")]
//     #[path = "wb007.rs"]
//     mod imp;
//
// and the `wb-006` arm below gains `not(feature = "wb-007")`.

#[cfg(feature = "wb-006")]
#[path = "wb006.rs"]
mod imp;

#[cfg(not(feature = "wb-006"))]
compile_error!(
    "openbci's `ble` feature needs a webbluetooth version to build against: enable \
     the `wb-006` feature (it is on by default; `default-features = false` turns it off too)"
);

// `Service` and `Disconnects` are only reached through methods, so they are
// not re-exported; they are still part of the contract.
pub(crate) use imp::{adopt, first_sighting, parse_uuid, ready, Char, Device};

/// One way a scan or a device request matches; a list of them matches any.
#[derive(Clone, Debug, Default)]
pub(crate) struct Filter {
    /// An advertised service.
    pub service: Option<Uuid>,
    /// A name prefix, applied on top of `service`.
    pub name_prefix: Option<String>,
}

/// One device's advertisements over a scan, merged.
#[derive(Clone, Debug)]
pub(crate) struct Sighting {
    pub id: String,
    /// The advertised or local name.
    pub name: Option<String>,
}
