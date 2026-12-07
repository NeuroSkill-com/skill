// SPDX-License-Identifier: GPL-3.0-only
//! The virtual EEG source streams as many samples a second as it says it
//! does (it ran 4-5% slow: each wait was a chunk long, the time spent
//! making the chunk added on top).
//!
//! Slow (10 s) and on the LSL network, so not run by default:
//! `cargo test -p skill-lsl --test virtual_rate_test -- --ignored`. Stop any
//! other virtual source first (the app's): it has the same stream name.

use skill_devices::session::{DeviceAdapter, DeviceEvent};
use std::time::{Duration, Instant};

#[test]
#[ignore = "10 s on the LSL network"]
fn the_virtual_source_streams_at_its_rate() {
    let source = skill_lsl::VirtualLslSource::start(skill_lsl::VirtualSourceConfig::default()).expect("starts");
    let found = skill_lsl::resolve_stream_by_name(skill_lsl::VIRTUAL_STREAM_NAME, 5.0).expect("stream resolves");
    let rate = found.nominal_srate();
    let mut adapter = skill_lsl::LslAdapter::connect(&found).expect("connect");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    // Each sample's arrival, by this machine's clock (the first second let
    // by: connecting, a backlog).
    let arrived: Vec<Instant> = rt.block_on(async {
        let mut arrived = vec![];
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(11) {
            match tokio::time::timeout(Duration::from_millis(200), adapter.next_event()).await {
                Ok(Some(DeviceEvent::Eeg(_))) if t0.elapsed() > Duration::from_secs(1) => arrived.push(Instant::now()),
                Ok(None) => break,
                _ => {}
            }
        }
        arrived
    });
    source.stop();
    // A chunk comes at once: from the first chunk's arrival to the last's,
    // all the samples came but the last chunk's.
    let chunk = (rate / 8.0).ceil() as usize;
    assert!(arrived.len() > 4 * chunk, "{} samples", arrived.len());
    let last = arrived.len() - chunk;
    let got = last as f64 / (arrived[last] - arrived[0]).as_secs_f64();
    eprintln!("{got:.2} samples a second for {rate}");
    assert!((got / rate - 1.0).abs() < 0.01, "{got:.1} samples a second for {rate}");
}
