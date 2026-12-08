# v0.3.0 — 2026-10-15

**The BLE layer is now `webbluetooth`, the library runs in a browser, and the
protocol handling follows the device's actual message framing.** This release
breaks the public API; the changes are listed below.

## Changed

- **`btleplug` → `webbluetooth` 0.0.4.** Scanning, connecting and GATT go
  through the Web Bluetooth API, with one shared adapter session
  (`Bluetooth::shared()`). The `btleplug` git patch is gone. Requires Rust
  1.94, as `webbluetooth` does.
- **LUCA framing.** Every message is a 36-byte header followed by the number
  of parts it announces; `parse::LucaAssembler` reassembles them. The header
  layout is now fully decoded (`parse::LucaHeader`): format, message counter,
  device ID, battery mV, RSSI, EEPROM flag, timestamp, part sizes.
- **EEG decoding.** All three formats: hex text (1), raw little-endian int16
  (7, previously decoded as big-endian), and delta-compressed (8, new). The
  device's DC offset (`protocol::EEG_DC_OFFSET`, 7350) is removed from every
  sample. Each `EegReading` is one second: 256 samples at 256 Hz.
- **Handshake.** The ready packet is parsed (`parse::ReadyInfo`: board type,
  firmware and bootloader versions, part size), and a ready packet that does
  not echo the challenge reply is refused.
- **Battery and signal** are also read from live message headers, reported
  when they change.
- **Examples start streaming on `AwearEvent::Ready`** and set the device clock
  first; sending `START` before authentication is not accepted.
- `license` is now the SPDX id `GPL-3.0-only` (the same licence;
  `GPL-3.0` is a deprecated id).

## Added

- **Browser support.** The library builds for `wasm32-unknown-unknown` with no
  feature flags; there `AwearClient::connect` opens the browser's device
  chooser. Spawning and timers are routed per target (tokio natively, the
  page's event loop in a browser).
- **`examples/web`**: a page that streams EEG, battery and signal over the
  browser's Web Bluetooth. `examples/web/build.sh` produces the directory to
  serve.
- `AwearClient::request` — one device through the platform's device request.
- `AwearHandle`: `set_time`, `sync_eeprom`, `stop_eeprom_sync`,
  `erase_eeprom`, `set_quantized_eeg`, `set_sync_on_connect`,
  `generate_test_eeg`, `is_connected`.
- `protocol::command` — the exact text of each device command.
- `AwearEvent::DeviceInfo(ReadyInfo)`, sent just before `AwearEvent::Ready`.
- A disconnect watcher, so `AwearEvent::Disconnected` arrives as soon as the
  link drops.
- Tests that run the client against a scripted mock device: handshake, ready
  gating, every EEG format across parts, packet loss, EEPROM replay, battery
  and signal, malformed framing, disconnection.

## Breaking changes

- `AwearEvent` has a new variant, `DeviceInfo`.
- `EegReading` has new fields `timestamp` and `from_eeprom`.
- `parse::parse_luca_header` returns `Option<LucaHeader>` instead of a tuple,
  and only accepts exactly 36 bytes.
- `AwearDevice` holds a `webbluetooth::BluetoothDevice`; it is now
  `Clone + Debug`.
- The binaries' code moved to `src/cli.rs` and `src/tui.rs`; the entry points
  are unchanged.

# v0.2.0

Previous release.
