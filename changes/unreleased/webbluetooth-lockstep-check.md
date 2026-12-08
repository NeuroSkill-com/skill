### Build

- **webbluetooth lockstep check**: `scripts/check-webbluetooth-lockstep.sh` fails when `Cargo.lock` holds more than one version of any `webbluetooth*` crate, on any target, wasm32 included. It runs in CI ahead of clippy.
