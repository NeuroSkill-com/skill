# v0.0.3 — 2026-10-15

**BLE backend is now [webbluetooth](https://github.com/eugenehp/webbluetooth)**
instead of btleplug, and the library runs in a browser. The `MendiClient` /
`MendiDevice` / `MendiHandle` API is unchanged.

## Changed

- **`btleplug` → `webbluetooth` 0.0.4** — a Rust port of the Web Bluetooth
  API, talking to CoreBluetooth, BlueZ, WinRT, Android and the browser through
  one surface.
  - The macOS "wait for `CBCentralManager` to reach poweredOn" polling loop is
    gone; `Bluetooth::availability()` waits for the adapter's first state
    report, and reports *why* it is unusable when it is not.
  - The Linux 600 ms "wait for the GATT cache" sleep is gone; discovery is
    awaited directly.
  - Disconnects come from `BluetoothDevice::watch_disconnect()` — per device,
    rather than filtering an adapter-wide event stream. A notification stream
    also ends when its device disconnects; the existing guard still delivers
    exactly one `MendiEvent::Disconnected`.
  - Notifications are subscribed per characteristic and merged.
  - One adapter session per process, via `Bluetooth::shared()`. A device is
    only usable through the session that found it.
  - Access is scoped by the Web Bluetooth grant model to the Mendi service
    (`fc3eabb0-…`) and Device Information (`0x180A`, for the firmware and
    hardware revision strings); the GATT blocklist is enforced.
  - `MendiDevice::id` is the system's per-host UUID on macOS / iOS and the
    Bluetooth address elsewhere — as before, now documented.
- **`rust-version` 1.75 → 1.94**, because `webbluetooth` requires it.
- **`tokio` is no longer pulled in with `full`.** `sync` everywhere, and
  `rt`/`rt-multi-thread`/`time`/`macros`/`signal` on native targets only.
  Visible to dependents through feature unification — anything that was
  implicitly getting `tokio::fs` or `tokio::net` by way of this crate must now
  ask for it.
- **`env_logger`, `rand`, `ratatui` and `crossterm` are native-only**, gated by
  target as well as by feature, so `simulate` and `tui` are inert on wasm
  rather than compile errors. The `simulate` module is native-only: it runs on
  tokio's timer.
- **`uuid` no longer enables `v4`.** Every UUID in `protocol` is a `from_u128`
  constant.
- **The three binaries are native by construction.** Each one's body moved
  into a module behind a single `cfg` (`src/cli.rs`, `src/tui.rs`,
  `src/sim.rs`), so a wasm build compiles them to an empty `main`. Behaviour is
  unchanged.

## Added

- **Browser support.** `cargo build --lib --target wasm32-unknown-unknown`
  produces a working library with no feature flags. Spawning and timers go
  through the new internal `platform` module: tokio natively, and in a browser
  `webbluetooth-wasm`'s `exec::spawn` and the shim's `SET_TIMEOUT`.
  Timestamps come from the page: std's `SystemTime::now()` panics on
  `wasm32-unknown-unknown`, so a page supplies `mendi.mendi_now_ms`
  (`() => Date.now()`) as an import.
- **`examples/web`** — a page that streams from a headband over the browser's
  own Web Bluetooth: left, right and pulse optical channels with IR, red and
  ambient overlaid, accelerometer, gyroscope and temperature, with the TUI's
  smoothing window, all drawn in a web worker on an `OffscreenCanvas`. It
  enables the optical sensor on connect, as the Mendi app does.
  `examples/web/build.sh` builds it and lays out a directory to serve.
- `protocol::DEVICE_INFORMATION_SERVICE` (`0x180A`).
- docs.rs builds with `simulate`, so `SimulatedDevice` and `MockDevice` are
  documented.

## Fixed

- **`simulate` module docs had four broken links** (`SimulatedDevice`,
  `MockDevice`, `MendiEvent`, `MendiClient`): the module was documented both
  in `lib.rs` and in itself, and rustdoc resolved the links from `lib.rs`.
- **Docs**: the README's Frame field table named fields that do not exist
  (`temp`, `ir_l`…); `read_imu_register` claimed its response arrives as a
  notification, but nothing subscribes to the IMU characteristic, so it does
  not; `read_sensor_register` now says the value comes back as
  `MendiEvent::SensorRead`.

## Removed

- The `futures` dependency; `webbluetooth::stream` re-exports what was used.
- The never-reached IMU (`0xABB3`) branch of the notification dispatcher. The
  client never subscribed to that characteristic, and with per-characteristic
  subscriptions nothing can arrive there.
