# Web interface

The same library the TUI drives, running in a browser over the browser's own
Web Bluetooth. Connect a headband from a button, watch the optical channels
scroll.

Nothing is re-implemented here. The GATT setup, the protobuf decoding, the
accelerometer and gyroscope scaling — all of it is the `mendi` library,
compiled to `wasm32-unknown-unknown`. This example is a canvas and some glue.

## Running it

```sh
examples/web/build.sh
python3 -m http.server --directory examples/web/dist 8000
```

Then open <http://localhost:8000/> and press **Connect a headband**.

Two requirements that are not this example's choice to make:

- **Chrome or Edge.** Safari and Firefox do not implement Web Bluetooth. The
  page says so rather than failing quietly.
- **`localhost` or HTTPS.** Web Bluetooth needs a secure context, so a
  `file://` URL will not do — hence the server above.

You will also need the `wasm32-unknown-unknown` target:

```sh
rustup target add wasm32-unknown-unknown
```

## What `build.sh` produces

`dist/` is generated and git-ignored:

| File | Where it comes from |
|---|---|
| `web.wasm` | `cargo build --example web --target wasm32-unknown-unknown` |
| `index.html`, `app.js`, `render.js` | copied from this directory |
| `webbluetooth.js` | copied out of the resolved `webbluetooth-wasm` crate |

The shim is deliberately **not** vendored into this repository. It is the other
half of the module's ABI, so it is taken from whichever `webbluetooth-wasm` the
lock file resolved to and cannot drift out of step with the `.wasm` beside it.

## Two threads, and why the split falls where it does

| | Main thread (`app.js`) | Worker (`render.js`) |
|---|---|---|
| Web Bluetooth + the wasm module | ✓ | |
| Ring buffers, autoscaling, every canvas call | | ✓ |
| Per-second DOM writes (status, battery, frame rate) | ✓ | |

`navigator.bluetooth` is exposed on `Window` and not on `WorkerNavigator`, so a
worker cannot reach the radio at all; `requestDevice` additionally has to be
called from a user gesture, which only the main thread has. The shim marshals
straight into the module's memory (`state.exports.wbt_alloc`, `wbt_settle`), so
the module has to share a realm with it. That fixes the BLE half in place; the
drawing is what moves.

The canvas is handed over with `transferControlToOffscreen()`, after which this
page cannot draw to it and the worker can. Samples cross once per animation
frame rather than once each, copied rather than transferred, because at this
size the copy is free.

## How it is put together

There is no `wasm-bindgen`. `webbluetooth-wasm` does not use one — the boundary
is plain numbers over a small hand-written shim — and this example crosses it
the same way. That makes the whole interface between the page and the module
something you can list:

**The module exports** (`examples/web/lib.rs`)

- `mendi_connect()` — the Connect button. Everything else follows from it.
- `wbt_alloc`, `wbt_free`, `wbt_settle`, `wbt_event`, `memory` — not ours; they
  come from `webbluetooth-wasm` and are how the page answers a request.

**The module imports**

- `mendi.mendi_now_ms` — the library's, not the example's: std has no wall
  clock on `wasm32-unknown-unknown`, so every reading is timestamped through
  it. Any page using `mendi` supplies it, as `() => Date.now()`.
- `mendi.*` — the rest are this example's own: `mendi_row` (a row exists, with its name, how
  many traces it overlays, and its rate), `mendi_sample`, `mendi_status`,
  `mendi_battery`, `mendi_active`, and `mendi_log`. `app.js` supplies them and
  forwards the drawing-related ones to the worker.
- `webbluetooth.wbt_call` — every Bluetooth operation, through one import. The
  shim supplies it.

**Connecting has to come from a click.** `requestDevice` opens the browser's own
device chooser, and browsers only permit that during a user gesture.
`mendi_connect` therefore spawns the work and returns immediately rather than
awaiting it, so the chooser opens while the gesture is still live.

The chooser lists devices named `Mendi…` that advertise the Mendi service, and
the page is granted that service plus Device Information (for the firmware and
hardware revisions) — nothing else.

Once connected, the page enables the optical sensor (`MendiHandle::enable_sensor`),
as the Mendi app does: some firmware sends no frames until it has. A failure
there is logged to the console rather than ending the stream.

## What the view does

**Rows.** Left, right and pulse optical channels, each with infrared, red and
ambient overlaid; then accelerometer (g) and gyroscope (°/s) with their three
axes overlaid; then temperature (°C). Every row is mean-removed, because each
optical reading sits on a large DC level set by LED current and skin, and an
accelerometer axis sits on gravity. Each row is then scaled to its own peak,
which is the figure printed after its name.

**Four seconds of history**, the TUI's window. The module declares each row's
rate (`mendi_row`) and the view sizes that row's buffer to `rate × 4 s`.

**Smoothing** (the checkbox, on by default) draws a moving average over a
dimmed copy of the raw trace, so it never hides what the headband actually
sent. The window is the TUI's — 5 samples at 25 Hz.

## Borrowing this for your own page

1. **A browser has no tokio runtime.** The library handles its own internals
   (see `src/platform.rs`), but to spawn *your* top-level task you want
   `webbluetooth-wasm`'s `exec::spawn`, as `mendi_connect` does. Add it under
   `[target.'cfg(target_arch = "wasm32")'.dependencies]`, at the same version
   `webbluetooth` resolves to.
2. **Supply `mendi.mendi_now_ms`.** Leaving it out fails instantiation with
   the missing import named.
3. **Emit the shim from your build**, rather than copying it once by hand.
   `webbluetooth_wasm::SHIM_JS` is the file's contents as a `&str`, compiled in
   from the same source tree as the ABI, which is why `build.sh` copies it
   fresh on every build.
