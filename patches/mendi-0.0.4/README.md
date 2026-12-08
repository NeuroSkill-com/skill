# mendi

Async Rust library and CLI for streaming fNIRS neurofeedback data from
[Mendi](https://www.mendi.io/) headbands over Bluetooth Low Energy.

BLE goes through [webbluetooth](https://github.com/eugenehp/webbluetooth), a
Rust port of the Web Bluetooth API that talks to CoreBluetooth, BlueZ, WinRT,
Android and the browser through one surface. The library builds for
`wasm32-unknown-unknown` with no feature flags; Rust 1.94 or newer is required.

## Hardware

The Mendi headband is a consumer fNIRS (functional near-infrared spectroscopy)
device that measures blood oxygenation in the prefrontal cortex using infrared
and red LEDs. It communicates over BLE using protobuf-encoded messages on six
GATT characteristics:

| UUID   | Name        | Data                                                  |
|--------|-------------|-------------------------------------------------------|
| 0xABB1 | Frame       | IMU (accel + gyro) + temperature + 3 optical channels |
| 0xABB2 | Sensor      | Optical sensor register read/write                    |
| 0xABB3 | IMU         | IMU register read/write                               |
| 0xABB4 | ADC         | Battery voltage, charging status, USB status          |
| 0xABB5 | Diagnostics | Self-test results (IMU ok, sensor ok)                 |
| 0xABB6 | Calibration | LED current offsets, auto-calibration, low-power mode |

Each optical channel (left, right, pulse) provides three readings:
- **IR** (infrared) — penetrates tissue to measure oxygenated hemoglobin
- **Red** — measures deoxygenated hemoglobin
- **Ambient** — background light for subtraction

## Quick start

```rust
use mendi::prelude::*;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let client = MendiClient::new(MendiClientConfig::default());
    let (mut rx, handle) = client.connect().await?;

    while let Some(event) = rx.recv().await {
        match event {
            MendiEvent::Frame(f) => {
                println!("temp={:.1}°C  IR: L={} R={} P={}",
                    f.temperature, f.ir_left, f.ir_right, f.ir_pulse);
            }
            MendiEvent::Battery(b) => {
                println!("Battery: {:.2}V charging={}", b.voltage(), b.charging);
            }
            MendiEvent::Disconnected => break,
            _ => {}
        }
    }
    Ok(())
}
```

## CLI usage

```bash
# Run the CLI (scans, connects, and prints all data)
cargo run

# With debug logging
RUST_LOG=mendi=debug cargo run
```

Interactive commands once connected:
- `q` – quit
- `c` – write default calibration (auto-cal on)
- `e` – enable optical sensor
- `d` – disable optical sensor

### TUI (real-time charts)

```bash
# Real device
cargo run --features tui --bin mendi-tui

# Simulated (no hardware needed)
cargo run --features tui --bin mendi-tui -- --simulate
```

Keys: `1` IR view, `2` full view, `+/-` scale, `a` auto-scale,
`v` smooth toggle, `p` pause, `r` resume, `c` clear, `q` quit

## Using as a library

```toml
[dependencies]
mendi = "0.0.3"

# With simulation/mock support for testing:
mendi = { version = "0.0.3", features = ["simulate"] }
```

## Features

| Feature | Default | Description |
|---------|---------|-------------|
| `simulate` | No | Simulated and mock devices for testing without hardware (native only) |
| `tui` | No | Terminal UI with real-time charts (implies `simulate`; native only) |
| `regenerate-proto` | No | Rebuild protobuf Rust types from `proto/device_v4.proto` (requires `protoc`) |

By default, no extra features are enabled and **no system dependencies** are
required beyond a Rust toolchain. At run time Linux needs BlueZ, which every
desktop distribution ships.

`simulate` and `tui` are inert on `wasm32-unknown-unknown` rather than compile
errors: the simulator runs on tokio's timer and `crossterm` has no wasm backend.

### Browser

```bash
cargo build --lib --target wasm32-unknown-unknown
```

On wasm, spawning and timers go through `webbluetooth-wasm` (the page's event
loop and `setTimeout`) instead of tokio. Device access follows the Web
Bluetooth grant model: the client asks for the Mendi service (`fc3eabb0-…`)
and Device Information (`0x180A`), and nothing else.

A page loading the module supplies one import of its own besides the
`webbluetooth-wasm` shim's: the wall clock, which std does not have on
`wasm32-unknown-unknown` and every reading is timestamped with.

```js
const instance = await instantiate(fetch('./your.wasm'), {
  mendi: { mendi_now_ms: () => Date.now() },
});
```

[`examples/web`](examples/web) is a page that streams from a headband over the
browser's own Web Bluetooth — optical channels, IMU and temperature, drawn in a
worker on an `OffscreenCanvas`:

```bash
examples/web/build.sh
python3 -m http.server --directory examples/web/dist 8000
```

Then open <http://localhost:8000/> in Chrome or Edge.

## Protocol details

The wire protocol is defined in `proto/device_v4.proto` (protobuf v3). All
characteristics use protobuf encoding. The Frame characteristic (0xABB1) is
the primary data stream, delivering real-time sensor readings at the headband's
native sample rate.

### Protobuf code generation

The Rust types for the wire protocol live in the `wire` module. By default,
**pre-generated code** is used (`src/wire_generated.rs`), so you do **not**
need `protoc` or the Protocol Buffers compiler installed to build this crate.

If you modify `proto/device_v4.proto` and want to regenerate the Rust types,
enable the `regenerate-proto` feature:

```bash
cargo build --features regenerate-proto
```

This requires `protoc` to be installed on your system ([install instructions](https://grpc.io/docs/protoc-installation/)).
After regenerating, copy the output from `target/debug/build/mendi-*/out/mendi.rs`
to `src/wire_generated.rs` to update the bundled version:

```bash
cp target/debug/build/mendi-*/out/mendi.rs src/wire_generated.rs
```

### Frame fields

| Field | Type | Description |
|-------|------|-------------|
| `timestamp` | f64 | Wall-clock time of arrival, ms since Unix epoch |
| `acc_x`, `acc_y`, `acc_z` | i32 | Accelerometer (raw int16, ±2 g default) |
| `ang_x`, `ang_y`, `ang_z` | i32 | Gyroscope (raw int16, ±125 °/s default) |
| `temperature` | f32 | Temperature in °C |
| `ir_left`, `ir_right`, `ir_pulse` | i32 | Infrared readings |
| `red_left`, `red_right`, `red_pulse` | i32 | Red LED readings |
| `amb_left`, `amb_right`, `amb_pulse` | i32 | Ambient light readings |

Convenience methods on `FrameReading` convert raw IMU values to physical units:
- `accel_x_g()`, `accel_y_g()`, `accel_z_g()` — acceleration in g
- `gyro_x_dps()`, `gyro_y_dps()`, `gyro_z_dps()` — angular velocity in °/s

### UUID namespace

Mendi uses a vendor-specific UUID base: `fc3eXXXX-c6c4-49e6-922a-6e551c455af5`.
Use `mendi_uuid(short)` to construct UUIDs from 16-bit short codes.

## Simulation & testing (feature `simulate`)

The `simulate` feature adds two test utilities that don't require hardware:

### SimulatedDevice

Generates realistic fNIRS data with sinusoidal optical signals, IMU noise,
and periodic battery/calibration events:

```rust
use mendi::simulate::{SimulatedDevice, SimConfig};
use mendi::types::MendiEvent;

let config = SimConfig {
    frame_rate_hz: 25.0,
    disconnect_after_frames: Some(100),
    ..Default::default()
};
let (mut rx, handle) = SimulatedDevice::start(config);
while let Some(event) = rx.recv().await {
    // Same MendiEvent stream as real hardware
}
```

Run the simulator binary:
```bash
cargo run --features simulate --bin mendi-sim
cargo run --features simulate --bin mendi-sim -- --frames 500 --hz 50
```

### MockDevice

Deterministic scripted mock for unit tests — no timing, no randomness:

```rust
use mendi::simulate::MockDevice;
use mendi::types::MendiEvent;

let (mut rx, mock) = MockDevice::with_frames(10, 32);
// Receives: Connected, 10 Frames, Disconnected
```

## MendiHandle API

Once connected, the `MendiHandle` provides:

| Method | Description |
|--------|-------------|
| `write_calibration(...)` | Set LED current offsets and auto-calibration mode |
| `enable_sensor()` | Start optical sensor data (some FW versions require this) |
| `disable_sensor()` | Stop optical sensor data |
| `write_sensor_register(addr, data)` | Low-level optical sensor register write |
| `read_sensor_register(addr)` | Low-level optical sensor register read; the value arrives as `MendiEvent::SensorRead` |
| `write_imu_register(addr, data)` | Low-level IMU register write |
| `read_imu_register(addr, n)` | Low-level IMU register read request (the response is not delivered yet) |
| `is_connected()` | Check BLE connection status |
| `disconnect()` | Gracefully disconnect |

## Changelog

See [CHANGELOG.md](CHANGELOG.md).

## License

MIT
