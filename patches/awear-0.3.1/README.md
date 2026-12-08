# awear-rs

Rust client for [AWEAR](https://www.awear.us) EEG devices over Bluetooth Low Energy.

Provides a library crate (`awear`) for scanning, connecting, authenticating, and streaming EEG data, plus a full-screen terminal UI for real-time waveform visualization.

## Features

- BLE scanning and connection via [webbluetooth](https://github.com/eugenehp/webbluetooth) (the Web Bluetooth API in Rust); the library also builds for `wasm32-unknown-unknown`
- HMAC-SHA256 challenge-response authentication (AWEAR handshake protocol)
- LUCA protocol parsing (header + hex-encoded EEG data blocks)
- Legacy packet format fallback (24-bit signed EEG, battery, signal, misc)
- Async event stream via `tokio::sync::mpsc`
- Full-screen TUI with real-time scrolling EEG waveform (ratatui + crossterm)
- Simulation mode for development without hardware (`--simulate`)

## Quick Start

### Library

```toml
[dependencies]
awear = "0.3"
# Library only, without the TUI dependencies:
# awear = { version = "0.3", default-features = false }
```

```rust
use awear::prelude::*;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let client = AwearClient::new(AwearClientConfig::default());
    let (mut rx, handle) = client.connect().await?;
    while let Some(event) = rx.recv().await {
        match event {
            // Streaming is accepted once the handshake has completed.
            AwearEvent::Ready => {
                handle.set_time().await?;
                handle.start().await?;
            }
            AwearEvent::Eeg(r) => println!("EEG: {} samples", r.samples.len()),
            AwearEvent::Battery(b) => println!("Battery: {}%", b),
            AwearEvent::Disconnected => break,
            _ => {}
        }
    }
    Ok(())
}
```

### Headless CLI

```bash
cargo run --bin awear-rs
```

Scans for AWEAR devices, connects to the strongest one, authenticates, sets the device clock, sends `START`, and prints all events to stdout.

### Terminal UI

```bash
cargo run --bin tui
```

Full-screen EEG waveform display with:

| Key | Action |
|-----|--------|
| `Tab` | Device picker |
| `+` / `-` | Zoom out / in |
| `a` | Auto-scale Y axis |
| `v` | Toggle smoothing overlay |
| `p` / `r` | Pause / resume |
| `c` | Clear waveform |
| `d` | Disconnect |
| `q` / `Esc` | Quit |

Simulation mode (no hardware needed):

```bash
cargo run --bin tui -- --simulate
```

## Building

```bash
# Full build (library + CLI + TUI)
cargo build

# Library only (no TUI dependencies)
cargo build --no-default-features
```

### Browser

The library builds for `wasm32-unknown-unknown`, where `AwearClient::connect`
opens the browser's device chooser. `examples/web` is a page that streams from
a device:

```bash
examples/web/build.sh
python3 -m http.server --directory examples/web/dist 8000
```

See [examples/web/README.md](examples/web/README.md).

### macOS Bluetooth Permissions

On macOS, Bluetooth access requires an embedded `Info.plist`. The `build.rs` script handles this automatically via `ld -sectcreate`. If scanning returns no devices, ensure Bluetooth is enabled and the terminal has Bluetooth permission in System Settings > Privacy & Security.

## Protocol Overview

The AWEAR device uses a custom BLE protocol over a single GATT service:

| UUID | Role |
|------|------|
| `FC740001-...-45951B5B01D7` | Service |
| `FC740002-...-45951B5B01D7` | TX (write commands to device) |
| `FC740003-...-45951B5B01D7` | RX (notifications from device) |

### Connection Flow

1. **Scan** for devices advertising "AWEAR" in their name
2. **Connect** and discover GATT services
3. **Handshake**: device sends `AWEAR_CONNECTED:<challenge>`
4. **Authenticate**: reply with `CRPL:<HMAC-SHA256-truncated>` (write-without-response)
5. **Ready**: device confirms with `AWEAR_READY:...`
6. **Stream**: send `START` command to begin EEG data flow

### Commands

Plain ASCII, written to TX without response; the device replies with text
(`Unknown command: …` otherwise). `protocol::command` builds them.

| Command | Meaning |
|---|---|
| `START` / `STOP` | Start / stop streaming EEG |
| `TIME: <unix secs>` | Set the device clock (`TIME:` alone reports it) |
| `SSE:0` / `SSE:1` | Send the EEG saved in the EEPROM; `1` erases it after a full transfer (bare `SSE` is rejected) |
| `SSSE` | Stop sending saved EEG |
| `DSE` | Erase saved EEG without sending it |
| `SSEC:0/1` | Send saved EEG automatically on connect |
| `SED:0/1` | Save EEG to the EEPROM while disconnected |
| `DSES:0/1` | Delete saved EEG once all of it is sent |
| `SQE:0/1` | Send EEG raw (format 7) or delta-compressed (format 8) |
| `CEE:<start>:<secs>` | Generate test EEG in the EEPROM (send `STOP` first) |
| `VER`, `INFO` | Versions; device name, IDs and settings |
| `DISC`, `UPDT` | Disconnect; enter firmware-update (DFU) mode |

The device also has diagnostic and tuning commands (`TICKS:`, `EST:`,
`ESBT:`, `EMIN:`/`EMAX:`, `EVR:`, `APWR:`/`CPWR:`, `NAME:`, `NOTE:`, `MLOG:`, …).

### Messages (LUCA framing)

Everything the device sends is a 36-byte LUCA header followed by the number
of notifications it announces; the parts are concatenated.

| Offset | Size | Field |
|---|---|---|
| 0 | 4 | `"LUCA"` |
| 4 | 4 | format (big-endian) |
| 8 | 4 | message counter (one per format) |
| 12 | 8 | device ID |
| 20 | 2 | battery mV |
| 22 | 2 | RSSI dBm (signed) |
| 24 | 4 | 1 for EEG replayed from the EEPROM, else 0 |
| 28 | 4 | device clock, Unix seconds |
| 32 | 2 | size of the final part |
| 34 | 2 | number of parts |

| Format | Payload |
|---|---|
| 1 | EEG, ASCII hex, 16-bit big-endian samples |
| 2 | Handshake text |
| 3, 4 | Text (`Battery mV: …`, `RSSI DBm: …`, command replies) |
| 7 | EEG, raw 16-bit little-endian samples |
| 8 | EEG, delta-compressed: `0ddddddd` adds a 7-bit signed delta, `1hhhhhhh llllllll` sets a 15-bit value |

Each EEG message is one second: 256 samples of a single 256 Hz stream, as raw
ADC values centred near 7350; `EegReading::samples` has that offset removed. Saved EEG sent by `SSE:`
arrives in the same formats with `EegReading::from_eeprom` set and the time
it was recorded; live messages also carry the battery (mV) and RSSI, which
the client reports when they change. Text replies to commands arrive
as format 2.

## Tests

```bash
cargo test
```

Besides the parser unit tests, `awear_client` runs the client's protocol logic
against a scripted mock device — handshake and `CRPL:` reply, ready gating,
every EEG format across multiple parts, packet loss, text reports, malformed
framing and disconnection — with no radio involved.

## Crate Structure

```
src/
├── lib.rs            # Public API and prelude
├── awear_client.rs   # BLE scanning, connection, authentication, event dispatch
├── protocol.rs       # GATT UUIDs, constants, HMAC challenge-response
├── types.rs          # AwearEvent, EegReading, DeviceStatus, config types
├── parse.rs          # LUCA and legacy binary packet parsers
├── platform.rs       # spawn / sleep / timeout, per target (tokio or browser)
├── main.rs           # Headless CLI entry point (empty on wasm)
├── cli.rs            # Headless CLI body
├── tui.rs            # ratatui terminal UI body
└── bin/
    └── tui.rs        # TUI entry point (empty on wasm)
```

## License

This project is licensed under the [GNU General Public License v3.0](LICENSE).
