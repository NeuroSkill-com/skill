# Web interface

The same library the CLI and TUI drive, running in a browser over the
browser's own Web Bluetooth. Connect a device from a button, watch the EEG
scroll.

Nothing is re-implemented here: the LUCA framing, the handshake, and the EEG
decoding are the `awear` library compiled to `wasm32-unknown-unknown`.

## Running it

```sh
rustup target add wasm32-unknown-unknown
examples/web/build.sh
python3 -m http.server --directory examples/web/dist 8000
```

Then open <http://localhost:8000/> in **Chrome or Edge** (Safari and Firefox do
not implement Web Bluetooth) and press **Connect a device**. Web Bluetooth
needs a secure context, so it has to be `localhost` or HTTPS, not `file://`.

## What `build.sh` produces

`dist/` is generated and git-ignored:

| File | Where it comes from |
|---|---|
| `web.wasm` | `cargo build --example web --target wasm32-unknown-unknown --release` |
| `index.html`, `app.js` | copied from this directory |
| `webbluetooth.js` | copied out of the resolved `webbluetooth-wasm` crate |

The shim is not vendored: it is the other half of the module's ABI, so it is
taken from whichever `webbluetooth-wasm` the lock file resolved to.

## The boundary

There is no `wasm-bindgen`; the interface is plain numbers.

- **Exports:** `awear_connect()` — the Connect button. `wbt_*` and `memory`
  come from `webbluetooth-wasm`.
- **Imports:** `awear.*` — `awear_status`, `awear_log`, `awear_sample`,
  `awear_battery`, `awear_signal`, `awear_active`, supplied by `app.js`; and
  `webbluetooth.wbt_call`, supplied by the shim.

Connecting has to come from a click: `AwearClient::connect` opens the
browser's device chooser on wasm (a page cannot scan), and browsers only allow
that during a user gesture. Once the device reports ready, the page sets its
clock and sends `START`.
