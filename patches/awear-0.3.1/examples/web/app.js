// The page half of the web example. One 256 Hz stream is light enough to
// draw on the main thread, which is also where Web Bluetooth has to live.
//
// `webbluetooth.js` is the shim from `webbluetooth-wasm`, copied in by
// `build.sh` so it cannot drift from the module's ABI.
import { instantiate } from './webbluetooth.js';

const connect = document.querySelector('#connect');
const statusLine = document.querySelector('#status');
const batteryLine = document.querySelector('#battery');
const signalLine = document.querySelector('#signal');
const rateLine = document.querySelector('#rate');
const canvas = document.querySelector('#trace');
const context = canvas.getContext('2d');

const HZ = 256;
const WINDOW_SECONDS = 4;
const ring = new Float64Array(HZ * WINDOW_SECONDS);
let count = 0;
let received = 0;
let receivedAtLastTick = 0;

let instance = null;
const decoder = new TextDecoder();

// A string out of the module's memory. Built per call: the buffer detaches
// whenever linear memory grows.
function text(pointer, length) {
  return decoder.decode(new Uint8Array(instance.exports.memory.buffer, pointer, length));
}

const LOG = [null, console.error, console.warn, console.info, console.debug, console.debug];

// What `examples/web/lib.rs` declares as its `awear` import namespace.
const imports = {
  awear: {
    awear_status(pointer, length) {
      statusLine.textContent = text(pointer, length);
    },
    awear_log(level, pointer, length) {
      (LOG[level] ?? console.log)(text(pointer, length));
    },
    awear_sample(value) {
      ring[count % ring.length] = value;
      count += 1;
      received += 1;
    },
    awear_battery(percent) {
      batteryLine.textContent = `${percent}%`;
    },
    awear_signal(dbm) {
      signalLine.textContent = `${dbm} dBm`;
    },
    awear_active(active) {
      connect.disabled = active !== 0;
    },
  },
};

function draw() {
  const width = (canvas.width = canvas.clientWidth * devicePixelRatio);
  const height = (canvas.height = canvas.clientHeight * devicePixelRatio);
  context.clearRect(0, 0, width, height);

  const n = Math.min(count, ring.length);
  if (n > 1) {
    const values = new Float64Array(n);
    let total = 0;
    for (let i = 0; i < n; i += 1) {
      values[i] = ring[(count - n + i) % ring.length];
      total += values[i];
    }
    const mean = total / n;
    let peak = 1;
    for (let i = 0; i < n; i += 1) {
      values[i] -= mean;
      peak = Math.max(peak, Math.abs(values[i]));
    }

    context.beginPath();
    for (let i = 0; i < n; i += 1) {
      const x = (i / (ring.length - 1)) * width;
      const y = height / 2 - (values[i] / peak) * (height * 0.42);
      if (i === 0) context.moveTo(x, y);
      else context.lineTo(x, y);
    }
    context.lineWidth = devicePixelRatio;
    context.strokeStyle = '#4cc9f0';
    context.stroke();

    context.font = `${11 * devicePixelRatio}px ui-monospace, monospace`;
    context.fillStyle = '#8a8a94';
    context.fillText(`EEG  ±${peak.toFixed(0)}`, 8, 16 * devicePixelRatio);
  }
  requestAnimationFrame(draw);
}

setInterval(() => {
  rateLine.textContent = `${received - receivedAtLastTick}/s`;
  receivedAtLastTick = received;
}, 1000);

if (!navigator.bluetooth) {
  statusLine.textContent = 'This browser has no Web Bluetooth — use Chrome or Edge.';
} else {
  instance = await instantiate(fetch('./web.wasm'), imports);
  connect.disabled = false;
  statusLine.textContent = 'Ready.';
  connect.addEventListener('click', () => instance.exports.awear_connect());
  requestAnimationFrame(draw);
}
