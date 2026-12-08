// The page half of the web example: two threads, split where the browser
// forces the split.
//
// Here, on the main thread: Web Bluetooth and the wasm module that drives it.
// That is not a preference. `navigator.bluetooth` is exposed on `Window` and
// not on `WorkerNavigator`, so a worker cannot reach the radio at all; and
// `requestDevice` has to be called from a user gesture, which only this thread
// has. The shim marshals directly into the module's memory besides
// (`state.exports.wbt_alloc`, `wbt_settle`), so the module has to share a realm
// with it.
//
// In `render.js`: the ring buffers and every canvas operation, through an
// `OffscreenCanvas`, so redrawing at 60 Hz never competes with the radio.
//
// `webbluetooth.js` is the shim from `webbluetooth-wasm`, copied in by
// `build.sh` rather than vendored, so it cannot drift from the module's ABI.
import { instantiate } from './webbluetooth.js';

const connect = document.querySelector('#connect');
const statusLine = document.querySelector('#status');
const batteryLine = document.querySelector('#battery');
const rateLine = document.querySelector('#rate');
const smoothing = document.querySelector('#smooth');
const canvas = document.querySelector('#traces');

// Room for many frames of samples: a frame is six rows at 25 Hz, so this
// overflows only if the page is stalled for over a second — and the import
// flushes early rather than dropping any.
const BATCH = 1024;

const indices = new Uint8Array(BATCH);
const valuesA = new Float64Array(BATCH);
const valuesB = new Float64Array(BATCH);
const valuesC = new Float64Array(BATCH);
let pending = 0;

let worker = null;

// Counted here rather than in the worker: this is the point the data actually
// crosses out of the module, so a zero here says the frames never arrived,
// where a zero further in would only say they were not drawn. Row 0 is sent
// once per frame, so counting it counts frames.
let frames = 0;
let framesAtLastTick = 0;

// ── The module's imports ────────────────────────────────────────────────────

let instance = null;
const decoder = new TextDecoder();

// A string from the module's memory. Built per call: the buffer is detached
// whenever linear memory grows, so a cached view would go stale.
function text(pointer, length) {
  return decoder.decode(new Uint8Array(instance.exports.memory.buffer, pointer, length));
}

// Batched rather than posted one at a time, and copied rather than
// transferred: at this size the copy is nothing, and reusing one set of
// buffers here keeps the allocation rate flat.
function flush() {
  if (pending === 0) return;
  worker.postMessage({
    samples: {
      indices: indices.slice(0, pending),
      a: valuesA.slice(0, pending),
      b: valuesB.slice(0, pending),
      c: valuesC.slice(0, pending),
    },
  });
  pending = 0;
}

// What `examples/web/lib.rs` declares as its `mendi` import namespace. The
// shim spreads this alongside its own `webbluetooth` namespace.
const imports = {
  mendi: {
    // The library's wall clock. Required of any page using `mendi`, not just
    // this one: std has no clock on wasm32-unknown-unknown, so every reading
    // is timestamped through this import (see `src/platform.rs`).
    mendi_now_ms: () => Date.now(),

    mendi_status(pointer, length) {
      statusLine.textContent = text(pointer, length);
    },

    mendi_row(index, series, hz, pointer, length) {
      worker.postMessage({ row: { index, series, hz, name: text(pointer, length) } });
    },

    mendi_sample(index, a, b, c) {
      if (index === 0) frames += 1;
      if (pending === BATCH) flush();
      indices[pending] = index;
      valuesA[pending] = a;
      valuesB[pending] = b;
      valuesC[pending] = c;
      pending += 1;
    },

    mendi_battery(volts, percent, charging) {
      const suffix = charging === 1 ? ', charging' : '';
      batteryLine.textContent = `${percent.toFixed(0)}% (${volts.toFixed(2)} V${suffix})`;
    },

    // The library's own logs. Silent otherwise in a browser: `env_logger`
    // wants RUST_LOG and stderr, and a page has neither.
    mendi_log(level, pointer, length) {
      const line = text(pointer, length);
      // log::Level is 1..=5. `trace` is mapped to `debug` rather than
      // `console.trace`, which would print a JS stack that means nothing here.
      const method = [, 'error', 'warn', 'info', 'debug', 'debug'][level] || 'log';
      console[method](`[mendi] ${line}`);
    },

    // Bracketed around the whole streaming task on the Rust side, so this is
    // also how the button comes back after a failure.
    mendi_active(active) {
      connect.disabled = active === 1;
      // Clear the traces when a stream starts rather than when one ends: a
      // finished run stays on screen to be looked at, and a new headband
      // starts from an empty canvas instead of splicing onto the last one's.
      if (active === 1) worker.postMessage({ reset: true });
    },
  },
};

// ── Wiring ──────────────────────────────────────────────────────────────────

// Canvas pixels are device pixels. The worker owns the `OffscreenCanvas`, so it
// is told the size in both units and does the scaling; this side only watches
// for changes.
function postSize() {
  const bounds = canvas.getBoundingClientRect();
  worker.postMessage({
    size: {
      width: bounds.width,
      height: bounds.height,
      ratio: window.devicePixelRatio || 1,
    },
  });
}

function fail(message) {
  statusLine.textContent = message;
  connect.disabled = true;
}

if (!navigator.bluetooth) {
  // Worth saying plainly: the usual cause is Safari or Firefox, where Web
  // Bluetooth is not implemented, and no amount of retrying will help.
  fail('This browser has no Web Bluetooth. Chrome or Edge, over localhost or HTTPS.');
} else if (!canvas.transferControlToOffscreen) {
  fail('This browser cannot hand a canvas to a worker (OffscreenCanvas missing).');
} else {
  worker = new Worker('./render.js');

  // Transferred, not copied: after this the worker draws and this thread
  // cannot, which is the point of it.
  const offscreen = canvas.transferControlToOffscreen();
  worker.postMessage({ canvas: offscreen }, [offscreen]);

  postSize();
  new ResizeObserver(postSize).observe(canvas);

  // Smoothing is the worker's business — it owns the samples — so the checkbox
  // only forwards its state. Sent once up front so the two agree before any
  // data arrives.
  const postSmoothing = () => worker.postMessage({ smooth: smoothing.checked });
  smoothing.addEventListener('change', postSmoothing);
  postSmoothing();

  instance = await instantiate(fetch('./web.wasm'), imports);

  // Hand samples over a frame at a time.
  const pump = () => {
    flush();
    requestAnimationFrame(pump);
  };
  requestAnimationFrame(pump);

  // Once a second, because it is a diagnostic and not an animation: the
  // useful question is whether frames are arriving at all, and at roughly
  // the rate the headband claims.
  setInterval(() => {
    const perSecond = frames - framesAtLastTick;
    framesAtLastTick = frames;
    rateLine.textContent = frames === 0 ? '—' : `${frames} (${perSecond}/s)`;
  }, 1000);

  connect.disabled = false;
  statusLine.textContent = 'Ready.';

  connect.addEventListener('click', () => {
    // Straight through to the module, still inside the click: the chooser has
    // to open while the gesture is live.
    instance.exports.mendi_connect();
  });
}
