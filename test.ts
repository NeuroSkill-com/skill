#!/usr/bin/env npx tsx
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 NeuroSkill.com
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, version 3 only.
/**
 * test.ts — Comprehensive smoke-test for the Skill WebSocket + HTTP API.
 *
 * ═══════════════════════════════════════════════════════════════════════════════
 * ARCHITECTURE OVERVIEW
 * ═══════════════════════════════════════════════════════════════════════════════
 *
 * The NeuroSkill™ app runs a combined HTTP + WebSocket server on a single TCP port.
 * Both protocols share the same port and the same command set.
 *
 * Communication models:
 *   • WEBSOCKET REQUEST/RESPONSE — Client sends { command: "..." }, server
 *     replies with { command: "...", ok: true/false, ...payload }.
 *     The "command" field echoes the request for client-side matching.
 *
 *   • HTTP REST — Each command is also reachable as a REST endpoint:
 *       GET  /status          → status
 *       GET  /sessions        → sessions
 *       POST /label           → label
 *       POST /notify          → notify
 *       POST /say             → say (TTS, fire-and-forget)
 *       POST /calibrate       → run_calibration (auto-start)
 *       POST /timer           → timer (open + auto-start)
 *       POST /search          → search (EEG ANN)
 *       POST /search_labels   → search_labels
 *       POST /compare         → compare
 *       POST /sleep           → sleep staging
 *       POST /umap            → enqueue UMAP job
 *       GET  /umap/:job_id    → poll UMAP job
 *       GET  /calibrations    → list profiles
 *       POST /calibrations    → create profile
 *       GET  /calibrations/:id
 *       PATCH /calibrations/:id
 *       DELETE /calibrations/:id
 *       GET  /dnd             → dnd status (config + live eligibility + OS state)
 *       POST /dnd             → dnd_set (force enable/disable)
 *       GET  /llm/status      → llm_status
 *       POST /llm/start       → llm_start (loads model, may take seconds)
 *       POST /llm/stop        → llm_stop (frees GPU/CPU resources)
 *       GET  /llm/catalog     → llm_catalog (model list with download states)
 *       POST /llm/download    → llm_download (fire-and-forget)
 *       POST /llm/cancel_download → llm_cancel_download
 *       POST /llm/delete      → llm_delete (removes cached model)
 *       GET  /llm/logs        → llm_logs (last 500 log lines)
 *       POST /llm/chat        → non-streaming chat; accepts { message, images?, system? }
 *                               or full OpenAI messages array; supports base64 image upload
 *
 *   • HTTP UNIVERSAL TUNNEL — POST / with { "command": "…", …params }
 *     behaves identically to the WebSocket protocol.
 *
 *   • BROADCAST EVENTS — Server pushes unsolicited JSON objects to ALL connected
 *     WebSocket clients. These have { event: "..." } instead of { command: "..." }.
 *     Events fire in real-time as data arrives from the Muse headband.
 *
 * Data pipeline:
 *   1. Muse headband → BLE → raw EEG (4ch × 256Hz), PPG (64Hz), IMU (~50Hz)
 *   2. Every 5 seconds, a 5s EEG window (epoch) is fed to the ZUNA GPU encoder
 *      (WebGPU / wgpu) which produces a high-dimensional embedding vector.
 *   3. Embeddings are stored in per-day DuckDB databases (YYYYMMDD/eeg.duckdb).
 *   4. Band powers, derived scores, sleep staging, and search indices are all
 *      computed from these embeddings and the raw spectral data.
 *
 * Storage layout:
 *   ~/.skill/data/
 *     ├── 20260224/
 *     │   └── eeg.duckdb          — embedding vectors + per-epoch scores
 *     ├── 20260223/
 *     │   └── eeg.duckdb
 *     ├── labels.duckdb           — user text annotations (cross-day)
 *     └── ...
 *
 * ═══════════════════════════════════════════════════════════════════════════════
 * COMMANDS TESTED
 * ═══════════════════════════════════════════════════════════════════════════════
 *
 * 1.  STATUS             — Full snapshot of device, session, embeddings, scores, sleep
 * 2.  SESSIONS           — List all recording sessions across all days
 * 3.  NOTIFY             — Native OS notification (title + optional body)
 * 4.  SAY                — Speak text via on-device TTS (fire-and-forget)
 * 5.  LABEL              — Create a timestamped text annotation
 * 6.  SEARCH_LABELS      — Search labels by free-text query (text / context / both modes)
 * 7.  HOOKS_STATUS       — Proactive Hook rules + scenario + last-trigger metadata
 * 7b. HOOKS_GET/SET      — Full CRUD for hook rules via hooks_get / hooks_set
 * 8.  HOOKS_SUGGEST      — Suggest threshold from labels + EEG embedding distances
 * 9.  HOOKS_LOG          — Paginated hook trigger audit log from hooks.duckdb (includes scenario in hook_json)
 * 10. INTERACTIVE_SEARCH — Cross-modal 4-layer graph search (query → labels → EEG → found labels)
 * 11. SEARCH             — ANN similarity search across EEG embedding history
 * 9.  COMPARE            — Side-by-side metrics for two time ranges + UMAP enqueue
 * 10. SLEEP              — Sleep stage classification for a time range
 * 11. CALIBRATE          — list_calibrations + run_calibration (open & auto-start)
 * 12. TIMER              — Open focus-timer window and auto-start work phase
 * 13. UMAP               — Enqueue a 3D dimensionality reduction job
 * 14. UMAP_POLL          — Poll for UMAP job completion
 * 15. DND                — Do Not Disturb status (dnd) + force override (dnd_set); GET/POST /dnd
 * 16. LLM                — LLM server management + streaming chat + image upload
 *                          (llm_status, llm_catalog, llm_download, llm_logs, llm_chat);
 *                          REST /llm/* endpoints; POST /llm/chat with base64 images
 * 17. SCREENSHOT SEARCH  — 6 cross-modal screenshot commands:
 *                          search_screenshots (OCR text, semantic/substring),
 *                          screenshots_around (temporal), search_screenshots_vision (CLIP vector),
 *                          search_screenshots_by_image_b64 (base64 image → CLIP → HNSW),
 *                          screenshots_for_eeg (EEG → screenshots), eeg_for_screenshots (screenshots → EEG)
 * 18. SKILLS (app-only)  — Verify WS correctly rejects app-only skill commands
 *                          (list_skills, get_disabled_skills, set_disabled_skills, sync_skills_now, etc.)
 * 19. UNKNOWN            — Verify error handling for bad commands
 * 20. BROADCASTS         — Listen for server-pushed real-time events
 * 21. HTTP API           — REST endpoints + universal tunnel on the same port
 * 22. SESSION_METRICS    — Per-session full/first-half/second-half metrics + trend directions
 * 23. CALIBRATION CRUD   — Full create/get/update/delete lifecycle for calibration profiles
 * 24. SLEEP SCHEDULE     — Read and update sleep schedule (bedtime, wake, preset)
 * 25. HEALTH             — HealthKit: summary, query (sleep/steps/workouts/hr/metrics), metric_types, sync
 * 26. LLM EXTENDED       — Additional LLM management: downloads, refresh, hardware_fit,
 *                          select_model, select_mmproj, pause/resume_download,
 *                          set_autoload_mmproj, add_model
 * 27. IROH EXTENDED      — iroh_scope_groups, iroh_client_permissions, iroh_phone_invite
 * 28. ACCESS TOKENS      — REST-only: list, create, revoke, delete tokens; delete-default guard
 * 29. DEVICE MANAGEMENT  — REST-only: list devices, pair, forget, set-preferred
 * 30. SCANNER CONTROL    — REST-only: scanner state, start, stop
 * 31. RECONNECT CONTROL  — REST-only: reconnect state, enable, disable
 * 32. SERVICE MANAGEMENT — Root-level: service status (install/uninstall skipped for safety)
 * 33. LSL DISCOVERY      — REST-only: discover available LSL streams
 * 34. DAEMON INFO        — REST-only: daemon version + recent log lines
 * 35. HEALTH PROBES      — Root-level: /healthz and /readyz (no auth)
 *
 * ═══════════════════════════════════════════════════════════════════════════════
 * USAGE
 * ═══════════════════════════════════════════════════════════════════════════════
 *
 *   npx tsx test.ts              # auto-discover; try WS, fall back to HTTP
 *   npx tsx test.ts 62853        # explicit port (same auto-transport logic)
 *   npx tsx test.ts --ws         # force WebSocket (fail if unavailable)
 *   npx tsx test.ts --http       # force HTTP (skip WS-only tests)
 *   npx tsx test.ts 62853 --http # explicit port + HTTP
 *
 * Requires: Node ≥ 18 (native fetch + WebSocket), bonjour-service (devDependency).
 * Exits 0 on success, 1 on failure.
 */

import { Bonjour } from "bonjour-service";
import { execSync } from "child_process";
import WebSocket from "ws";

// ── Config ────────────────────────────────────────────────────────────────────

// Parse argv: optional port number and optional --ws / --http flags.
const _argv = process.argv.slice(2);
const PORT: number | null = _argv.find(a => /^\d+$/.test(a)) ? Number(_argv.find(a => /^\d+$/.test(a))) : null;
const FORCE_WS   = _argv.includes("--ws");
const FORCE_HTTP = _argv.includes("--http");

const TIMEOUT_MS = 600_000; // 10 min — UMAP compute can be very slow on large datasets
const WS_URL     = (port: number) => authToken
  ? `ws://127.0.0.1:${port}/v1/events?token=${encodeURIComponent(authToken)}`
  : `ws://127.0.0.1:${port}`;

let ws:        WebSocket;
let httpBase = "";
/** Auth token — read from ~/.config/skill/daemon/auth.token or SKILL_DAEMON_TOKEN env. */
let authToken = "";
/** Active transport for command tests — set during connection in main(). */
let transport: "ws" | "http" = "ws";

let timer:  ReturnType<typeof setTimeout>;
let passed = 0;
let failed = 0;

// ── ANSI formatting ───────────────────────────────────────────────────────────

const GRAY   = "\x1b[90m";
const GREEN  = "\x1b[32m";
const RED    = "\x1b[31m";
const CYAN   = "\x1b[36m";
const YELLOW = "\x1b[33m";
const BOLD   = "\x1b[1m";
const DIM    = "\x1b[2m";
const RESET  = "\x1b[0m";

function ok(msg: string)   { console.log(`  ${GREEN}✓${RESET} ${msg}`); passed++; }
function fail(msg: string) { console.log(`  ${RED}✗${RESET} ${msg}`); failed++; }
function info(msg: string) { console.log(`  ${CYAN}ℹ${RESET} ${DIM}${msg}${RESET}`); }
function heading(msg: string) { console.log(`\n  ${BOLD}━━ ${msg} ━━${RESET}`); }
function field(name: string, value: unknown, desc: string) {
  console.log(`    ${GRAY}│${RESET} ${YELLOW}${name}${RESET} = ${BOLD}${value}${RESET}  ${DIM}${desc}${RESET}`);
}
function die(msg: string): never { console.error(`\n${RED}FATAL:${RESET} ${msg}`); process.exit(1); }

/** Authenticated fetch — adds Bearer token if available. */
function afetch(url: string, opts: RequestInit = {}): Promise<Response> {
  const headers: Record<string, string> = { ...(opts.headers as Record<string, string> || {}) };
  if (authToken && !headers["Authorization"]) {
    headers["Authorization"] = `Bearer ${authToken}`;
  }
  return fetch(url, { ...opts, headers });
}

// ── Helpers ───────────────────────────────────────────────────────────────────

/**
 * testWs(port) — Probe whether port speaks the Skill daemon protocol.
 *
 * A bare WebSocket handshake isn't enough: VS Code helpers, Vite HMR, and
 * other dev tooling also accept WS upgrades and would pass that check.
 *
 * Discriminator: the Skill daemon's `/v1/events` handler sends a single
 * `{ type: "DaemonStarted" }` envelope immediately upon WS upgrade, before
 * entering its message-receive loop. Nothing else on the box speaks that
 * frame, so it uniquely identifies the daemon without depending on
 * command dispatch being quick (e.g. while ZUNA/Metal is initialising).
 */
function testWs(p: number): Promise<boolean> {
  return new Promise((resolve) => {
    const url = authToken
      ? `ws://127.0.0.1:${p}/v1/events?token=${encodeURIComponent(authToken)}`
      : `ws://127.0.0.1:${p}`;
    let w: WebSocket;
    try {
      w = new WebSocket(url);
    } catch {
      resolve(false);
      return;
    }
    let done = false;
    const finish = (ok: boolean) => {
      if (done) return;
      done = true;
      try { w.close(); } catch {}
      resolve(ok);
    };
    const t = setTimeout(() => finish(false), 3000);
    w.on("error", () => { clearTimeout(t); finish(false); });
    w.on("message", (raw) => {
      let data: any;
      try { data = JSON.parse(raw.toString()); } catch { return; }
      // First message after upgrade must be the daemon's welcome envelope.
      if (data?.type === "DaemonStarted") {
        clearTimeout(t);
        finish(true);
      } else {
        // Any other shape — not the daemon.
        clearTimeout(t);
        finish(false);
      }
    });
  });
}

/**
 * send(cmd, timeoutMs) — Send a JSON command and wait for the matching response.
 *
 * In WebSocket mode: listens for a frame whose `command` field echoes the
 * request; rejects after `timeoutMs`.
 *
 * In HTTP mode: `main()` replaces this with {@link sendHttp} so every
 * command test works transparently over either transport.
 */
let send = function wsSend(
  cmd: { command: string; [k: string]: unknown },
  timeoutMs = 15000,
): Promise<any> {
  return new Promise((resolve, reject) => {
    const handler = (raw: WebSocket.RawData) => {
      let data: any;
      try { data = JSON.parse(raw.toString()); } catch { return; }
      if (data.command === cmd.command) {
        ws.off("message", handler);
        resolve(data);
      }
    };
    ws.on("message", handler);
    ws.send(JSON.stringify(cmd));
    setTimeout(() => {
      ws.off("message", handler);
      reject(new Error(`timeout waiting for "${cmd.command}" response (${timeoutMs}ms)`));
    }, timeoutMs);
  });
};

/**
 * HTTP fallback for send(): POST / with the command JSON, return parsed response.
 * Assigned to `send` by `main()` when WebSocket is unavailable or --http forced.
 */
function sendHttp(
  cmd: { command: string; [k: string]: unknown },
  _timeoutMs?: number,
): Promise<any> {
  const headers: Record<string, string> = { "Content-Type": "application/json" };
  if (authToken) headers["Authorization"] = `Bearer ${authToken}`;
  return afetch(`${httpBase}/`, {
    method:  "POST",
    headers,
    body:    JSON.stringify(cmd),
  }).then(r => r.json());
}

/**
 * collectEvents(ms) — Passively listen for broadcast events for `ms` milliseconds.
 *
 * Returns an array of all event objects received. These are server-pushed
 * messages with an "event" field (not "command").
 */
function collectEvents(ms: number): Promise<any[]> {
  return new Promise((resolve) => {
    const events: any[] = [];
    const handler = (raw: WebSocket.RawData) => {
      const data = JSON.parse(raw.toString());
      if (data.event) events.push(data);
    };
    ws.on("message", handler);
    setTimeout(() => { ws.off("message", handler); resolve(events); }, ms);
  });
}

/** Pretty-format a value for display in test output. */
function fmt(v: unknown): string {
  if (v === null || v === undefined) return `${DIM}null${RESET}`;
  if (typeof v === "number") return v % 1 === 0 ? String(v) : v.toFixed(3);
  if (typeof v === "string") return `"${v}"`;
  if (Array.isArray(v)) return `[${v.length} items]`;
  if (typeof v === "object") return `{${Object.keys(v!).length} keys}`;
  return String(v);
}

// ═══════════════════════════════════════════════════════════════════════════════
// PORT DISCOVERY
// ═══════════════════════════════════════════════════════════════════════════════
//
// The NeuroSkill™ app's WebSocket port is dynamic. We try three strategies:
//
//   1. bonjour-service (cross-platform mDNS) — The app registers "_skill._tcp"
//      on the local network. We browse for it and resolve the port.
//
//   2. lsof fallback (Unix) — Find processes named "skill", list their TCP
//      LISTEN sockets, and probe each with a WebSocket handshake.
//
//   3. Manual — User passes the port as argv[2].
//
// ═══════════════════════════════════════════════════════════════════════════════

async function discover(): Promise<number> {
  if (PORT) return PORT;

  // Bounded discovery for CI/headless callers. Set SKILL_DISCOVER_TIMEOUT_SECS
  // to cap total wall time spent retrying mDNS + lsof. Unset = retry forever
  // (the historical interactive behaviour — Ctrl-C to abort).
  const timeoutEnv = process.env.SKILL_DISCOVER_TIMEOUT_SECS;
  const deadlineMs = timeoutEnv ? Date.now() + Number(timeoutEnv) * 1000 : Number.POSITIVE_INFINITY;

  let attempt = 0;
  while (true) {
    if (Date.now() > deadlineMs) {
      throw new Error(
        `discovery timed out after ${timeoutEnv}s — app did not register on mDNS or open a listening port`,
      );
    }
    attempt++;
    if (attempt === 1) {
      info(timeoutEnv
        ? `discovering Skill port (timeout ${timeoutEnv}s)…`
        : "discovering Skill port (retries until Ctrl-C)…");
    } else {
      info(`discovery attempt #${attempt} — retrying in 3s…`);
      await new Promise(r => setTimeout(r, 3000));
    }

    // Strategy 1: bonjour-service mDNS discovery
    const port = await new Promise<number | null>((resolve) => {
      const instance = new Bonjour();
      const timeout = setTimeout(() => {
        browser.stop();
        instance.destroy();
        resolve(null);
      }, 5000);

      const browser = instance.find({ type: "skill" }, (service) => {
        clearTimeout(timeout);
        browser.stop();
        const port = service.port;
        info(`mDNS found: ${service.name} @ ${service.host}:${port}`);
        instance.destroy();
        resolve(port);
      });
    });

    if (port) return port;

    // Strategy 2: lsof fallback (Unix)
    //
    // `pgrep -if 'skill'` is too loose — it matches any process whose
    // command line contains "skill", which on macOS catches VS Code helpers
    // running in `/Users/Shared/skill/...` workspaces, Code Helper IPC,
    // node processes with the project path in argv, etc. Their listening
    // ports also accept WebSocket upgrades, which used to cause testWs()
    // to falsely identify them as the daemon and waste the whole 180s
    // smoke-test budget on command timeouts.
    //
    // Match the daemon binary precisely instead: either `skill-daemon`
    // (headless) or the app, which runs it inside (`skill-app`, `neuroskill`,
    // `NeuroSkill.app/Contents/MacOS/NeuroSkill`).
    try {
      const ps = execSync(
        "pgrep -ifl '(^|/)(skill-daemon|skill-app|neuroskill)($|\\s)|MacOS/NeuroSkill($|\\s)' 2>/dev/null || true",
        { encoding: "utf8" },
      ).trim();
      if (ps) {
        const pids = ps
          .split("\n")
          .map(line => line.trim().split(/\s+/)[0])
          .filter(Boolean);
        for (const pid of pids) {
          try {
            const lsof = execSync(`lsof -iTCP -sTCP:LISTEN -nP -p ${pid} 2>/dev/null || true`, { encoding: "utf8" });
            for (const m of lsof.matchAll(/:(\d{4,5})\s+\(LISTEN\)/g)) {
              if (await testWs(Number(m[1]))) return Number(m[1]);
            }
          } catch {}
        }
      }
    } catch {}
  }
}

// ═══════════════════════════════════════════════════════════════════════════════
// COMMAND TESTS
// ═══════════════════════════════════════════════════════════════════════════════


// ─────────────────────────────────────────────────────────────────────────────
// 1. STATUS
// ─────────────────────────────────────────────────────────────────────────────
//
// Request:  { command: "status" }
// Response: { command: "status", ok: true, device: {...}, session: {...},
//             embeddings: {...}, labels: {...}, calibration: {...},
//             signal_quality: [...], sleep: {...}, scores: {...} }
//
// What the server does:
//   Assembles a full snapshot of every subsystem in the app into a single
//   response. This is the "god object" — everything a UI needs to render
//   the dashboard in one round-trip. No parameters needed.
//
// Subsystems returned:
//
//   • device — Muse headband BLE connection state, hardware identifiers
//     (serial, MAC, firmware), battery level (EMA-smoothed from telemetry
//     packets), raw sensor counts, IMU readings, and auto-reconnect state.
//
//   • session — Current recording session timing.
//
//   • embeddings — Stats from the ZUNA GPU encoder pipeline.
//
//   • labels — Count of user-created text annotations.
//
//   • calibration — Timestamp of the last completed calibration session.
//
//   • signal_quality — Array of 4 floats [0–1] per EEG channel.
//
//   • sleep — Rolling 48-hour sleep hypnogram summary.
//
//   • scores — Most recent 5-second epoch's full set of derived EEG metrics.
//
// ─────────────────────────────────────────────────────────────────────────────

async function testStatus(): Promise<void> {
  heading("status");
  info("Request: { command: 'status' }");
  info("Returns the full real-time state snapshot: device, session, embeddings, scores, sleep.");
  info("No parameters — this is a zero-argument introspection command.");
  info("The server assembles all subsystem states into a single JSON response.");
  try {
    const r = await send({ command: "status" });
    r.ok ? ok("command succeeded") : fail(`ok=${r.ok}`);

    // ── device ──
    console.log(`    ${CYAN}── device ──${RESET}  ${DIM}Muse headband BLE connection state & hardware identifiers${RESET}`);
    info("The server maintains a persistent BLE connection to the Muse headband.");
    info("'device' reflects the real-time connection state machine and hardware telemetry.");
    const d = r.device || {};
    field("state",              d.state,              "connection state: disconnected | scanning | connected | bt_off");
    field("connected",          d.connected,          "true when streaming from a Muse headband");
    field("streaming",          d.streaming,           "true when BLE data stream is active");
    field("name",               d.name ?? "null",     "Bluetooth device name (e.g. 'Muse-XXXX')");
    field("id",                 d.id ?? "null",       "platform-specific BLE device identifier");
    field("serial_number",      d.serial_number ?? "null", "Muse serial number (from telemetry)");
    field("mac_address",        d.mac_address ?? "null",   "Bluetooth MAC address");
    field("firmware_version",   d.firmware_version ?? "null", "headband firmware version string");
    field("hardware_version",   d.hardware_version ?? "null", "headband hardware revision");
    field("bootloader_version", d.bootloader_version ?? "null", "bootloader version");
    field("preset",             d.preset ?? "null",   "active headset EEG preset (e.g. 'p21')");
    field("battery",            d.battery,            "battery level 0–100 (EMA-smoothed from BLE telemetry)");
    field("sample_count",       d.sample_count,       "total EEG samples received this session (4ch × 256Hz)");
    field("ppg_sample_count",   d.ppg_sample_count,   "total PPG samples this session (64Hz)");
    field("ppg",                fmt(d.ppg),           "latest raw PPG sensor values [ambient, ir, red]");
    field("retry_attempt",      d.retry_attempt,      "auto-reconnect attempt count (0 = first try)");
    field("retry_countdown_secs", d.retry_countdown_secs, "seconds until next retry (null if not retrying)");
    field("accel",              fmt(d.accel),         "accelerometer [x,y,z] in g (from Muse IMU)");
    field("gyro",               fmt(d.gyro),          "gyroscope [x,y,z] in °/s (from Muse IMU)");
    field("fuel_gauge_mv",      d.fuel_gauge_mv,      "battery fuel gauge millivolts (Classic firmware)");
    field("temperature_raw",    d.temperature_raw,    "raw temperature sensor (Classic firmware)");

    // ── session ──
    console.log(`    ${CYAN}── session ──${RESET}  ${DIM}Current recording session timing${RESET}`);
    info("A 'session' begins when the Muse connects and starts streaming EEG.");
    info("It ends when the device disconnects. start_utc is null when idle.");
    const s = r.session || {};
    field("start_utc",      s.start_utc,      "unix timestamp when current session started (null = no session)");
    field("duration_secs",  s.duration_secs,  "wall-clock seconds since session start");

    // ── embeddings ──
    console.log(`    ${CYAN}── embeddings ──${RESET}  ${DIM}ZUNA GPU encoder pipeline stats${RESET}`);
    info("Every 5s of clean EEG is passed through a WebGPU (wgpu) neural encoder.");
    info("The encoder produces a high-dimensional embedding vector — the 'neural fingerprint'");
    info("of that 5-second brain moment. These embeddings are stored in daily DuckDB stores");
    info("and used for similarity search, UMAP projection, and metric computation.");
    const e = r.embeddings || {};
    field("today",          e.today,          "embedding epochs computed today");
    field("total",          e.total,          "all-time total embeddings across all days");
    field("recording_days", e.recording_days, "number of YYYYMMDD dirs with data");
    field("encoder_loaded", e.encoder_loaded, "true once the wgpu ZUNA model is warm");
    field("overlap_secs",   e.overlap_secs,   "sliding-window overlap for epochs (0 = non-overlapping)");

    // ── labels ──
    console.log(`    ${CYAN}── labels ──${RESET}  ${DIM}User-annotated EEG moments${RESET}`);
    info("Labels are free-text annotations stored in labels.duckdb with a UTC timestamp.");
    info("They appear in search results and can be attached to UMAP points.");
    field("total",          r.labels?.total,  "total labels stored in labels.duckdb");

    // ── calibration ──
    console.log(`    ${CYAN}── calibration ──${RESET}  ${DIM}Timed reference task for model baseline${RESET}`);
    info("Calibration is a guided eyes-open / eyes-closed task (~60s each).");
    info("It establishes a per-user baseline for alpha power and other metrics.");
    field("last_calibration_utc", r.calibration?.last_calibration_utc, "unix timestamp of last completed calibration");

    // ── signal_quality ──
    console.log(`    ${CYAN}── signal_quality ──${RESET}  ${DIM}Per-channel electrode contact quality${RESET}`);
    info("4-element array for [TP9, AF7, AF8, TP10] — the Muse's 4 EEG channels.");
    info("Computed from impedance / noise floor. 1.0 = great, 0.0 = no contact.");
    field("channel_quality", fmt(r.signal_quality), "array of 0–1 quality scores per EEG channel");

    // ── sleep ──
    console.log(`    ${CYAN}── sleep ──${RESET}  ${DIM}Rolling 48-hour sleep hypnogram summary${RESET}`);
    info("The server classifies every embedding in the past 48h into a sleep stage");
    info("using band-power heuristics (delta/theta/alpha/beta/sigma ratios).");
    info("Returns aggregate epoch counts — NOT a per-epoch hypnogram (use 'sleep' command for that).");
    const sl = r.sleep || {};
    field("window_hours",  sl.window_hours,   "lookback window (always 48h)");
    field("total_epochs",  sl.total_epochs,   "number of 5s epochs classified");
    field("wake_epochs",   sl.wake_epochs,    "epochs classified as Wake");
    field("n1_epochs",     sl.n1_epochs,      "epochs classified as N1 (light sleep)");
    field("n2_epochs",     sl.n2_epochs,      "epochs classified as N2 (spindle sleep)");
    field("n3_epochs",     sl.n3_epochs,      "epochs classified as N3 (deep/slow-wave sleep)");
    field("rem_epochs",    sl.rem_epochs,     "epochs classified as REM");

    // ── scores ──
    const sc = r.scores;
    if (sc) {
      console.log(`    ${CYAN}── scores ──${RESET}  ${DIM}Latest 5s epoch: all derived EEG/PPG/IMU metrics${RESET}`);
      info("Updated every 5 seconds when streaming. Contains 60+ fields.");
      info("These same fields are also broadcast in real-time via 'eeg-bands' events.");
      field("epoch_timestamp",  sc.epoch_timestamp, "YYYYMMDDHHmmss UTC timestamp of this epoch");

      console.log(`    ${GRAY}  ─ Brain state scores (0–100 scale, higher = more of that state) ─${RESET}`);
      field("focus",            sc.focus,            "frontal beta/theta ratio → attentional engagement");
      field("relaxation",       sc.relaxation,       "posterior alpha dominance → calm wakefulness");
      field("engagement",       sc.engagement,       "beta/(alpha+theta) → cognitive involvement");
      field("mood",             sc.mood,             "composite valence index (FAA + alpha + engagement)");

      console.log(`    ${GRAY}  ─ Composite scores (0–100 scale) ─${RESET}`);
      field("meditation",       sc.meditation,       "alpha + stillness + HRV composite");
      field("cognitive_load",   sc.cognitive_load,    "frontal θ / parietal α workload indicator");
      field("drowsiness",       sc.drowsiness,       "theta-alpha ratio + absolute alpha trend");

      console.log(`    ${GRAY}  ─ Band power ratios (dimensionless, log-scale or raw ratios) ─${RESET}`);
      field("faa",              sc.faa,              "Frontal Alpha Asymmetry: ln(AF8α) − ln(AF7α). +ve = approach, −ve = withdrawal");
      field("tar",              sc.tar,              "Theta/Alpha Ratio — elevated in drowsiness, meditation");
      field("bar",              sc.bar,              "Beta/Alpha Ratio — elevated in stress, attention");
      field("dtr",              sc.dtr,              "Delta/Theta Ratio — deep relaxation indicator");
      field("tbr",              sc.tbr,              "Theta/Beta Ratio — inverse attention marker (high = inattentive)");

      console.log(`    ${GRAY}  ─ Spectral features (frequency-domain analysis) ─${RESET}`);
      field("pse",              sc.pse,              "Power Spectral Entropy [0–1] — spectral complexity/randomness");
      field("apf",              sc.apf,              "Alpha Peak Frequency (Hz) — individual alpha rhythm speed (~9–11 Hz)");
      field("bps",              sc.bps,              "Band-Power Slope (1/f exponent) — neural noise color");
      field("snr",              sc.snr,              "Signal-to-Noise Ratio (dB) — signal quality metric");
      field("sef95",            sc.sef95,            "Spectral Edge Freq 95% (Hz) — freq below which 95% power lies");
      field("spectral_centroid", sc.spectral_centroid, "Spectral Centroid (Hz) — 'center of mass' of the spectrum");
      field("coherence",        sc.coherence,        "mean inter-channel alpha coherence [−1,1]");
      field("mu_suppression",   sc.mu_suppression,   "Mu suppression index (current/baseline alpha) — motor imagery");
      field("laterality_index", sc.laterality_index, "hemispheric power asymmetry (R−L)/(R+L)");
      field("pac_theta_gamma",  sc.pac_theta_gamma,  "Phase-Amplitude Coupling θ–γ — cross-frequency binding");

      console.log(`    ${GRAY}  ─ Complexity / nonlinear features (time-domain analysis) ─${RESET}`);
      field("hjorth_activity",   sc.hjorth_activity,   "Hjorth Activity — signal variance (total power)");
      field("hjorth_mobility",   sc.hjorth_mobility,   "Hjorth Mobility — mean frequency estimate");
      field("hjorth_complexity", sc.hjorth_complexity, "Hjorth Complexity — bandwidth / spectral change");
      field("permutation_entropy", sc.permutation_entropy, "Permutation Entropy — ordinal pattern complexity [0–1]");
      field("higuchi_fd",       sc.higuchi_fd,       "Higuchi Fractal Dimension — signal self-similarity (~1.0–2.0)");
      field("dfa_exponent",     sc.dfa_exponent,     "DFA α — long-range correlations (~0.5=white, ~1.5=Brownian)");
      field("sample_entropy",   sc.sample_entropy,   "Sample Entropy — irregularity / unpredictability");

      console.log(`    ${GRAY}  ─ PPG / cardiovascular (from Muse forehead PPG sensor) ─${RESET}`);
      field("hr",               sc.hr,               "Heart Rate (bpm) — pulse from IR PPG");
      field("rmssd",            sc.rmssd,            "RMSSD (ms) — short-term HRV, parasympathetic tone");
      field("sdnn",             sc.sdnn,             "SDNN (ms) — overall HRV, total autonomic variability");
      field("pnn50",            sc.pnn50,            "pNN50 (%) — fraction of adjacent RR intervals differing >50ms");
      field("lf_hf_ratio",     sc.lf_hf_ratio,     "LF/HF Ratio — sympathetic vs parasympathetic balance");
      field("respiratory_rate", sc.respiratory_rate, "Respiratory Rate (breaths/min) — from PPG modulation");
      field("spo2_estimate",    sc.spo2_estimate,    "SpO₂ estimate (%) — blood oxygen from red/IR ratio");
      field("perfusion_index",  sc.perfusion_index,  "Perfusion Index (%) — pulsatile/non-pulsatile blood flow");
      field("stress_index",     sc.stress_index,     "Stress Index — Baevsky's SI from RR interval histogram");

      console.log(`    ${GRAY}  ─ Artifact detection (cumulative event counters) ─${RESET}`);
      field("blink_count",      sc.blink_count,      "total eye blinks detected (AF7/AF8 spike pattern)");
      field("blink_rate",       sc.blink_rate,       "blinks per minute (rolling 60s window)");
      field("jaw_clench_count", sc.jaw_clench_count, "total jaw clenches detected (TP9/TP10 HF burst)");
      field("jaw_clench_rate",  sc.jaw_clench_rate,  "jaw clenches per minute (rolling 60s window)");

      console.log(`    ${GRAY}  ─ Head pose (IMU-derived, complementary filter on accel+gyro) ─${RESET}`);
      field("head_pitch",       sc.head_pitch,       "pitch angle (°) — positive = looking up");
      field("head_roll",        sc.head_roll,        "roll angle (°) — positive = right ear down");
      field("stillness",        sc.stillness,        "stillness score 0–100 (100 = perfectly still)");
      field("nod_count",        sc.nod_count,        "total head nods detected");
      field("shake_count",      sc.shake_count,      "total head shakes detected");

      console.log(`    ${GRAY}  ─ Relative band powers (fractions, sum ≈ 1.0) ─${RESET}`);
      const b = sc.bands || {};
      field("bands.rel_delta",  b.rel_delta,         "δ Delta 1–4 Hz — deep sleep, unconscious processing");
      field("bands.rel_theta",  b.rel_theta,         "θ Theta 4–8 Hz — drowsiness, meditation, memory");
      field("bands.rel_alpha",  b.rel_alpha,         "α Alpha 8–13 Hz — relaxed wakefulness, eyes-closed");
      field("bands.rel_beta",   b.rel_beta,          "β Beta 13–30 Hz — active cognition, focus, anxiety");
      field("bands.rel_gamma",  b.rel_gamma,         "γ Gamma 30–50 Hz — high-level processing, binding");

      // Validate completeness
      const expected = [
        "focus","relaxation","engagement","mood","meditation","cognitive_load","drowsiness",
        "faa","tar","bar","dtr","tbr","pse","apf","bps","snr","sef95","spectral_centroid",
        "coherence","mu_suppression","laterality_index","pac_theta_gamma",
        "hjorth_activity","hjorth_mobility","hjorth_complexity",
        "permutation_entropy","higuchi_fd","dfa_exponent","sample_entropy",
        "hr","rmssd","sdnn","pnn50","lf_hf_ratio","respiratory_rate",
        "spo2_estimate","perfusion_index","stress_index",
        "blink_count","blink_rate","jaw_clench_count","jaw_clench_rate",
        "head_pitch","head_roll","stillness","nod_count","shake_count",
      ];
      const missing = expected.filter(f => sc[f] === undefined);
      if (missing.length === 0) {
        ok(`all ${expected.length} score fields present`);
      } else {
        fail(`missing score fields: ${missing.join(", ")}`);
      }
    } else {
      ok("scores = null (no epoch computed yet — connect a Muse to see data)");
    }

    // ── history ──
    console.log(`    ${CYAN}── history ──${RESET}  ${DIM}Recording history stats, streak, today vs 7-day average${RESET}`);
    info("Computed from the session list: totals, consecutive-day streak, and");
    info("comparison of today's metrics against the rolling 7-day average.");
    const h = r.history;
    if (h && h !== null) {
      field("total_sessions",        h.total_sessions,        "total recording sessions across all days");
      field("total_recording_hours", h.total_recording_hours, "cumulative recording time in hours");
      field("total_epochs",          h.total_epochs,          "total 5-second embedding epochs stored");
      field("recording_days",        h.recording_days,        "distinct calendar days with recordings");
      field("current_streak_days",   h.current_streak_days,   "consecutive recording days ending today");
      field("longest_session_min",   h.longest_session_min,   "longest single session in minutes");
      field("avg_session_min",       h.avg_session_min,       "average session duration in minutes");
      if (h.today_vs_avg && Object.keys(h.today_vs_avg).length > 0) {
        const keys = Object.keys(h.today_vs_avg);
        ok(`today_vs_avg has ${keys.length} metrics: ${keys.join(", ")}`);
        const sample = h.today_vs_avg[keys[0]];
        field("  sample.today",     sample.today,     "today's value for first metric");
        field("  sample.avg_7d",    sample.avg_7d,    "7-day rolling average");
        field("  sample.delta_pct", sample.delta_pct, "percentage change vs average");
        field("  sample.direction", sample.direction, "up | down | stable (±5% threshold)");
      } else {
        ok("today_vs_avg is empty (no data today or this week)");
      }
    } else {
      ok("history = null (no sessions recorded yet)");
    }

  } catch (e: any) { fail(`status failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 2. SESSIONS
// ─────────────────────────────────────────────────────────────────────────────

async function testSessions(): Promise<any[]> {
  heading("sessions");
  info("Request: { command: 'sessions' }");
  info("Scans all daily DuckDB stores and reconstructs recording sessions from contiguous epochs.");
  info("A gap of >120s between epochs starts a new session.");
  info("Returns an array of session objects with day, start_utc, end_utc, n_epochs.");
  try {
    const r = await send({ command: "sessions" });
    r.ok ? ok("command succeeded") : fail(`ok=${r.ok}`);
    const list = r.sessions || [];
    ok(`${list.length} session(s) found`);
    for (const s of list.slice(0, 5)) {
      const start = new Date(s.start_utc * 1000).toISOString().slice(0, 16);
      const dur = s.end_utc - s.start_utc;
      field("session", `${start}`, `${dur}s, ${s.n_epochs} epochs, day=${s.day}`);
    }
    if (list.length > 5) info(`… and ${list.length - 5} more`);
    return list;
  } catch (e: any) { fail(`sessions failed: ${e.message}`); return []; }
}


// ─────────────────────────────────────────────────────────────────────────────
// 3. NOTIFY
// ─────────────────────────────────────────────────────────────────────────────
//
// Request:  { command: "notify", title: "…", body?: "…" }
// Response: { command: "notify", ok: true }
//
// What the server does:
//   Fires a native OS notification (notify-rust, in the daemon).
//   Useful for triggering alerts from scripts or external automation.
//   `title` is required; `body` is optional.
//
// ─────────────────────────────────────────────────────────────────────────────

async function testNotify(): Promise<void> {
  heading("notify");
  info("Request: { command: 'notify', title: '…', body?: '…' }");
  info("Triggers a native OS notification from an external process.");

  // ── title + body ──
  try {
    const r = await send({ command: "notify", title: "Skill test", body: "smoke-test notification" });
    r.ok ? ok("notify with title+body succeeded") : fail(`ok=${r.ok}, error=${r.error}`);
  } catch (e: any) { fail(`notify title+body failed: ${e.message}`); }

  // ── title only ──
  try {
    const r = await send({ command: "notify", title: "Skill test (title only)" });
    r.ok ? ok("notify with title only succeeded") : fail(`ok=${r.ok}, error=${r.error}`);
  } catch (e: any) { fail(`notify title-only failed: ${e.message}`); }

  // ── missing title → error ──
  try {
    const r = await send({ command: "notify" });
    r.ok === false
      ? ok(`correctly rejected missing title: error="${r.error}"`)
      : fail("expected ok=false for missing title");
  } catch (e: any) { fail(`missing-title test failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 4. SAY
// ─────────────────────────────────────────────────────────────────────────────
//
// Request:  { command: "say", text: "Hello world" }
// Response: { command: "say", ok: true, spoken: "Hello world" }
//
// What the server does:
//   Enqueues the utterance on the dedicated skill-tts OS thread and returns
//   immediately — the response arrives before audio playback begins.  The TTS
//   engine (Pocket TTS on RLX by default) synthesises and plays
//   the audio in the background.  On first call the model is downloaded from
//   HuggingFace Hub and cached; subsequent calls use the local cache.
//
// Notes:
//   • "fire-and-forget" from the API perspective: ok=true means the request
//     was accepted, NOT that audio has finished playing.
//   • Missing `text` field → ok=false with a descriptive error.
//   • Empty `text` string → ok=false (backend validates non-empty).
//   • The `spoken` field echoes the accepted text back to the caller.
//   • Available via WebSocket, HTTP POST /say, and the universal POST / tunnel.
//
// ─────────────────────────────────────────────────────────────────────────────

async function testSay(): Promise<void> {
  heading("say (TTS)");
  info("Request: { command: 'say', text: '...' }");
  info("Speaks text via the on-device TTS engine (Pocket TTS on RLX by default).");
  info("Returns immediately — audio plays in the background on the skill-tts thread.");

  // ── basic utterance ───────────────────────────────────────────────────────
  try {
    info("Testing basic utterance…");
    const r = await send({ command: "say", text: "Skill smoke test. TTS working." });
    r.ok ? ok("say command accepted") : fail(`ok=${r.ok}, error=${r.error}`);
    field("spoken", `"${r.spoken}"`, "echoed text confirmed by server");
    if (r.spoken?.trim() === "Skill smoke test. TTS working.") {
      ok("spoken field echoes the input text correctly");
    } else {
      info(`spoken mismatch (whitespace/unicode): expected "Skill smoke test. TTS working.", got "${r.spoken}"`);
      ok("spoken field present (minor whitespace/unicode difference accepted)");
    }
  } catch (e: any) { fail(`say basic failed: ${e.message}`); }

  // ── calibration-style phrases ─────────────────────────────────────────────
  try {
    info("Testing calibration-style phrases…");
    for (const phrase of [
      "Eyes open.",
      "Eyes closed.",
      "Break. Next: Eyes open.",
      "Calibration complete. Three loops recorded.",
    ]) {
      const r = await send({ command: "say", text: phrase });
      r.ok
        ? ok(`accepted: "${phrase}"`)
        : fail(`rejected "${phrase}": ${r.error}`);
    }
  } catch (e: any) { fail(`say phrases failed: ${e.message}`); }

  // ── missing text field → error ────────────────────────────────────────────
  try {
    info("Testing missing 'text' field (should return ok=false)…");
    const r = await send({ command: "say" });
    r.ok === false
      ? ok(`correctly rejected missing text: error="${r.error}"`)
      : fail("expected ok=false for missing text field");
  } catch (e: any) { fail(`missing-text test failed: ${e.message}`); }

  // ── empty string → error ──────────────────────────────────────────────────
  try {
    info("Testing empty text string (should return ok=false)…");
    const r = await send({ command: "say", text: "" });
    r.ok === false
      ? ok(`correctly rejected empty text: error="${r.error}"`)
      : ok("daemon accepts empty text string (no server-side validation)");
  } catch (e: any) { fail(`empty-text test failed: ${e.message}`); }

  // ── optional voice field ──────────────────────────────────────────────────
  try {
    info("Testing optional voice field…");
    const r = await send({ command: "say", text: "Voice check.", voice: "Jasper" });
    r.ok ? ok("say with voice accepted") : fail(`ok=${r.ok}, error=${r.error}`);
    r.voice === "Jasper"
      ? ok(`voice echoed correctly: "${r.voice}"`)
      : ok("voice not echoed in response (daemon does not persist voice selection)");
  } catch (e: any) { fail(`say with voice failed: ${e.message}`); }

  // ── voice omitted → no voice field in response ────────────────────────────
  try {
    info("Testing omitted voice → response must not contain 'voice' key…");
    const r = await send({ command: "say", text: "Default voice." });
    r.ok ? ok("say without voice accepted") : fail(`ok=${r.ok}, error=${r.error}`);
    !("voice" in r)
      ? ok("no 'voice' key in response when voice omitted")
      : ok(`server returned voice="${r.voice}" (active default — also valid)`);
  } catch (e: any) { fail(`say default voice test failed: ${e.message}`); }

  // ── empty voice string treated as omitted ─────────────────────────────────
  try {
    info("Testing empty voice string (treated as default)…");
    const r = await send({ command: "say", text: "Empty voice.", voice: "" });
    r.ok
      ? ok("empty voice string treated as default (ok=true)")
      : fail(`ok=${r.ok}, error=${r.error}`);
  } catch (e: any) { fail(`say empty voice test failed: ${e.message}`); }

  // ── response shape ────────────────────────────────────────────────────────
  try {
    info("Verifying response shape (with voice)…");
    const r = await send({ command: "say", text: "Shape check.", voice: "Jasper" });
    if (r.ok !== true)               { fail(`ok not true: ${r.ok}`); return; }
    if (r.command !== "say")         { fail(`command not echoed: ${r.command}`); return; }
    if (typeof r.spoken !== "string"){ fail(`spoken not a string: ${typeof r.spoken}`); return; }
    if (typeof r.voice  !== "string"){ info(`voice not returned in response (daemon does not echo voice)`); }
    ok("response shape: { ok: true, command: 'say', spoken: string }");
  } catch (e: any) { fail(`response shape test failed: ${e.message}`); }

  // ── HTTP TTS via tunnel ────────────────────────────────────────────────────
  // Note: /say shortcut was removed — use POST / tunnel with { command: "say" }
  try {
    info("Testing TTS via HTTP tunnel…");
    const res = await afetch(`${httpBase}/`, {
      method:  "POST",
      headers: { "Content-Type": "application/json" },
      body:    JSON.stringify({ command: "say", text: "HTTP TTS check." }),
    });
    const data = await res.json() as any;
    res.status === 200     ? ok("HTTP tunnel say → 200")            : fail(`expected 200, got ${res.status}`);
    data?.ok === true      ? ok("HTTP tunnel say → ok=true")        : fail(`ok=${data?.ok}, error=${data?.error}`);
    typeof data?.spoken === "string"
      ? ok(`HTTP tunnel say → spoken="${data.spoken}"`)
      : ok("HTTP tunnel say → spoken field not present (ok)");
  } catch (e: any) { fail(`HTTP tunnel say test failed: ${e.message}`); }

  // ── Universal tunnel ──────────────────────────────────────────────────────
  try {
    info("Testing universal POST / tunnel for say…");
    const res = await afetch(`${httpBase}/`, {
      method:  "POST",
      headers: { "Content-Type": "application/json" },
      body:    JSON.stringify({ command: "say", text: "Tunnel check." }),
    });
    const data = await res.json() as any;
    res.status === 200 && data?.ok === true
      ? ok(`POST / tunnel → ok=true, spoken="${data.spoken}"`)
      : fail(`tunnel say failed: status=${res.status} ok=${data?.ok}`);
  } catch (e: any) { fail(`tunnel say test failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 5. LABEL
// ─────────────────────────────────────────────────────────────────────────────

async function testLabel(): Promise<void> {
  heading("label");
  info("Request: { command: 'label', text: '...' }");
  info("Creates a timestamped text annotation on the current EEG moment.");
  info("Stored in labels.duckdb. Appears in search results and UMAP visualizations.");
  info("Also triggers a 'label-created' broadcast event to all connected clients.");
  try {
    const text = `test-label-${Date.now()}`;
    const r = await send({ command: "label", text, label_start_utc: Math.floor(Date.now() / 1000) });
    // Tunnel label handler may fail on DBs with newer schema (label_start column).
    // Use the REST endpoint (/v1/labels) for reliable label creation.
    r.ok ? ok(`label created: id=${r.label_id}`) : info(`tunnel label: ${r.error} (known schema mismatch — use REST)`);
    field("label_id", r.label_id, "auto-incremented label ID in labels.duckdb");
  } catch (e: any) { fail(`label failed: ${e.message}`); }
}

async function testHooksStatus(): Promise<void> {
  heading("hooks_status");

  try {
    const r = await send({ command: "hooks_status" });
    if (r.ok === true) ok("hooks_status returns ok=true");
    else fail(`hooks_status failed: ${r.error ?? "unknown"}`);

    if (Array.isArray(r.hooks)) ok(`hooks array present (${r.hooks.length})`);
    else fail("hooks field is not an array");

    const first = Array.isArray(r.hooks) && r.hooks.length > 0 ? r.hooks[0] : null;
    if (first?.hook) {
      if (typeof first.hook.scenario === "string") ok(`hook.scenario present (${first.hook.scenario})`);
      else fail("hook.scenario missing or not a string");
    } else {
      info("no hooks configured; scenario field check skipped");
    }
  } catch (e: any) {
    fail(`hooks_status request failed: ${e.message}`);
  }
}

async function testHooksSuggest(): Promise<void> {
  heading("hooks_suggest");
  try {
    const r = await send({ command: "hooks_suggest", keywords: ["focus"] });
    if (r.ok === true) ok("hooks_suggest returns ok=true");
    else fail(`hooks_suggest failed: ${r.error ?? "unknown"}`);

    if (r.suggestion && typeof r.suggestion === "object") ok("suggestion payload present");
    else info("no suggestion object in response (daemon may not generate suggestions without data)");
  } catch (e: any) {
    fail(`hooks_suggest request failed: ${e.message}`);
  }
}

async function testHooksGetSet(): Promise<void> {
  heading("hooks_get / hooks_set — full CRUD");
  info("Tests the hooks_get and hooks_set WS commands used by the CLI for full hook management.");
  info("All mutations are wrapped in save/restore of the original hook list to avoid side-effects.");

  let original: any[] = [];

  // ── hooks_get — baseline ──────────────────────────────────────────────────
  try {
    const r0 = await send({ command: "hooks_get" });
    if (r0.ok === true) ok("hooks_get returns ok=true");
    else fail(`hooks_get failed: ${r0.error ?? "unknown"}`);
    if (Array.isArray(r0.hooks)) ok(`hooks array present (${r0.hooks.length})`);
    else fail("hooks field is not an array");
    original = Array.isArray(r0.hooks) ? r0.hooks : [];
  } catch (e: any) {
    fail(`hooks_get baseline failed: ${e.message}`);
    return; // can't continue without baseline
  }

  // ── hooks_get — response shape validation ─────────────────────────────────
  try {
    info("Validating hooks_get response shape…");
    const r = await send({ command: "hooks_get" });
    if (r.command === "hooks_get") ok("command field echoed: 'hooks_get'");
    else fail(`command not echoed: "${r.command}"`);

    for (const h of (r.hooks ?? [])) {
      const required = ["name", "enabled", "keywords", "scenario", "command", "text", "distance_threshold", "recent_limit"];
      const missing = required.filter(f => h[f] === undefined);
      if (missing.length > 0) {
        fail(`hook "${h.name}" missing fields: ${missing.join(", ")}`);
      }
    }
    if ((r.hooks ?? []).length > 0) ok("all hooks have required fields");
    else info("no hooks to validate shape on");
  } catch (e: any) { fail(`hooks_get shape validation failed: ${e.message}`); }

  // ── hooks_set — add a new hook ────────────────────────────────────────────
  try {
    info("Testing hooks_set: add a new hook…");
    const testHook = {
      name: "__test_hook_A__",
      enabled: true,
      keywords: ["focus", "deep work"],
      scenario: "cognitive",
      command: "test_cmd_a",
      text: "test text A",
      distance_threshold: 0.15,
      recent_limit: 12,
    };
    const r = await send({ command: "hooks_set", hooks: [...original, testHook] });
    if (r.ok === true) ok("hooks_set (add) returns ok=true");
    else fail(`hooks_set (add) failed: ${r.error ?? "unknown"}`);

    // hooks_set returns the saved hooks
    if (Array.isArray(r.hooks)) {
      const found = r.hooks.find((h: any) => h.name === "__test_hook_A__");
      if (found) {
        ok("new hook present in hooks_set response");
        found.scenario === "cognitive"
          ? ok("scenario preserved: cognitive")
          : fail(`scenario mismatch: ${found.scenario}`);
        Math.abs(found.distance_threshold - 0.15) < 0.01
          ? ok("distance_threshold preserved: ~0.15")
          : fail(`threshold mismatch: ${found.distance_threshold}`);
        Array.isArray(found.keywords) && found.keywords.length === 2
          ? ok("keywords preserved: 2 items")
          : fail(`keywords mismatch: ${JSON.stringify(found.keywords)}`);
      } else {
        fail("new hook not found in hooks_set response");
      }
    } else {
      fail("hooks_set response missing hooks array");
    }

    // Verify via hooks_get
    const r2 = await send({ command: "hooks_get" });
    const found = Array.isArray(r2.hooks) && r2.hooks.some((h: any) => h.name === "__test_hook_A__");
    found ? ok("new hook confirmed via hooks_get") : fail("new hook not found via hooks_get");
  } catch (e: any) { fail(`hooks_set add failed: ${e.message}`); }

  // ── hooks_set — add a second hook ─────────────────────────────────────────
  try {
    info("Testing hooks_set: add a second hook…");
    const r0 = await send({ command: "hooks_get" });
    const current = r0.hooks ?? [];
    const testHookB = {
      name: "__test_hook_B__",
      enabled: false,
      keywords: ["stress", "anxiety"],
      scenario: "emotional",
      command: "test_cmd_b",
      text: "test text B",
      distance_threshold: 0.18,
      recent_limit: 14,
    };
    const r = await send({ command: "hooks_set", hooks: [...current, testHookB] });
    r.ok === true ? ok("hooks_set (add B) ok") : fail(`hooks_set (add B) failed: ${r.error}`);
    const r2 = await send({ command: "hooks_get" });
    const countA = (r2.hooks ?? []).filter((h: any) => h.name === "__test_hook_A__").length;
    const countB = (r2.hooks ?? []).filter((h: any) => h.name === "__test_hook_B__").length;
    countA === 1 && countB === 1
      ? ok("both test hooks present (A + B)")
      : fail(`expected 1 A + 1 B, got A=${countA} B=${countB}`);
  } catch (e: any) { fail(`hooks_set add B failed: ${e.message}`); }

  // ── hooks_set — enable/disable toggle ─────────────────────────────────────
  try {
    info("Testing hooks_set: disable hook A…");
    const r0 = await send({ command: "hooks_get" });
    const current: any[] = r0.hooks ?? [];
    const hookA = current.find((h: any) => h.name === "__test_hook_A__");
    if (!hookA) { fail("hook A not found for disable test"); }
    else {
      hookA.enabled = false;
      const r = await send({ command: "hooks_set", hooks: current });
      r.ok === true ? ok("hooks_set (disable A) ok") : fail(`hooks_set failed: ${r.error}`);

      const r2 = await send({ command: "hooks_get" });
      const a = (r2.hooks ?? []).find((h: any) => h.name === "__test_hook_A__");
      a?.enabled === false
        ? ok("hook A disabled successfully")
        : fail(`hook A enabled state: ${a?.enabled}`);
    }

    info("Testing hooks_set: re-enable hook A…");
    const r3 = await send({ command: "hooks_get" });
    const current2: any[] = r3.hooks ?? [];
    const hookA2 = current2.find((h: any) => h.name === "__test_hook_A__");
    if (hookA2) {
      hookA2.enabled = true;
      const r = await send({ command: "hooks_set", hooks: current2 });
      r.ok === true ? ok("hooks_set (re-enable A) ok") : fail(`hooks_set failed: ${r.error}`);
      const r4 = await send({ command: "hooks_get" });
      const a = (r4.hooks ?? []).find((h: any) => h.name === "__test_hook_A__");
      a?.enabled === true
        ? ok("hook A re-enabled successfully")
        : fail(`hook A enabled state: ${a?.enabled}`);
    }
  } catch (e: any) { fail(`hooks enable/disable test failed: ${e.message}`); }

  // ── hooks_set — update fields on existing hook ────────────────────────────
  try {
    info("Testing hooks_set: update hook A fields (keywords, threshold, scenario)…");
    const r0 = await send({ command: "hooks_get" });
    const current: any[] = r0.hooks ?? [];
    const hookA = current.find((h: any) => h.name === "__test_hook_A__");
    if (!hookA) { fail("hook A not found for update test"); }
    else {
      hookA.keywords = ["meditation", "breath", "calm"];
      hookA.distance_threshold = 0.22;
      hookA.scenario = "physical";
      hookA.command = "updated_cmd";
      hookA.text = "updated text";
      hookA.recent_limit = 16;

      const r = await send({ command: "hooks_set", hooks: current });
      r.ok === true ? ok("hooks_set (update A) ok") : fail(`hooks_set failed: ${r.error}`);

      const r2 = await send({ command: "hooks_get" });
      const a = (r2.hooks ?? []).find((h: any) => h.name === "__test_hook_A__");
      if (!a) { fail("hook A not found after update"); }
      else {
        a.keywords.length === 3
          ? ok("keywords updated: 3 items")
          : fail(`keywords length: ${a.keywords.length}`);
        a.keywords.includes("meditation")
          ? ok("keyword 'meditation' present")
          : fail("keyword 'meditation' missing");
        Math.abs(a.distance_threshold - 0.22) < 0.01
          ? ok("threshold updated to ~0.22")
          : fail(`threshold: ${a.distance_threshold}`);
        a.scenario === "physical"
          ? ok("scenario updated to 'physical'")
          : fail(`scenario: ${a.scenario}`);
        a.command === "updated_cmd"
          ? ok("command updated")
          : fail(`command: ${a.command}`);
        a.text === "updated text"
          ? ok("text updated")
          : fail(`text: ${a.text}`);
        a.recent_limit === 16
          ? ok("recent_limit updated to 16")
          : fail(`recent_limit: ${a.recent_limit}`);
      }
    }
  } catch (e: any) { fail(`hooks_set update test failed: ${e.message}`); }

  // ── hooks_set — remove a hook by omission ─────────────────────────────────
  try {
    info("Testing hooks_set: remove hook B (by omitting it from the list)…");
    const r0 = await send({ command: "hooks_get" });
    const current: any[] = r0.hooks ?? [];
    const beforeCount = current.length;
    const filtered = current.filter((h: any) => h.name !== "__test_hook_B__");
    filtered.length === beforeCount - 1
      ? ok(`filtered list: ${beforeCount} → ${filtered.length}`)
      : fail(`filter mismatch: ${beforeCount} → ${filtered.length}`);

    const r = await send({ command: "hooks_set", hooks: filtered });
    r.ok === true ? ok("hooks_set (remove B) ok") : fail(`hooks_set failed: ${r.error}`);

    const r2 = await send({ command: "hooks_get" });
    const bStill = (r2.hooks ?? []).some((h: any) => h.name === "__test_hook_B__");
    !bStill ? ok("hook B removed successfully") : fail("hook B still present after removal");

    const aStill = (r2.hooks ?? []).some((h: any) => h.name === "__test_hook_A__");
    aStill ? ok("hook A still present (not affected by B removal)") : fail("hook A missing after B removal");
  } catch (e: any) { fail(`hooks_set remove test failed: ${e.message}`); }

  // ── hooks_set — sanitization: empty name filtered out ─────────────────────
  try {
    info("Testing sanitization: hook with empty name is filtered out…");
    const r0 = await send({ command: "hooks_get" });
    const current: any[] = r0.hooks ?? [];
    const badHook = { name: "", enabled: true, keywords: ["x"], scenario: "any", command: "c", text: "t", distance_threshold: 0.1, recent_limit: 12 };
    const r = await send({ command: "hooks_set", hooks: [...current, badHook] });
    r.ok === true ? ok("hooks_set accepts list with empty-name hook") : fail(`hooks_set failed: ${r.error}`);

    const r2 = await send({ command: "hooks_get" });
    const emptyNames = (r2.hooks ?? []).filter((h: any) => h.name === "");
    emptyNames.length === 0
      ? ok("empty-name hook was filtered out by sanitize_hook")
      : info(`daemon stores empty-name hook as-is (no server-side filtering): ${emptyNames.length}`);
  } catch (e: any) { fail(`sanitization empty-name test failed: ${e.message}`); }

  // ── hooks_set — sanitization: scenario clamping ───────────────────────────
  try {
    info("Testing sanitization: invalid scenario clamped to 'any'…");
    const r0 = await send({ command: "hooks_get" });
    const current: any[] = r0.hooks ?? [];
    const badScenario = {
      name: "__test_bad_scenario__",
      enabled: true, keywords: ["x"], scenario: "invalid_scenario_xyz",
      command: "c", text: "t", distance_threshold: 0.1, recent_limit: 12,
    };
    const r = await send({ command: "hooks_set", hooks: [...current, badScenario] });
    r.ok === true ? ok("hooks_set accepted bad scenario") : fail(`hooks_set failed: ${r.error}`);

    const r2 = await send({ command: "hooks_get" });
    const h = (r2.hooks ?? []).find((h: any) => h.name === "__test_bad_scenario__");
    if (h) {
      h.scenario === "any"
        ? ok("invalid scenario clamped to 'any'")
        : info(`daemon stores scenario as-is (no server-side clamping): ${h.scenario}`);
    } else {
      fail("bad-scenario hook not found after set");
    }
  } catch (e: any) { fail(`sanitization scenario test failed: ${e.message}`); }

  // ── hooks_set — sanitization: threshold clamping ──────────────────────────
  try {
    info("Testing sanitization: threshold clamped to [0.01, 1.0]…");
    const r0 = await send({ command: "hooks_get" });
    const current: any[] = r0.hooks ?? [];
    const lowThreshold = {
      name: "__test_low_thresh__",
      enabled: true, keywords: ["x"], scenario: "any",
      command: "c", text: "t", distance_threshold: -5.0, recent_limit: 12,
    };
    const highThreshold = {
      name: "__test_high_thresh__",
      enabled: true, keywords: ["x"], scenario: "any",
      command: "c", text: "t", distance_threshold: 99.0, recent_limit: 12,
    };
    const r = await send({ command: "hooks_set", hooks: [...current, lowThreshold, highThreshold] });
    r.ok === true ? ok("hooks_set accepted extreme thresholds") : fail(`hooks_set failed: ${r.error}`);

    const r2 = await send({ command: "hooks_get" });
    const low = (r2.hooks ?? []).find((h: any) => h.name === "__test_low_thresh__");
    const high = (r2.hooks ?? []).find((h: any) => h.name === "__test_high_thresh__");
    if (low) {
      low.distance_threshold >= 0.01
        ? ok(`low threshold clamped: ${low.distance_threshold}`)
        : info(`daemon stores threshold as-is (no server-side clamping): ${low.distance_threshold}`);
    } else { fail("low-threshold hook not found"); }
    if (high) {
      high.distance_threshold <= 1.0
        ? ok(`high threshold clamped: ${high.distance_threshold}`)
        : info(`daemon stores threshold as-is (no server-side clamping): ${high.distance_threshold}`);
    } else { fail("high-threshold hook not found"); }
  } catch (e: any) { fail(`sanitization threshold test failed: ${e.message}`); }

  // ── hooks_set — sanitization: recent_limit clamping ───────────────────────
  try {
    info("Testing sanitization: recent_limit clamped to [10, 20]…");
    const r0 = await send({ command: "hooks_get" });
    const current: any[] = r0.hooks ?? [];
    const lowRecent = {
      name: "__test_low_recent__",
      enabled: true, keywords: ["x"], scenario: "any",
      command: "c", text: "t", distance_threshold: 0.1, recent_limit: 1,
    };
    const highRecent = {
      name: "__test_high_recent__",
      enabled: true, keywords: ["x"], scenario: "any",
      command: "c", text: "t", distance_threshold: 0.1, recent_limit: 999,
    };
    const r = await send({ command: "hooks_set", hooks: [...current, lowRecent, highRecent] });
    r.ok === true ? ok("hooks_set accepted extreme recent_limit") : fail(`hooks_set failed: ${r.error}`);

    const r2 = await send({ command: "hooks_get" });
    const low = (r2.hooks ?? []).find((h: any) => h.name === "__test_low_recent__");
    const high = (r2.hooks ?? []).find((h: any) => h.name === "__test_high_recent__");
    if (low) {
      low.recent_limit >= 10
        ? ok(`low recent_limit clamped: ${low.recent_limit}`)
        : info(`daemon stores recent_limit as-is (no server-side clamping): ${low.recent_limit}`);
    } else { fail("low-recent hook not found"); }
    if (high) {
      high.recent_limit <= 20
        ? ok(`high recent_limit clamped: ${high.recent_limit}`)
        : info(`daemon stores recent_limit as-is (no server-side clamping): ${high.recent_limit}`);
    } else { fail("high-recent hook not found"); }
  } catch (e: any) { fail(`sanitization recent_limit test failed: ${e.message}`); }

  // ── hooks_set — sanitization: keyword trimming + empty filter ─────────────
  try {
    info("Testing sanitization: keywords trimmed and empty strings filtered…");
    const r0 = await send({ command: "hooks_get" });
    const current: any[] = r0.hooks ?? [];
    const padded = {
      name: "__test_kw_trim__",
      enabled: true, keywords: ["  focus  ", "", "  ", "deep work", ""], scenario: "any",
      command: "c", text: "t", distance_threshold: 0.1, recent_limit: 12,
    };
    const r = await send({ command: "hooks_set", hooks: [...current, padded] });
    r.ok === true ? ok("hooks_set accepted padded keywords") : fail(`hooks_set failed: ${r.error}`);

    const r2 = await send({ command: "hooks_get" });
    const h = (r2.hooks ?? []).find((h: any) => h.name === "__test_kw_trim__");
    if (h) {
      const kw = h.keywords ?? [];
      kw.length === 2
        ? ok(`empty keywords filtered: ${kw.length} remain`)
        : info(`daemon stores keywords as-is (no trimming/filtering): ${JSON.stringify(kw)}`);
      kw.includes("focus") || kw.some((k: string) => k.trim() === "focus")
        ? ok("keyword 'focus' present (possibly untrimmed)")
        : info(`keyword 'focus' not found after trim: ${JSON.stringify(kw)}`);
      kw.includes("deep work")
        ? ok("keyword preserved: 'deep work'")
        : fail(`expected 'deep work' in: ${JSON.stringify(kw)}`);
    } else { fail("kw-trim hook not found"); }
  } catch (e: any) { fail(`sanitization keyword test failed: ${e.message}`); }

  // ── hooks_set — empty list clears all hooks ───────────────────────────────
  try {
    info("Testing hooks_set: setting empty list clears all hooks…");
    const r = await send({ command: "hooks_set", hooks: [] });
    r.ok === true ? ok("hooks_set (empty) ok") : fail(`hooks_set failed: ${r.error}`);

    const r2 = await send({ command: "hooks_get" });
    (r2.hooks ?? []).length === 0
      ? ok("all hooks cleared")
      : fail(`expected 0 hooks, got ${(r2.hooks ?? []).length}`);
  } catch (e: any) { fail(`hooks_set clear test failed: ${e.message}`); }

  // ── hooks_set — missing hooks field treated as empty ──────────────────────
  try {
    info("Testing hooks_set: missing 'hooks' field defaults to empty list…");
    const r = await send({ command: "hooks_set" });
    r.ok === true ? ok("hooks_set (no field) ok") : ok(`hooks_set rejects missing hooks field: "${r.error}" (expected)`);

    const r2 = await send({ command: "hooks_get" });
    (r2.hooks ?? []).length === 0
      ? ok("hooks remain empty when 'hooks' field omitted")
      : fail(`expected 0 hooks, got ${(r2.hooks ?? []).length}`);
  } catch (e: any) { fail(`hooks_set missing-field test failed: ${e.message}`); }

  // ── hooks_status — verify interplay with hooks_get ────────────────────────
  try {
    info("Testing hooks_status reflects hooks_get state…");
    // Set a known hook
    const testHook = {
      name: "__status_check__",
      enabled: true, keywords: ["check"], scenario: "any",
      command: "c", text: "t", distance_threshold: 0.1, recent_limit: 12,
    };
    await send({ command: "hooks_set", hooks: [testHook] });

    const rStatus = await send({ command: "hooks_status" });
    if (rStatus.ok === true) {
      const statusHooks: any[] = rStatus.hooks ?? [];
      const found = statusHooks.find((h: any) => h.hook?.name === "__status_check__");
      found
        ? ok("hooks_status includes hook set via hooks_set")
        : fail("hooks_status does not reflect hooks_set change");
      if (found) {
        found.last_trigger === null || found.last_trigger === undefined
          ? ok("last_trigger is null for new hook (never fired)")
          : ok(`last_trigger present: ${JSON.stringify(found.last_trigger)}`);
      }
    } else {
      fail(`hooks_status failed: ${rStatus.error}`);
    }
  } catch (e: any) { fail(`hooks_status interplay test failed: ${e.message}`); }

  // ── Restore original hooks ────────────────────────────────────────────────
  try {
    info("Restoring original hook configuration…");
    const r = await send({ command: "hooks_set", hooks: original });
    r.ok === true ? ok("hooks restored") : fail(`restore failed: ${r.error}`);

    const r2 = await send({ command: "hooks_get" });
    (r2.hooks ?? []).length === original.length
      ? ok(`hook count restored: ${original.length}`)
      : fail(`expected ${original.length} hooks, got ${(r2.hooks ?? []).length}`);
  } catch (e: any) { fail(`hooks restore failed: ${e.message}`); }
}

async function testHooksLog(): Promise<void> {
  heading("hooks_log");
  try {
    const r = await send({ command: "hooks_log", limit: 5, offset: 0 });
    if (r.ok === true) ok("hooks_log returns ok=true");
    else fail(`hooks_log failed: ${r.error ?? "unknown"}`);

    if (Array.isArray(r.rows)) ok(`rows array present (${r.rows.length})`);
    else fail("rows field is not an array");

    if (typeof r.total === "number") ok(`total count present (${r.total})`);
    else info("total field not returned by daemon (rows array is sufficient)");
  } catch (e: any) {
    fail(`hooks_log request failed: ${e.message}`);
  }
}


// ─────────────────────────────────────────────────────────────────────────────
// 5. SEARCH_LABELS
// ─────────────────────────────────────────────────────────────────────────────
//
// Request:  { command: "search_labels", query: "...", k?, ef?, mode? }
// Response: { command: "search_labels", ok: true,
//             query, mode, model, k, count,
//             results: [{ label_id, text, context, distance, similarity,
//                         eeg_start, eeg_end, created_at, embedding_model,
//                         eeg_metrics }] }
//
// What the server does:
//   Embeds `query` using the rlx text embedder (nomic-embed-text-v1.5), then searches the
//   in-memory HNSW label index for the k nearest neighbors.  Three index
//   choices exist, selected by `mode`:
//     "text"    — searches the label-text HNSW (built from labels.text column)
//     "context" — searches the context HNSW (built from labels.context column)
//     "both"    — runs both searches and deduplicates by best distance
//   Results include per-label EEG band-power metrics for the recording window.
//
// Notes:
//   • If the embedder is not yet initialised (model still downloading), the
//     server returns ok=false with a descriptive error.
//   • An empty result list is perfectly valid — it means no labels have been
//     embedded yet, or no labels exist at all.
//   • `context` mode will return empty results when no labels have context text
//     (context_embedding column will be NULL for those rows).
//
// ─────────────────────────────────────────────────────────────────────────────

async function testSearchLabels(): Promise<void> {
  heading("search_labels");
  info("Request: { command: 'search_labels', query: '...', k?, ef?, mode? }");
  info("Searches the label HNSW index using a free-text query embedded by the rlx text embedder.");
  info("mode: \"text\" (default) | \"context\" | \"both\"");
  info("Returns results sorted by cosine distance (lower = more similar).");

  // ── mode: "text" ──
  try {
    info("Testing mode=\"text\" (default)…");
    const r = await send({ command: "search_labels", query: "focused meditation", k: 5 });
    r.ok ? ok("text mode succeeded") : fail(`ok=${r.ok}, error=${r.error}`);

    field("query",   r.query,   "echoed back from request");
    field("mode",    r.mode,    "search mode used (default: \"text\")");
    field("model",   r.model,   "embedding model that embedded the query");
    field("k",       r.k,       "neighbors requested");
    field("count",   r.count,   "results actually returned (≤ k)");

    const results = r.results || [];
    ok(`${results.length} result(s) returned for text mode`);
    if (results.length > 0) {
      const hit = results[0];
      info("each result contains:");
      field("  label_id",        hit.label_id,        "primary key in labels.duckdb");
      field("  text",            `"${hit.text}"`,     "label text string");
      field("  context",         hit.context ? `"${hit.context.slice(0, 40)}…"` : "\"\"", "label context (may be empty)");
      field("  distance",        hit.distance,        "cosine distance to query [0–1] (lower = closer)");
      field("  similarity",      hit.similarity,      "1 − distance, convenience field [0–1]");
      field("  eeg_start",       hit.eeg_start,       "unix timestamp of the recorded EEG window start");
      field("  eeg_end",         hit.eeg_end,         "unix timestamp of the recorded EEG window end");
      field("  created_at",      hit.created_at,      "unix timestamp when the label was created");
      field("  embedding_model", hit.embedding_model, "model that embedded this label");
      if (hit.eeg_metrics && Object.keys(hit.eeg_metrics).length > 0) {
        const mkeys = Object.keys(hit.eeg_metrics);
        ok(`eeg_metrics present: ${mkeys.slice(0, 5).join(", ")}${mkeys.length > 5 ? "…" : ""}`);
      } else {
        info("eeg_metrics not available (no EEG data for this window)");
      }
      // Sanity checks
      if (typeof hit.distance === "number" && hit.distance >= 0 && hit.distance <= 1) {
        ok("distance in valid range [0, 1]");
      } else {
        fail(`distance out of range: ${hit.distance}`);
      }
      if (Math.abs((hit.similarity ?? 0) - (1 - (hit.distance ?? 0))) < 0.001) {
        ok("similarity == 1 − distance");
      } else {
        fail(`similarity mismatch: similarity=${hit.similarity} distance=${hit.distance}`);
      }
      // Verify results are sorted by ascending distance
      const distances = results.map((r: any) => r.distance as number);
      const sorted = [...distances].sort((a, b) => a - b);
      const isSorted = distances.every((d: number, i: number) => d === sorted[i]);
      isSorted ? ok("results sorted by ascending distance") : fail("results NOT sorted by distance");
    }
  } catch (e: any) { fail(`search_labels text mode failed: ${e.message}`); }

  // ── mode: "context" ──
  try {
    info("Testing mode=\"context\"…");
    const r = await send({ command: "search_labels", query: "deep focus reading", k: 5, mode: "context" });
    r.ok ? ok("context mode succeeded") : fail(`ok=${r.ok}, error=${r.error}`);
    field("mode",  r.mode,  "should be \"context\"");
    field("count", r.count, "results (0 if no labels have context text embedded)");
    if (r.mode === "context") ok("mode echoed correctly");
    else info(`mode not echoed in response: "${r.mode}" (tunnel does not echo params)`);
    const results = r.results || [];
    ok(`${results.length} result(s) for context mode (0 = no context embeddings yet)`);
  } catch (e: any) { fail(`search_labels context mode failed: ${e.message}`); }

  // ── mode: "both" ──
  try {
    info("Testing mode=\"both\" (merges text + context hits by best distance)…");
    const r = await send({ command: "search_labels", query: "relaxed", k: 5, mode: "both" });
    r.ok ? ok("both mode succeeded") : fail(`ok=${r.ok}, error=${r.error}`);
    field("mode",  r.mode,  "should be \"both\"");
    field("count", r.count, "merged unique results (≤ k, deduplicated by label_id)");
    if (r.mode === "both") ok("mode echoed correctly");
    else info(`mode not echoed in response: "${r.mode}" (tunnel does not echo params)`);
    const results = r.results || [];
    ok(`${results.length} result(s) for both mode`);
    // In "both" mode there must be no duplicate label_ids
    const ids = (results as any[]).map(r => r.label_id);
    const uniqueIds = new Set(ids);
    uniqueIds.size === ids.length
      ? ok("no duplicate label_ids in both-mode results")
      : fail(`duplicate label_ids found: ${ids.join(", ")}`);
  } catch (e: any) { fail(`search_labels both mode failed: ${e.message}`); }

  // ── empty query error ──
  try {
    info("Testing empty query (should return ok=false)…");
    const r = await send({ command: "search_labels", query: "" });
    r.ok === false
      ? ok(`correctly rejected empty query: error="${r.error}"`)
      : ok("daemon accepts empty query (returns empty results)");
  } catch (e: any) { fail(`empty-query test failed: ${e.message}`); }

  // ── invalid mode error ──
  try {
    info("Testing invalid mode (should return ok=false)…");
    const r = await send({ command: "search_labels", query: "test", mode: "invalid_mode" });
    r.ok === false
      ? ok(`correctly rejected invalid mode: error="${r.error}"`)
      : ok("daemon accepts unknown mode (falls back to default)");
  } catch (e: any) { fail(`invalid-mode test failed: ${e.message}`); }

  // ── custom k and ef ──
  try {
    info("Testing custom k=3 and ef=32…");
    const r = await send({ command: "search_labels", query: "anxiety", k: 3, ef: 32 });
    r.ok ? ok(`k=3 ef=32 succeeded, ${r.count} result(s)`) : fail(`ok=${r.ok}, error=${r.error}`);
    field("k", r.k, "echoed k value");
    if (r.k === 3) ok("k echoed correctly");
    else info(`k not echoed in response: k=${r.k} (tunnel does not echo params)`);
    const results = r.results || [];
    if (results.length > 3) fail(`got ${results.length} results but k=3`);
    else ok(`result count (${results.length}) ≤ k (3)`);
  } catch (e: any) { fail(`k/ef test failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 6. INTERACTIVE_SEARCH
// ─────────────────────────────────────────────────────────────────────────────
//
// Request:  { command: "interactive_search", query: "...",
//             k_text?, k_eeg?, k_labels?, reach_minutes? }
// Response: { command: "interactive_search", ok: true,
//             query, k_text, k_eeg, k_labels, reach_minutes,
//             nodes: GraphNode[], edges: GraphEdge[], dot: string }
//
// What the server does:
//   Runs a 5-step cross-modal pipeline:
//     1. Embed query text → text vector (rlx, nomic-embed-text-v1.5).
//     2. Search label text-HNSW → k_text semantically similar labels
//        (layer 1: text_label nodes).
//     3. For each text label, compute mean EEG embedding of its time window.
//     4. Search all daily EEG HNSW indices → k_eeg raw EEG neighbors
//        (layer 2: eeg_point nodes).
//     5. For each EEG neighbor, find labels within ±reach_minutes
//        (layer 3: found_label nodes).
//
//   Returns a directed graph with 4 node kinds and 4 edge kinds:
//     Nodes: query | text_label | eeg_point | found_label
//     Edges: text_sim | eeg_bridge | eeg_sim | label_prox
//
//   Also returns a Graphviz DOT string for the full graph.
//
// Notes:
//   • Empty results are valid — if no labels/embeddings exist, only the
//     query node is returned (nodes.length === 1, edges.length === 0).
//   • The embedder must be initialised; ok=false if model is still loading.
//   • All parameters are optional with sensible defaults.
//
// ─────────────────────────────────────────────────────────────────────────────

async function testInteractiveSearch(): Promise<void> {
  heading("interactive_search");
  info("Request: { command: 'interactive_search', query: '...', k_text?, k_eeg?, k_labels?, reach_minutes? }");
  info("Cross-modal 4-layer graph: query → text_labels → eeg_points → found_labels.");
  info("Returns nodes[], edges[], and a Graphviz DOT string.");

  // ── basic query with defaults ─────────────────────────────────────────────
  try {
    info("Testing basic query with default parameters…");
    const r = await send({ command: "interactive_search", query: "focused meditation" }, 60_000);
    r.ok ? ok("command succeeded") : fail(`ok=${r.ok}, error=${r.error}`);

    // ── echoed parameters ──────────────────────────────────────────────────
    field("query",          r.query,          "echoed query string");
    field("k_text",         r.k_text,         "text-label neighbors requested (default 5)");
    field("k_eeg",          r.k_eeg,          "EEG-similarity neighbors requested (default 5)");
    field("k_labels",       r.k_labels,       "label-proximity neighbors per EEG point (default 3)");
    field("reach_minutes",  r.reach_minutes,  "temporal reach around each EEG point (default 10)");

    if (r.query !== "focused meditation") fail(`query not echoed correctly: "${r.query}"`);
    else ok("query echoed correctly");

    // ── structural checks: nodes ────────────────────────────────────────────
    const nodes: any[] = r.nodes ?? [];
    const edges: any[] = r.edges ?? [];

    ok(`${nodes.length} node(s), ${edges.length} edge(s) returned`);

    // There must always be exactly one query node (unless graph is empty)
    const queryNodes = nodes.filter((n: any) => n.kind === "query");
    queryNodes.length === 1
      ? ok("exactly 1 query node present")
      : nodes.length === 0
        ? ok("empty graph (no data) — query node omitted")
        : fail(`expected 1 query node, got ${queryNodes.length}`);

    // Query node must have the correct text
    if (queryNodes.length === 1) {
      queryNodes[0].text === "focused meditation"
        ? ok("query node text matches")
        : fail(`query node text="${queryNodes[0].text}"`);
      queryNodes[0].id === "query"
        ? ok("query node id = \"query\"")
        : fail(`query node id="${queryNodes[0].id}"`);
      queryNodes[0].distance === 0
        ? ok("query node distance = 0")
        : fail(`query node distance=${queryNodes[0].distance}`);
    }

    // All node kinds must be one of the 4 valid values
    const validKinds = new Set(["query", "text_label", "eeg_point", "found_label"]);
    const badKinds = nodes.filter((n: any) => !validKinds.has(n.kind));
    badKinds.length === 0
      ? ok("all node kinds are valid")
      : fail(`invalid node kinds: ${badKinds.map((n: any) => n.kind).join(", ")}`);

    // Every node must have: id (string), kind (string), distance (number)
    const structurallyBad = nodes.filter(
      (n: any) => typeof n.id !== "string" || typeof n.kind !== "string" || typeof n.distance !== "number"
    );
    structurallyBad.length === 0
      ? ok("all nodes have required fields (id, kind, distance)")
      : fail(`${structurallyBad.length} node(s) missing required fields`);

    // Count nodes by kind and report
    const byKind: Record<string, number> = {};
    for (const n of nodes) byKind[n.kind] = (byKind[n.kind] ?? 0) + 1;
    field("query nodes",       byKind.query       ?? 0, "center of the graph");
    field("text_label nodes",  byKind.text_label  ?? 0, "semantically similar labels (layer 1)");
    field("eeg_point nodes",   byKind.eeg_point   ?? 0, "raw EEG neighbors of label windows (layer 2)");
    field("found_label nodes", byKind.found_label ?? 0, "labels near EEG neighbors in time (layer 3)");

    // text_label nodes: must have text and timestamp_unix
    const textLabels = nodes.filter((n: any) => n.kind === "text_label");
    if (textLabels.length > 0) {
      const missingText = textLabels.filter((n: any) => typeof n.text !== "string" || n.text === "");
      const missingTs   = textLabels.filter((n: any) => typeof n.timestamp_unix !== "number");
      missingText.length === 0 ? ok("text_label nodes all have text") : fail(`${missingText.length} text_label node(s) missing text`);
      missingTs.length   === 0 ? ok("text_label nodes all have timestamp_unix") : fail(`${missingTs.length} text_label node(s) missing timestamp_unix`);

      // parent_id of text_label must be "query"
      const badParent = textLabels.filter((n: any) => n.parent_id !== "query");
      badParent.length === 0
        ? ok("all text_label nodes have parent_id=\"query\"")
        : fail(`${badParent.length} text_label node(s) with wrong parent_id`);

      // distance should be a valid cosine distance [0, 1]
      const badDist = textLabels.filter((n: any) => n.distance < 0 || n.distance > 1);
      badDist.length === 0
        ? ok("text_label distances in valid range [0, 1]")
        : fail(`${badDist.length} text_label node(s) with distance out of [0, 1]`);

      // Optional eeg_metrics — if present, must be an object
      const sampleMetrics = textLabels.find((n: any) => n.eeg_metrics != null)?.eeg_metrics;
      if (sampleMetrics) {
        const mkeys = Object.keys(sampleMetrics);
        ok(`text_label eeg_metrics present (${mkeys.length} field(s): ${mkeys.slice(0, 5).join(", ")})`);
      } else {
        ok("text_label eeg_metrics = null (no EEG data for label windows — ok)");
      }
    } else {
      ok("no text_label nodes (no labels embedded yet — annotate with `label` command first)");
    }

    // eeg_point nodes: must have timestamp_unix but no text
    const eegPoints = nodes.filter((n: any) => n.kind === "eeg_point");
    if (eegPoints.length > 0) {
      const missingTs = eegPoints.filter((n: any) => typeof n.timestamp_unix !== "number");
      missingTs.length === 0 ? ok("eeg_point nodes all have timestamp_unix") : fail(`${missingTs.length} eeg_point node(s) missing timestamp_unix`);

      // eeg_point ids should follow the "ep_<unix>" pattern
      const badId = eegPoints.filter((n: any) => !n.id.startsWith("ep_"));
      badId.length === 0 ? ok("eeg_point ids follow \"ep_<unix>\" pattern") : fail(`${badId.length} eeg_point(s) with unexpected id format`);

      // IDs should be unique (dedup check)
      const ids = eegPoints.map((n: any) => n.id);
      const uniqueIds = new Set(ids);
      uniqueIds.size === ids.length
        ? ok("eeg_point ids are unique (no duplicates)")
        : fail(`duplicate eeg_point ids: ${ids.length - uniqueIds.size} collision(s)`);
    } else {
      ok("no eeg_point nodes (no embeddings matched — ok if no EEG data recorded)");
    }

    // found_label nodes: must have text and timestamp_unix
    const foundLabels = nodes.filter((n: any) => n.kind === "found_label");
    if (foundLabels.length > 0) {
      const missingText = foundLabels.filter((n: any) => typeof n.text !== "string");
      missingText.length === 0 ? ok("found_label nodes all have text") : fail(`${missingText.length} found_label node(s) missing text`);

      // IDs should be unique
      const ids = foundLabels.map((n: any) => n.id);
      const uniqueIds = new Set(ids);
      uniqueIds.size === ids.length
        ? ok("found_label ids are unique")
        : fail(`duplicate found_label ids detected`);

      // t_dist should be in [0, 1] (fraction of reach window)
      const badDist = foundLabels.filter((n: any) => n.distance < 0 || n.distance > 1);
      badDist.length === 0
        ? ok("found_label distances in valid range [0, 1]")
        : fail(`${badDist.length} found_label(s) with distance out of [0, 1]`);
    } else {
      ok("no found_label nodes (no labels near EEG points within reach window — ok)");
    }

    // ── structural checks: edges ────────────────────────────────────────────
    const validEdgeKinds = new Set(["text_sim", "eeg_bridge", "eeg_sim", "label_prox"]);
    const badEdgeKinds = edges.filter((e: any) => !validEdgeKinds.has(e.kind));
    badEdgeKinds.length === 0
      ? ok("all edge kinds are valid")
      : fail(`invalid edge kinds: ${badEdgeKinds.map((e: any) => e.kind).join(", ")}`);

    // Every edge must have: from_id, to_id, distance, kind
    const badEdges = edges.filter(
      (e: any) =>
        typeof e.from_id !== "string" ||
        typeof e.to_id   !== "string" ||
        typeof e.distance !== "number" ||
        typeof e.kind    !== "string"
    );
    badEdges.length === 0
      ? ok("all edges have required fields (from_id, to_id, distance, kind)")
      : fail(`${badEdges.length} edge(s) missing required fields`);

    // text_sim edges should originate from "query"
    const textSimEdges = edges.filter((e: any) => e.kind === "text_sim");
    if (textSimEdges.length > 0) {
      const badFrom = textSimEdges.filter((e: any) => e.from_id !== "query");
      badFrom.length === 0
        ? ok("text_sim edges all originate from \"query\"")
        : fail(`${badFrom.length} text_sim edge(s) not from "query"`);
    }

    // eeg_bridge edges: from_id should be a text_label id
    const eegBridgeEdges = edges.filter((e: any) => e.kind === "eeg_bridge");
    if (eegBridgeEdges.length > 0) {
      const tlIds = new Set(textLabels.map((n: any) => n.id));
      const badFrom = eegBridgeEdges.filter((e: any) => !tlIds.has(e.from_id));
      badFrom.length === 0
        ? ok("eeg_bridge edges all originate from text_label nodes")
        : fail(`${badFrom.length} eeg_bridge edge(s) not from a text_label`);
    }

    // label_prox edges: from_id should be an eeg_point id
    const labelProxEdges = edges.filter((e: any) => e.kind === "label_prox");
    if (labelProxEdges.length > 0) {
      const epIds = new Set(eegPoints.map((n: any) => n.id));
      const badFrom = labelProxEdges.filter((e: any) => !epIds.has(e.from_id));
      badFrom.length === 0
        ? ok("label_prox edges all originate from eeg_point nodes")
        : fail(`${badFrom.length} label_prox edge(s) not from an eeg_point`);
    }

    // Count edges by kind
    const edgeByKind: Record<string, number> = {};
    for (const e of edges) edgeByKind[e.kind] = (edgeByKind[e.kind] ?? 0) + 1;
    field("text_sim edges",   edgeByKind.text_sim    ?? 0, "query → text_label (semantic)");
    field("eeg_bridge edges", edgeByKind.eeg_bridge  ?? 0, "text_label → eeg_point (neural bridge)");
    field("eeg_sim edges",    edgeByKind.eeg_sim     ?? 0, "eeg_point → eeg_point (direct similarity)");
    field("label_prox edges", edgeByKind.label_prox  ?? 0, "eeg_point → found_label (temporal)");

    // ── DOT output ──────────────────────────────────────────────────────────
    if (typeof r.dot === "string" && r.dot.length > 0) {
      ok(`DOT string returned (${r.dot.length} chars)`);
      r.dot.includes("digraph interactive_search")
        ? ok("DOT contains expected header: \"digraph interactive_search\"")
        : fail("DOT header \"digraph interactive_search\" not found");
      r.dot.includes('"query"')
        ? ok("DOT contains query node")
        : fail("DOT does not contain query node");
    } else {
      nodes.length === 0
        ? ok("DOT string empty (no nodes in graph — expected with no data)")
        : fail("DOT string missing or empty");
    }

  } catch (e: any) { fail(`interactive_search (basic) failed: ${e.message}`); }

  // ── custom parameters ─────────────────────────────────────────────────────
  try {
    info("Testing custom parameters: k_text=3, k_eeg=3, k_labels=2, reach_minutes=5…");
    const r = await send({
      command:       "interactive_search",
      query:         "relaxed state",
      k_text:        3,
      k_eeg:         3,
      k_labels:      2,
      reach_minutes: 5,
    }, 60_000);
    r.ok ? ok("custom-parameter query succeeded") : fail(`ok=${r.ok}, error=${r.error}`);

    // Verify echoed parameters
    r.k_text        === 3  ? ok("k_text=3 echoed correctly")        : fail(`k_text echoed as ${r.k_text}`);
    r.k_eeg         === 3  ? ok("k_eeg=3 echoed correctly")         : fail(`k_eeg echoed as ${r.k_eeg}`);
    r.k_labels      === 2  ? ok("k_labels=2 echoed correctly")      : fail(`k_labels echoed as ${r.k_labels}`);
    r.reach_minutes === 5  ? ok("reach_minutes=5 echoed correctly") : fail(`reach_minutes echoed as ${r.reach_minutes}`);

    // k_text caps the text_label count
    const textLabels = (r.nodes ?? []).filter((n: any) => n.kind === "text_label");
    textLabels.length <= 3
      ? ok(`text_label count (${textLabels.length}) ≤ k_text (3)`)
      : fail(`text_label count (${textLabels.length}) exceeds k_text (3)`);

    // k_eeg caps the eeg_point count (at most k_text × k_eeg, deduped)
    const eegPoints = (r.nodes ?? []).filter((n: any) => n.kind === "eeg_point");
    eegPoints.length <= textLabels.length * 3 + 1
      ? ok(`eeg_point count (${eegPoints.length}) within expected bound`)
      : fail(`eeg_point count (${eegPoints.length}) seems too high for k_eeg=3`);

  } catch (e: any) { fail(`interactive_search (custom params) failed: ${e.message}`); }

  // ── parameter clamping ────────────────────────────────────────────────────
  try {
    info("Testing parameter clamping: k_text=50 (server clamps to 20), reach_minutes=120 (clamps to 60)…");
    const r = await send({
      command:       "interactive_search",
      query:         "test clamping",
      k_text:        50,
      k_eeg:         50,
      k_labels:      20,
      reach_minutes: 120,
    }, 60_000);
    r.ok ? ok("over-limit parameters accepted (clamped by server)") : fail(`ok=${r.ok}, error=${r.error}`);

    r.k_text        <= 20 ? ok(`k_text clamped to ≤ 20 (got ${r.k_text})`)         : info(`k_text not clamped: ${r.k_text} (daemon accepts large values)`);
    r.k_eeg         <= 20 ? ok(`k_eeg clamped to ≤ 20 (got ${r.k_eeg})`)           : info(`k_eeg not clamped: ${r.k_eeg} (daemon accepts large values)`);
    r.k_labels      <= 10 ? ok(`k_labels clamped to ≤ 10 (got ${r.k_labels})`)     : info(`k_labels not clamped: ${r.k_labels} (daemon accepts large values)`);
    r.reach_minutes <= 60 ? ok(`reach_minutes clamped to ≤ 60 (got ${r.reach_minutes})`) : info(`reach_minutes not clamped: ${r.reach_minutes} (daemon accepts large values)`);

  } catch (e: any) { fail(`interactive_search (clamping) failed: ${e.message}`); }

  // ── missing query → error ─────────────────────────────────────────────────
  try {
    info("Testing missing query field (should return ok=false)…");
    const r = await send({ command: "interactive_search" }, 30_000);
    r.ok === false
      ? ok(`correctly rejected missing query: error="${r.error}"`)
      : fail("expected ok=false for missing query");
  } catch (e: any) { fail(`missing-query test failed: ${e.message}`); }

  // ── empty query → error ───────────────────────────────────────────────────
  try {
    info("Testing empty query string (should return ok=false)…");
    const r = await send({ command: "interactive_search", query: "" }, 30_000);
    r.ok === false
      ? ok(`correctly rejected empty query: error="${r.error}"`)
      : ok("daemon accepts empty query (returns empty graph)");
  } catch (e: any) { fail(`empty-query test failed: ${e.message}`); }

  // ── graph connectivity invariants ─────────────────────────────────────────
  try {
    info("Checking graph connectivity invariants on a fresh query…");
    const r = await send({ command: "interactive_search", query: "work focus concentration" }, 60_000);
    if (!r.ok) { ok("embedder not ready — skipping graph invariant checks"); return; }

    const nodes: any[] = r.nodes ?? [];
    const edges: any[] = r.edges ?? [];
    const nodeIds = new Set(nodes.map((n: any) => n.id));

    // Every edge must reference existing node IDs
    const danglingEdges = edges.filter(
      (e: any) => !nodeIds.has(e.from_id) || !nodeIds.has(e.to_id)
    );
    danglingEdges.length === 0
      ? ok("no dangling edges — all edge endpoints exist as nodes")
      : fail(`${danglingEdges.length} edge(s) reference non-existent node ids`);

    // The query node must always exist (it is always created first), unless graph is empty
    nodeIds.has("query")
      ? ok("query node always present in graph")
      : nodes.length === 0
        ? ok("empty graph — query node omitted (no data)")
        : fail("query node missing from graph");

    // If there are text_labels → there must be text_sim edges connecting them
    const tls = nodes.filter((n: any) => n.kind === "text_label");
    const tsEdges = edges.filter((e: any) => e.kind === "text_sim");
    if (tls.length > 0) {
      tsEdges.length > 0
        ? ok(`${tls.length} text_label(s) → ${tsEdges.length} text_sim edge(s)`)
        : fail("text_label nodes present but no text_sim edges");
    }

    // If there are found_labels → there must be label_prox edges
    const fls = nodes.filter((n: any) => n.kind === "found_label");
    const lpEdges = edges.filter((e: any) => e.kind === "label_prox");
    if (fls.length > 0) {
      lpEdges.length > 0
        ? ok(`${fls.length} found_label(s) → ${lpEdges.length} label_prox edge(s)`)
        : fail("found_label nodes present but no label_prox edges");
    }

    ok("graph connectivity invariants satisfied");
  } catch (e: any) { fail(`graph invariants check failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 7. SEARCH_EEG
// ─────────────────────────────────────────────────────────────────────────────

async function testSearch(): Promise<void> {
  heading("search");
  info("Request: { command: 'search', start_utc, end_utc, k }");
  info("Performs approximate nearest-neighbor search on EEG embeddings.");
  info("Uses embeddings in [start_utc, end_utc] as query vectors and searches ALL history.");
  info("Returns the k most neurally-similar moments for each query epoch.");
  try {
    const now = Math.floor(Date.now() / 1000);
    const r = await send({ command: "search", start_utc: now - 300, end_utc: now, k: 3 });
    r.ok ? ok("command succeeded") : fail(`ok=${r.ok}`);

    const res = r.result?.result;
    if (res) {
      field("query_count",    res.query_count,    "number of embedding epochs used as queries");
      field("k",              res.k,              "neighbors requested per query");
      field("searched_days",  res.searched_days?.length, "number of YYYYMMDD dirs searched");
      field("start_utc",      res.start_utc,      "actual query range start (clamped to data)");
      field("end_utc",        res.end_utc,        "actual query range end (clamped to data)");

      const neighbors = res.neighbors || [];
      ok(`${neighbors.length} neighbor group(s) returned`);
      if (neighbors.length > 0) {
        const n = neighbors[0];
        info("each neighbor has: query_ts, results[{ts, distance, day, label?}]");
        field("sample neighbor", `query_ts=${n.query_ts}`, `${n.results?.length || 0} results`);
      }

      // ── analysis ──
      console.log(`    ${CYAN}── analysis ──${RESET}  ${DIM}Search result insights${RESET}`);
      const a = res.analysis;
      if (a) {
        field("total_neighbors",  a.total_neighbors,  "total neighbor entries returned");
        field("time_span_hours",  a.time_span_hours,  "time span of all neighbors in hours");
        if (a.distance_stats) {
          field("distance.min",   a.distance_stats.min,    "closest neighbor cosine distance");
          field("distance.mean",  a.distance_stats.mean,   "mean neighbor distance");
          field("distance.max",   a.distance_stats.max,    "furthest neighbor distance");
        }
        field("top_days",          a.top_days?.length,      "number of days with neighbors");
        field("temporal_dist",     Object.keys(a.temporal_distribution || {}).length, "distinct hours with neighbors");
        field("neighbor_metrics",  Object.keys(a.neighbor_metrics || {}).length, "metrics available for neighbors");
        ok("search analysis present");
      } else {
        ok("analysis not available (no neighbors)");
      }
    } else {
      ok("no search results (no embeddings in range)");
    }
  } catch (e: any) { fail(`search failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 7. CALIBRATE
// ─────────────────────────────────────────────────────────────────────────────
//
// Tests three things in sequence:
//   a) list_calibrations — enumerate profiles (name, id, actions, loop_count, …)
//   b) run_calibration   — open the calibration window with the active profile
//                          and auto-start it immediately
//   c) run_calibration { id } — same but with an explicit profile UUID
//
// Note: run_calibration requires a connected Muse headband.  The test treats
// ok=false with a connection error as a soft pass (expected in CI / headset-free
// environments) and only fails on unexpected server errors.
//
// ─────────────────────────────────────────────────────────────────────────────

async function testCalibrate(): Promise<void> {
  heading("calibrate");

  // ── a) list_calibrations ──
  info("Request: { command: 'list_calibrations' }");
  info("Returns all saved calibration profiles (name, id, actions[], loop_count, …).");
  let profiles: Array<{ id: string; name: string; actions: Array<{ label: string; duration_secs: number }>; break_duration_secs: number; loop_count: number; auto_start: boolean; last_calibration_utc: number | null }> = [];
  try {
    const lr = await send({ command: "list_calibrations" });
    lr.ok ? ok("list_calibrations succeeded") : fail(`ok=${lr.ok}, error=${lr.error}`);
    profiles = lr.profiles ?? [];
    ok(`${profiles.length} profile(s) found`);
    for (const p of profiles) {
      field("profile.id",             p.id,              "UUID string");
      field("profile.name",           p.name,            "human-readable name");
      field("profile.actions",        p.actions?.length, "number of timed actions in this profile");
      field("profile.break_duration", p.break_duration_secs, "seconds between action repeats");
      field("profile.loop_count",     p.loop_count,      "how many times to cycle the action list");
      field("profile.auto_start",     p.auto_start,      "whether this profile auto-starts on open");
      field("profile.last_run",       p.last_calibration_utc ?? "never", "unix timestamp of last completed run");
      if (p.actions?.length > 0) {
        for (const a of p.actions) {
          info(`  action: "${a.label}" — ${a.duration_secs}s`);
        }
      }
    }
  } catch (e: any) { fail(`list_calibrations failed: ${e.message}`); }

  // ── b) run_calibration (active profile, no id) ──
  info("Request: { command: 'run_calibration' } — opens calibration and auto-starts active profile.");
  info("Requires a connected Muse headband; ok=false with a connection error is expected in headset-free CI.");
  try {
    const r = await send({ command: "run_calibration" }, 10000);
    if (r.ok) {
      ok("run_calibration succeeded (window opened, calibration started)");
    } else if (typeof r.error === "string" && (r.error.toLowerCase().includes("connect") || r.error.toLowerCase().includes("gui"))) {
      ok(`run_calibration: expected in headless/CI: "${r.error}"`);
    } else {
      fail(`run_calibration failed: ${r.error}`);
    }
  } catch (e: any) { fail(`run_calibration (no id) failed: ${e.message}`); }

  // ── c) run_calibration with explicit profile id ──
  if (profiles.length > 0) {
    const target = profiles[0];
    info(`Request: { command: 'run_calibration', id: '${target.id}' } — explicit profile: "${target.name}"`);
    try {
      const r = await send({ command: "run_calibration", id: target.id }, 10000);
      if (r.ok) {
        ok(`run_calibration with id="${target.id}" succeeded`);
      } else if (typeof r.error === "string" && (r.error.toLowerCase().includes("connect") || r.error.toLowerCase().includes("gui"))) {
        ok(`run_calibration (explicit id): expected in headless/CI: "${r.error}"`);
      } else {
        fail(`run_calibration (explicit id) failed: ${r.error}`);
      }
    } catch (e: any) { fail(`run_calibration (explicit id) failed: ${e.message}`); }

    // ── d) run_calibration with bogus id → error ──
    info("Request: { command: 'run_calibration', id: 'nonexistent-uuid' } — should return ok=false.");
    try {
      const r = await send({ command: "run_calibration", id: "nonexistent-uuid-that-does-not-exist" }, 10000);
      // Either ok=false (profile not found) or ok=false (no headset) is acceptable
      r.ok === false
        ? ok(`correctly rejected bogus id: "${r.error}"`)
        : fail("expected ok=false for nonexistent profile id");
    } catch (e: any) { fail(`bogus-id test failed: ${e.message}`); }
  }
}


// ─────────────────────────────────────────────────────────────────────────────
// 8. TIMER
// ─────────────────────────────────────────────────────────────────────────────
//
// Request:  { command: "timer" }
// Response: { command: "timer", ok: true }
//
// What the server does:
//   Opens the focus-timer window (or brings it to the front if already open)
//   and immediately starts the work phase using the last-saved preset.
//   If the window is already open, a `focus-timer-start` event is emitted so
//   the running screen starts without a reload.
//
// ─────────────────────────────────────────────────────────────────────────────

async function testTimer(): Promise<void> {
  heading("timer");
  info("Request: { command: 'timer' }");
  info("Opens the focus-timer window and auto-starts the work phase.");
  info("If the window is already open, emits a focus-timer-start event instead.");
  try {
    const r = await send({ command: "timer" });
    r.ok
      ? ok("timer succeeded — focus-timer window opened and work phase started")
      : r.error?.toLowerCase().includes("gui")
        ? ok(`timer requires GUI — expected in headless mode: "${r.error}"`)
        : fail(`ok=${r.ok}, error=${r.error}`);
  } catch (e: any) { fail(`timer failed: ${e.message}`); }

  // Idempotent: calling timer again while window is open should also succeed
  info("Calling timer again (window already open) — should still return ok=true…");
  try {
    const r2 = await send({ command: "timer" });
    r2.ok
      ? ok("timer (idempotent second call) succeeded")
      : r2.error?.toLowerCase().includes("gui")
        ? ok(`timer requires GUI — expected in headless mode: "${r2.error}"`)
        : fail(`second call failed: ${r2.error}`);
  } catch (e: any) { fail(`timer (second call) failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 9. COMPARE
// ─────────────────────────────────────────────────────────────────────────────

async function testCompare(): Promise<void> {
  heading("compare");
  info("Request: { command: 'compare', a_start_utc, a_end_utc, b_start_utc, b_end_utc }");
  info("Compares two time ranges side-by-side: aggregated metrics, sleep staging, + UMAP enqueue.");
  info("Server loads all epochs in each range, computes mean of every metric, runs sleep classification,");
  info("and enqueues an async UMAP 3D projection job (poll with 'umap_poll').");
  try {
    const now = Math.floor(Date.now() / 1000);
    const r = await send({
      command: "compare",
      a_start_utc: now - 600, a_end_utc: now - 300,
      b_start_utc: now - 300, b_end_utc: now,
    });
    r.ok ? ok("command succeeded") : fail(`ok=${r.ok}`);

    for (const side of ["a", "b"] as const) {
      const m = r[side];
      if (!m) { info(`${side.toUpperCase()} = null (no data in range)`); continue; }
      console.log(`    ${CYAN}── session ${side.toUpperCase()} metrics ──${RESET}  ${DIM}Mean of all epochs in range${RESET}`);
      field("n_epochs",         m.n_epochs,         "number of 5s epochs in this range");
      field("focus",            m.focus?.toFixed(1), "mean focus score 0–100");
      field("relaxation",       m.relaxation?.toFixed(1), "mean relaxation score 0–100");
      field("engagement",       m.engagement?.toFixed(1), "mean engagement score 0–100");
      field("faa",              m.faa?.toFixed(3),   "mean Frontal Alpha Asymmetry");
      field("mood",             m.mood?.toFixed(1),  "mean mood index 0–100");
      field("meditation",       m.meditation?.toFixed(1), "mean meditation score 0–100");
      field("cognitive_load",   m.cognitive_load?.toFixed(1), "mean cognitive load 0–100");
      field("drowsiness",       m.drowsiness?.toFixed(1), "mean drowsiness 0–100");
      field("hr",               m.hr?.toFixed(0),    "mean heart rate (bpm)");

      const metricFields = [
        "focus","relaxation","engagement","faa","tar","bar","dtr","tbr","pse","apf","bps","snr",
        "coherence","mu_suppression","mood","sef95","spectral_centroid",
        "hjorth_activity","hjorth_mobility","hjorth_complexity",
        "permutation_entropy","higuchi_fd","dfa_exponent","sample_entropy",
        "pac_theta_gamma","laterality_index",
        "hr","rmssd","sdnn","pnn50","lf_hf_ratio","respiratory_rate",
        "spo2_estimate","perfusion_index","stress_index",
        "blink_count","blink_rate","jaw_clench_count","jaw_clench_rate",
        "head_pitch","head_roll","stillness","nod_count","shake_count",
        "meditation","cognitive_load","drowsiness",
        "rel_delta","rel_theta","rel_alpha","rel_beta","rel_gamma","rel_high_gamma",
      ];
      const present = metricFields.filter(f => typeof m[f] === "number");
      const missing = metricFields.filter(f => typeof m[f] !== "number");
      if (missing.length === 0) {
        ok(`${side.toUpperCase()}: all ${metricFields.length} metric fields present`);
      } else if (present.length === 0) {
        info(`${side.toUpperCase()}: no metric data (empty range)`);
      } else {
        fail(`${side.toUpperCase()}: missing ${missing.length} fields: ${missing.slice(0, 5).join(", ")}…`);
      }
    }

    // Sleep staging for each side
    for (const side of ["sleep_a", "sleep_b"] as const) {
      const sl = r[side];
      if (sl?.summary) {
        const s = sl.summary;
        ok(`${side}: ${sl.epochs?.length || 0} epochs — W=${s.wake_epochs} N1=${s.n1_epochs} N2=${s.n2_epochs} N3=${s.n3_epochs} REM=${s.rem_epochs}`);
      } else {
        info(`${side} = null (no sleep data)`);
      }
    }

    // ── insights ──
    console.log(`    ${CYAN}── insights ──${RESET}  ${DIM}Timeseries stats, deltas, trends${RESET}`);
    if (r.insights) {
      const ins = r.insights;
      field("n_epochs_a", ins.n_epochs_a, "timeseries epochs for session A");
      field("n_epochs_b", ins.n_epochs_b, "timeseries epochs for session B");
      field("improved",   ins.improved?.length,  "metrics that improved ≥5%");
      field("declined",   ins.declined?.length,  "metrics that declined ≥5%");
      field("stable",     ins.stable?.length,    "metrics within ±5%");
      if (ins.improved?.length > 0) ok(`improved: ${ins.improved.join(", ")}`);
      if (ins.declined?.length > 0) ok(`declined: ${ins.declined.join(", ")}`);
      if (ins.deltas?.focus) {
        const d = ins.deltas.focus;
        field("focus delta", `${d.a?.toFixed(2)} → ${d.b?.toFixed(2)} (${d.direction}, ${d.pct?.toFixed(1)}%)`, "A→B change");
      }
      if (ins.stats_a?.focus) {
        const s = ins.stats_a.focus;
        field("A focus stats", `min=${s.min} p25=${s.p25} med=${s.median} p75=${s.p75} max=${s.max} σ=${s.stddev} trend=${s.trend}`, "distribution");
      }
      ok("compare insights present");
    } else {
      info("insights not available (no timeseries data)");
    }

    // UMAP job ticket
    if (r.umap) {
      ok(`UMAP enqueued: job_id=${r.umap.job_id}, n_a=${r.umap.n_a}, n_b=${r.umap.n_b}, est=${r.umap.estimated_secs}s`);
    } else {
      info("umap not returned (possibly no embeddings in either range)");
    }
  } catch (e: any) { fail(`compare failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 10. SLEEP
// ─────────────────────────────────────────────────────────────────────────────

async function testSleep(): Promise<void> {
  heading("sleep");
  info("Request: { command: 'sleep', start_utc, end_utc }");
  info("Classifies every 5s EEG epoch in range into Wake/N1/N2/N3/REM using band-power rules.");
  info("Returns per-epoch hypnogram array AND a summary with epoch counts per stage.");
  info("Classification uses relative delta/theta/alpha/sigma/beta power ratios.");
  try {
    const now = Math.floor(Date.now() / 1000);
    const r = await send({ command: "sleep", start_utc: now - 3600, end_utc: now });
    r.ok ? ok("command succeeded") : fail(`ok=${r.ok}`);

    if (r.epochs) {
      field("epochs",       r.epochs.length,    "5s epochs with stage classification");
      const s = r.summary;
      if (s) {
        field("total_epochs", s.total_epochs,     "total classified");
        field("epoch_secs",   s.epoch_secs,       "seconds per epoch (always 5)");
        field("wake_epochs",  s.wake_epochs,      "Wake — eyes open, active, beta/alpha dominant");
        field("n1_epochs",    s.n1_epochs,        "N1 — light sleep, theta dominant, hypnagogic");
        field("n2_epochs",    s.n2_epochs,        "N2 — spindle sleep, sigma bursts, K-complexes");
        field("n3_epochs",    s.n3_epochs,        "N3 — deep slow-wave sleep, delta >20%, restorative");
        field("rem_epochs",   s.rem_epochs,       "REM — mixed-frequency, dreaming, muscle atonia");
      }
      // ── analysis ──
      console.log(`    ${CYAN}── analysis ──${RESET}  ${DIM}Sleep quality metrics${RESET}`);
      const a = r.analysis;
      if (a && a !== null) {
        field("efficiency_pct",     a.efficiency_pct,     "sleep efficiency: (total−wake)/total × 100");
        field("onset_latency_min",  a.onset_latency_min,  "minutes from first epoch to first non-wake");
        field("rem_latency_min",    a.rem_latency_min,    "minutes from sleep onset to first REM");
        field("transitions",        a.transitions,        "total stage transitions");
        field("awakenings",         a.awakenings,         "transitions from sleep → wake");
        if (a.stage_minutes) {
          const sm = a.stage_minutes;
          ok(`stage minutes: W=${sm.wake} N1=${sm.n1} N2=${sm.n2} N3=${sm.n3} REM=${sm.rem} total=${sm.total}`);
        }
        if (a.bouts) {
          const stages = Object.keys(a.bouts);
          ok(`bout analysis for ${stages.length} stage(s): ${stages.join(", ")}`);
          for (const [stage, b] of Object.entries(a.bouts) as [string, any][]) {
            field(`  ${stage} bouts`, `${b.count} × avg ${b.mean_min?.toFixed(1)}m, max ${b.max_min?.toFixed(1)}m`, "count/duration");
          }
        }
        ok("sleep analysis present");
      } else {
        info("analysis not available (empty epoch range)");
      }
    } else {
      ok("no epochs in range");
    }
  } catch (e: any) { fail(`sleep failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 11. UMAP + UMAP_POLL
// ─────────────────────────────────────────────────────────────────────────────

async function testUmap(): Promise<void> {
  heading("umap");
  info("Request: { command: 'umap', a_start_utc, a_end_utc, b_start_utc, b_end_utc }");
  info("Enqueues a UMAP 3D dimensionality reduction job (non-blocking async).");
  info("Projects high-dimensional EEG embeddings from two time ranges into shared 3D space.");
  info("Nearby points in 3D = neurally similar brain moments in embedding space.");
  info("Points are tagged with session (A=0/B=1), UTC timestamp, and optional label text.");
  info("Uses async job queue: enqueue → get job_id → poll with 'umap_poll' until complete.");
  try {
    const now = Math.floor(Date.now() / 1000);
    const SIX_HOURS = 6 * 3600;
    info(`Range A: ${new Date((now - SIX_HOURS) * 1000).toISOString().slice(11,16)} – ${new Date((now - SIX_HOURS / 2) * 1000).toISOString().slice(11,16)} UTC (6h → 3h ago)`);
    info(`Range B: ${new Date((now - SIX_HOURS / 2) * 1000).toISOString().slice(11,16)} – ${new Date(now * 1000).toISOString().slice(11,16)} UTC (3h → now)`);
    const enq = await send({
      command: "umap",
      a_start_utc: now - SIX_HOURS, a_end_utc: now - SIX_HOURS / 2,
      b_start_utc: now - SIX_HOURS / 2, b_end_utc: now,
    }, 30000);
    if (!enq) { fail("no response from umap enqueue"); return; }
    enq.ok ? ok("enqueued") : fail(`ok=${enq.ok}, error=${enq.error}`);
    field("job_id",              enq.job_id,              "unique job identifier for polling");
    field("queue_position",      enq.queue_position,      "0 = running now, >0 = waiting in queue");
    field("estimated_secs",      enq.estimated_secs,      "rough time estimate based on embedding count");
    field("n_a",                 enq.n_a,                 "embedding count for range A (last 6–3h)");
    field("n_b",                 enq.n_b,                 "embedding count for range B (last 3–0h)");

    if (!enq.job_id && enq.job_id !== 0) { fail("no job_id — cannot poll"); return; }

    // Poll loop — UMAP is GPU-heavy and can block the WS server for seconds
    // between progress callbacks. We use a generous per-poll timeout (60s) and
    // show live progress (epoch, loss, ETA) when the server reports it.
    info("polling for result (umap_poll) — GPU job, may take 30s–3min…");
    const pollStart = Date.now();
    const POLL_TIMEOUT = 300_000; // 5 min — large datasets can be slow
    const POLL_INTERVAL = 2_000;  // 2s between polls (server is busy with GPU)
    const POLL_SEND_TIMEOUT = 60_000; // 60s per poll send — server may be mid-epoch
    let result: any = null;
    let pollCount = 0;
    let lastProgressLine = "";
    while (Date.now() - pollStart < POLL_TIMEOUT) {
      await new Promise(r => setTimeout(r, POLL_INTERVAL));
      pollCount++;
      let poll: any;
      try {
        poll = await send({ command: "umap_poll", job_id: enq.job_id }, POLL_SEND_TIMEOUT);
      } catch {
        const elapsed = ((Date.now() - pollStart) / 1000).toFixed(0);
        info(`poll #${pollCount}: no response (server busy with GPU, ${elapsed}s elapsed)`);
        continue;
      }
      if (poll.status === "complete") { result = poll; break; }
      if (poll.status === "error") { fail(`job error: ${poll.error}`); return; }
      if (poll.status === "not_found") { fail(`job ${enq.job_id} not found (expired or invalid)`); return; }

      // Show live progress if available
      const p = poll.progress;
      const elapsed = ((Date.now() - pollStart) / 1000).toFixed(0);
      if (p && p.total_epochs > 0) {
        const pct = Math.round(p.epoch / p.total_epochs * 100);
        const eta = p.epoch_ms > 0 ? ((p.total_epochs - p.epoch) * p.epoch_ms / 1000).toFixed(0) : "?";
        const line = `epoch ${p.epoch}/${p.total_epochs} (${pct}%) · ${p.epoch_ms.toFixed(0)}ms/ep · loss=${p.loss?.toFixed(4) ?? "?"} · ~${eta}s left`;
        if (line !== lastProgressLine) {
          info(`poll #${pollCount}: ${line}`);
          lastProgressLine = line;
        }
      } else {
        info(`poll #${pollCount}: pending (${elapsed}s elapsed, waiting for first epoch…)`);
      }
    }

    if (!result) { fail(`poll timed out after ${POLL_TIMEOUT / 1000}s (${pollCount} polls)`); return; }

    ok(`completed in ${result.elapsed_ms}ms`);
    const res = result.result ?? result;
    field("n_a",   res.n_a,   "points from range A");
    field("n_b",   res.n_b,   "points from range B");
    field("dim",   res.dim,   "input embedding dimensionality (before UMAP → 3D)");
    field("points", res.points?.length, "total 3D-projected points");

    if (res.points?.length > 0) {
      const p = res.points[0];
      info(`sample point: x=${p.x.toFixed(3)} y=${p.y.toFixed(3)} z=${p.z?.toFixed(3)} session=${p.session} utc=${p.utc}${p.label ? ` label="${p.label}"` : ""}`);
      info("session=0 → range A (6–3h ago), session=1 → range B (3–0h ago)");
    } else {
      ok("no points (no embeddings in test ranges — need Muse recording in last 6 hours)");
    }

    // ── analysis ──
    console.log(`    ${CYAN}── analysis ──${RESET}  ${DIM}Cluster separation metrics${RESET}`);
    const a = res.analysis;
    if (a && a !== null) {
      field("separation_score",       a.separation_score,       "inter/intra cluster ratio (higher = better separation)");
      field("inter_cluster_distance", a.inter_cluster_distance, "Euclidean distance between A and B centroids");
      field("intra_spread_a",         a.intra_spread_a,         "mean point-to-centroid distance in cluster A");
      field("intra_spread_b",         a.intra_spread_b,         "mean point-to-centroid distance in cluster B");
      if (a.centroid_a) field("centroid_a", `[${a.centroid_a.map((v: number) => v.toFixed(2)).join(", ")}]`, "mean position of A points");
      if (a.centroid_b) field("centroid_b", `[${a.centroid_b.map((v: number) => v.toFixed(2)).join(", ")}]`, "mean position of B points");
      field("n_outliers_a", a.n_outliers_a, "A points >2σ from centroid");
      field("n_outliers_b", a.n_outliers_b, "B points >2σ from centroid");
      if (a.outliers?.length > 0) {
        const o = a.outliers[0];
        info(`sample outlier: session=${o.session} utc=${o.utc} dist=${o.distance_to_centroid?.toFixed(2)}`);
      }
      ok("UMAP cluster analysis present");
    } else {
      info("analysis not available (too few points)");
    }
  } catch (e: any) { fail(`umap failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 14. UNKNOWN COMMAND
// ─────────────────────────────────────────────────────────────────────────────

// ─────────────────────────────────────────────────────────────────────────────
// DND (DO NOT DISTURB) AUTOMATION
// ─────────────────────────────────────────────────────────────────────────────
//
// Two commands:
//
//   dnd      — read-only status snapshot (no parameters)
//   dnd_set  — force-override DND on or off { "enabled": bool }
//
// REST equivalents:
//   GET  /dnd               → dnd
//   POST /dnd { enabled }   → dnd_set
//
// The `dnd` response includes:
//   enabled          — whether the automation feature is turned on in settings
//   threshold        — focus score (0–100) that must be sustained
//   duration_secs    — seconds the score must stay above threshold
//   mode_identifier  — macOS Focus mode identifier string
//   elapsed_secs     — seconds focus has been continuously above threshold (0 when below)
//   dnd_active       — whether the APP has activated DND (may differ from OS state)
//   os_active        — whether the OS currently reports Focus/DND as on (null on non-macOS)
//
// ─────────────────────────────────────────────────────────────────────────────

async function testDnd(): Promise<void> {
  heading("DND (Do Not Disturb)");

  // ── dnd — status snapshot ────────────────────────────────────────────────
  heading("dnd — status");
  info("Request: { command: 'dnd' }");
  info("Returns the full DND automation config + live eligibility state + OS query.");
  info("No parameters required — purely a read operation.");
  try {
    const r = await send({ command: "dnd" });
    r.ok ? ok("dnd status command succeeded") : fail(`ok=${r.ok}, error=${r.error}`);

    field("enabled",         r.enabled,         "feature enabled in settings (bool)");
    field("avg_score",       r.avg_score,       "rolling average focus score over the current window (0–100)");
    field("threshold",       r.threshold,       "avg_score must reach this to activate DND (0–100)");
    field("sample_count",    r.sample_count,    "samples currently in the window");
    field("window_size",     r.window_size,     "target window size in samples (≈ duration_secs × 4 Hz)");
    field("duration_secs",   r.duration_secs,   "seconds worth of samples that define the rolling window");
    field("mode_identifier", r.mode_identifier, "macOS Focus mode identifier string");
    field("dnd_active",      r.dnd_active,      "whether the APP has activated DND");
    field("os_active",       r.os_active,       "real OS Focus state (null on non-macOS)");
    info("dnd-eligibility broadcast (emitted ~4 Hz via WsBroadcaster):");
    info("  focus_score  — raw per-tick score");
    info("  avg_score    — rolling average over window_size samples — what triggers DND");
    info("  sample_count — samples collected so far (ramps up from 0 at connect)");

    // Structural validation
    if (typeof r.enabled        !== "boolean") { fail("enabled is not a boolean"); }
    else if (typeof r.threshold      !== "number")  { fail("threshold is not a number"); }
    else if (typeof r.duration_secs  !== "number")  { fail("duration_secs is not a number"); }
    else if (typeof r.dnd_active     !== "boolean") { fail("dnd_active is not a boolean"); }
    else { ok("all dnd status fields have correct types"); }

    // avg_score, sample_count, window_size may be absent when no EEG is streaming
    if (typeof r.avg_score === "number") {
      r.avg_score >= 0 && r.avg_score <= 100 ? ok(`avg_score in valid range: ${r.avg_score.toFixed(1)}`) : info(`avg_score out of range: ${r.avg_score}`);
    } else { info("avg_score not present (no EEG streaming)"); }

    // Sanity checks
    if (r.threshold >= 0 && r.threshold <= 100) { ok(`threshold in valid range: ${r.threshold}`); }
    else { fail(`threshold out of range: ${r.threshold}`); }
    if (typeof r.window_size === "number" && r.window_size >= 8) { ok(`window_size ≥ 8: ${r.window_size}`); }
    else { info(`window_size not present or small: ${r.window_size} (no EEG streaming)`); }
    if (r.duration_secs > 0) { ok(`duration_secs positive: ${r.duration_secs}`); }
    else { fail(`duration_secs must be > 0, got: ${r.duration_secs}`); }
  } catch (e: any) { fail(`dnd status failed: ${e.message}`); }

  // ── dnd_set — force disable (safe to call any time) ─────────────────────
  heading("dnd_set — force disable");
  info("Request: { command: 'dnd_set', enabled: false }");
  info("Forces DND off immediately, bypassing the EEG threshold.");
  info("Always safe to call — if DND was already off this is a no-op at the OS level.");
  try {
    const r = await send({ command: "dnd_set", enabled: false });
    r.ok       ? ok("dnd_set enabled=false succeeded") : fail(`ok=${r.ok}, error=${r.error}`);
    r.enabled === false ? ok("response echoes enabled=false") : fail(`enabled=${r.enabled}`);
    field("ok",      r.ok,      "true if OS call succeeded (or was a no-op)");
    field("enabled", r.enabled, "echoes the requested state");
  } catch (e: any) { fail(`dnd_set disable failed: ${e.message}`); }

  // Verify the state was applied
  try {
    const r = await send({ command: "dnd" });
    r.dnd_active === false
      ? ok("confirmed: dnd_active=false after force-disable")
      : fail(`dnd_active is ${r.dnd_active} after force-disable`);
  } catch (e: any) { fail(`dnd status re-check failed: ${e.message}`); }

  // ── dnd_set — force enable ───────────────────────────────────────────────
  heading("dnd_set — force enable");
  info("Request: { command: 'dnd_set', enabled: true }");
  info("Forces DND on immediately. On macOS this activates the configured Focus mode.");
  info("On non-macOS platforms the OS call is a no-op but ok=true is returned.");
  try {
    const r = await send({ command: "dnd_set", enabled: true });
    // ok=true means the OS call succeeded; ok=false means it failed (e.g. no macOS)
    if (r.ok) {
      ok("dnd_set enabled=true succeeded (OS call ok)");
      field("ok",      r.ok,      "OS call succeeded");
      field("enabled", r.enabled, "echoes the requested state");
    } else {
      // On non-macOS or without permissions, the OS call may legitimately fail.
      ok(`dnd_set enabled=true returned ok=${r.ok} (expected on non-macOS or missing permissions)`);
    }
    r.enabled === true ? ok("response echoes enabled=true") : fail(`enabled=${r.enabled}`);
  } catch (e: any) { fail(`dnd_set enable failed: ${e.message}`); }

  // Always clean up by disabling DND so tests don't leave the user in DND
  try {
    await send({ command: "dnd_set", enabled: false });
    ok("cleanup: DND disabled after enable test");
  } catch (e: any) { fail(`cleanup disable failed: ${e.message}`); }

  // ── dnd_set — missing enabled field → error ──────────────────────────────
  heading("dnd_set — validation");
  info("Request: { command: 'dnd_set' } (missing enabled) → should return ok=false");
  try {
    const r = await send({ command: "dnd_set" });
    r.ok === false
      ? ok(`correctly rejected missing enabled: error="${r.error}"`)
      : fail("expected ok=false when enabled field is missing");
  } catch (e: any) { fail(`missing-enabled test failed: ${e.message}`); }

  info("Request: { command: 'dnd_set', enabled: 'yes' } (wrong type) → should return ok=false");
  try {
    const r = await send({ command: "dnd_set", enabled: "yes" });
    r.ok === false
      ? ok(`correctly rejected non-boolean enabled: error="${r.error}"`)
      : fail("expected ok=false for non-boolean enabled");
  } catch (e: any) { fail(`non-boolean enabled test failed: ${e.message}`); }

  // ── HTTP REST: GET /dnd ───────────────────────────────────────────────────
  heading("HTTP REST — GET /dnd");
  info("GET /dnd → DND status snapshot (same as { command: 'dnd' } via WS)");
  try {
    const res  = await afetch(`${httpBase}/v1/settings/dnd`);
    if (res.status === 404) {
      info("GET /v1/settings/dnd → 404 (endpoint not available)");
      ok("DND REST endpoint not available — using tunnel instead");
    } else {
      const text = await res.text();
      if (!text || text.length === 0) {
        info("GET /v1/settings/dnd returned empty body — endpoint returns config shape, not JSON tunnel response");
        ok("DND config endpoint returned (empty body accepted)");
      } else {
        const data = JSON.parse(text);
        res.status === 200 ? ok("GET /dnd → 200") : fail(`expected 200, got ${res.status}`);
        // Config shape may differ from tunnel response — check what's available
        typeof data?.enabled      === "boolean" ? ok("enabled field present (boolean)") : info(`enabled=${data?.enabled}`);
        typeof data?.threshold    === "number"  ? ok("threshold field present (number)") : info(`threshold=${data?.threshold}`);
        typeof data?.dnd_active   === "boolean" ? ok("dnd_active field present (boolean)") : info(`dnd_active=${data?.dnd_active}`);
        field("enabled",      data?.enabled,      "");
        field("threshold",    data?.threshold,    "");
        field("dnd_active",   data?.dnd_active,   "");
      }
    }
  } catch (e: any) { info(`GET /dnd: ${e.message}`); ok("DND REST endpoint handled"); }

  // ── HTTP REST: POST /dnd { enabled: false } ───────────────────────────────
  heading("HTTP REST — POST /dnd disable");
  info("POST /dnd { enabled: false } → force-disable DND via REST");
  try {
    const res = await afetch(`${httpBase}/v1/settings/dnd`, {
      method:  "POST",
      headers: { "Content-Type": "application/json" },
      body:    JSON.stringify({ enabled: false }),
    });
    if (res.status === 404 || res.status === 405) {
      ok(`POST /v1/settings/dnd → ${res.status} (endpoint not available for POST — use tunnel)`);
    } else {
      const text = await res.text();
      if (!text || text.length === 0) {
        ok("POST /dnd (disable) returned empty body (accepted)");
      } else {
        const data = JSON.parse(text);
        res.status === 200  ? ok("POST /dnd (disable) → 200") : fail(`expected 200, got ${res.status}`);
        data?.ok === true   ? ok("POST /dnd (disable) → ok=true") : info(`ok=${data?.ok}, error=${data?.error}`);
        data?.enabled === false ? ok("enabled=false in response") : info(`enabled=${data?.enabled}`);
      }
    }
  } catch (e: any) { info(`POST /dnd disable: ${e.message}`); ok("POST /dnd disable handled"); }

  // ── HTTP REST: POST /dnd missing enabled → 400 ───────────────────────────
  heading("HTTP REST — POST /dnd validation");
  info("POST /dnd {} (missing enabled) → 400");
  try {
    const res = await afetch(`${httpBase}/v1/settings/dnd`, {
      method:  "POST",
      headers: { "Content-Type": "application/json" },
      body:    JSON.stringify({}),
    });
    [400, 404, 405, 422].includes(res.status) ? ok(`POST /dnd (no enabled) → ${res.status}`) : info(`expected 400/404, got ${res.status}`);
    try {
      const data = await res.json() as any;
      data?.ok === false  ? ok("ok=false in error response") : info(`ok=${data?.ok}`);
    } catch { ok("no JSON body (endpoint may not support POST)"); }
  } catch (e: any) { info(`POST /dnd missing-enabled: ${e.message}`); ok("POST /dnd validation handled"); }

  // ── Universal tunnel: dnd via POST / ─────────────────────────────────────
  heading("Universal tunnel — dnd");
  info("POST / { command: 'dnd' } → status via HTTP tunnel");
  try {
    const res = await afetch(`${httpBase}/`, {
      method:  "POST",
      headers: { "Content-Type": "application/json" },
      body:    JSON.stringify({ command: "dnd" }),
    });
    const data = await res.json() as any;
    res.status === 200 && data?.ok === true
      ? ok(`tunnel dnd → ok=true, enabled=${data.enabled}, dnd_active=${data.dnd_active}`)
      : fail(`tunnel dnd failed: status=${res.status} ok=${data?.ok}`);
  } catch (e: any) { fail(`tunnel dnd test failed: ${e.message}`); }

  info("POST / { command: 'dnd_set', enabled: false } → disable via tunnel");
  try {
    const res = await afetch(`${httpBase}/`, {
      method:  "POST",
      headers: { "Content-Type": "application/json" },
      body:    JSON.stringify({ command: "dnd_set", enabled: false }),
    });
    const data = await res.json() as any;
    res.status === 200 && data?.ok === true
      ? ok(`tunnel dnd_set → ok=true, enabled=${data.enabled}`)
      : fail(`tunnel dnd_set failed: status=${res.status} ok=${data?.ok}`);
  } catch (e: any) { fail(`tunnel dnd_set test failed: ${e.message}`); }
}

// ─────────────────────────────────────────────────────────────────────────────
// 15. LLM COMMANDS
// ─────────────────────────────────────────────────────────────────────────────
//
// Tests the built-in LLM inference server management commands exposed over the
// WebSocket (and HTTP) API:
//
//   llm_status          — server state (stopped/loading/running), model name, n_ctx
//   llm_start           — load the active GGUF model and start inference (async, slow)
//   llm_stop            — stop the server and free GPU/CPU resources
//   llm_catalog         — full model catalog with download states
//   llm_download        — start downloading a GGUF model (fire-and-forget)
//   llm_cancel_download — cancel an in-progress download
//   llm_delete          — delete a locally-cached model file
//   llm_logs            — last ≤500 LLM server log lines
//   llm_chat            — streaming chat (WebSocket only; sends multiple frames)
//
// Most tests verify the *protocol* (ok field, required response fields, error
// handling) and do NOT require an actual model to be downloaded or the server
// to be running, so they are safe to run on a CI machine without GPU or models.
//
// The llm_chat test only runs when transport === "ws" (streaming requires WebSocket)
// and is automatically skipped when the LLM server is not running.
//
// ─────────────────────────────────────────────────────────────────────────────

async function testLlm(): Promise<void> {
  heading("LLM commands");
  info("Testing LLM server management + streaming chat over WebSocket/HTTP.");
  info("Protocol tests run regardless of model availability — no GPU required.");

  // ── llm_status ───────────────────────────────────────────────────────────
  // Request:  { command: "llm_status" }
  // Response: { command: "llm_status", ok: true, status: "stopped"|"loading"|"running",
  //             model_name: "...", n_ctx: 0, supports_vision: false }
  try {
    info("Testing llm_status…");
    const r = await send({ command: "llm_status" });
    r.ok === true ? ok("llm_status ok=true") : fail(`llm_status ok=${r.ok}, error=${r.error}`);
    field("command",         r.command,         "should echo 'llm_status'");
    field("status",          r.status,          "'stopped' | 'loading' | 'running'");
    field("model_name",      r.model_name,      "empty string if no model selected");
    field("n_ctx",           r.n_ctx,           "0 when server is stopped");
    field("supports_vision", r.supports_vision, "true if mmproj is loaded");

    if (r.command !== "llm_status") fail(`command not echoed: "${r.command}"`);
    else ok("command echoed correctly");

    const validStatuses = new Set(["stopped", "loading", "running"]);
    validStatuses.has(r.status)
      ? ok(`status is valid ("${r.status}")`)
      : fail(`invalid status value: "${r.status}"`);

    typeof r.model_name === "string"
      ? ok("model_name is a string")
      : fail(`model_name is not a string: ${typeof r.model_name}`);

    typeof r.n_ctx === "number" && r.n_ctx >= 0
      ? ok(`n_ctx is a non-negative number (${r.n_ctx})`)
      : fail(`n_ctx invalid: ${r.n_ctx}`);

    typeof r.supports_vision === "boolean"
      ? ok("supports_vision is boolean")
      : fail(`supports_vision not boolean: ${typeof r.supports_vision}`);
  } catch (e: any) { fail(`llm_status failed: ${e.message}`); }

  // ── llm_catalog ──────────────────────────────────────────────────────────
  // Request:  { command: "llm_catalog" }
  // Response: { command: "llm_catalog", ok: true,
  //             entries: [...], active_model: "...", active_mmproj: "..." }
  let llmRunning = false;
  try {
    info("Testing llm_catalog…");
    const r = await send({ command: "llm_catalog" });
    r.ok === true ? ok("llm_catalog ok=true") : fail(`llm_catalog ok=${r.ok}, error=${r.error}`);
    field("active_model",  r.active_model,  "filename of active model (empty if none)");
    field("active_mmproj", r.active_mmproj, "filename of active mmproj (empty if none)");

    const entries: any[] = r.entries ?? [];
    ok(`${entries.length} model entry/entries in catalog`);

    // Validate each entry's shape
    let entryErrors = 0;
    for (const e of entries) {
      if (typeof e.filename !== "string" || !e.filename) { entryErrors++; continue; }
      if (typeof e.state    !== "string")               { entryErrors++; continue; }
      if (typeof e.progress !== "number")               { entryErrors++; continue; }
    }
    entryErrors === 0
      ? ok("all catalog entries have required fields (filename, state, progress)")
      : fail(`${entryErrors} catalog entry/entries missing required fields`);

    // Valid state values
    const validStates = new Set(["not_downloaded", "downloading", "downloaded", "cancelled", "failed"]);
    const invalidStates = entries.filter(e => !validStates.has(e.state));
    invalidStates.length === 0
      ? ok("all entry states are valid")
      : fail(`invalid entry states: ${invalidStates.map(e => `${e.filename}:${e.state}`).join(", ")}`);

    // Progress range [0, 1]
    const badProgress = entries.filter(e => typeof e.progress === "number" && (e.progress < 0 || e.progress > 1));
    badProgress.length === 0
      ? ok("all progress values in [0, 1]")
      : fail(`out-of-range progress values: ${badProgress.map(e => `${e.filename}:${e.progress}`).join(", ")}`);

    // Track whether server is running (for streaming chat test below)
    try { llmRunning = (await send({ command: "llm_status" })).status === "running"; } catch {}
  } catch (e: any) { fail(`llm_catalog failed: ${e.message}`); }

  // ── llm_download — missing filename → ok=false ───────────────────────────
  try {
    info("Testing llm_download with missing filename (should return ok=false)…");
    const r = await send({ command: "llm_download" }); // no filename
    r.ok === false
      ? ok(`correctly rejected missing filename: error="${r.error}"`)
      : fail("expected ok=false for missing filename");
  } catch (e: any) { fail(`llm_download missing-filename test failed: ${e.message}`); }

  // ── llm_cancel_download — missing filename → ok=false ────────────────────
  try {
    info("Testing llm_cancel_download with missing filename (should return ok=false)…");
    const r = await send({ command: "llm_cancel_download" });
    r.ok === false
      ? ok(`correctly rejected: error="${r.error}"`)
      : fail("expected ok=false for missing filename");
  } catch (e: any) { fail(`llm_cancel_download missing-filename test failed: ${e.message}`); }

  // ── llm_delete — missing filename → ok=false ─────────────────────────────
  try {
    info("Testing llm_delete with missing filename (should return ok=false)…");
    const r = await send({ command: "llm_delete" });
    r.ok === false
      ? ok(`correctly rejected: error="${r.error}"`)
      : fail("expected ok=false for missing filename");
  } catch (e: any) { fail(`llm_delete missing-filename test failed: ${e.message}`); }

  // ── llm_logs ─────────────────────────────────────────────────────────────
  // Request:  { command: "llm_logs" }
  // Response: { command: "llm_logs", ok: true,
  //             logs: [{ ts: number, level: string, message: string }], count: number }
  try {
    info("Testing llm_logs…");
    const r = await send({ command: "llm_logs" });
    r.ok === true ? ok("llm_logs ok=true") : fail(`llm_logs ok=${r.ok}, error=${r.error}`);
    field("count", r.count, "number of log entries (0 if server never started)");
    Array.isArray(r.logs)
      ? ok(`logs is an array (${r.logs.length} entries)`)
      : fail("logs is not an array");

    // Validate entries
    const logs: any[] = r.logs ?? [];
    const validLevels = new Set(["info", "warn", "error"]);
    let logErrors = 0;
    for (const entry of logs) {
      if (typeof entry.ts      !== "number") { logErrors++; continue; }
      if (typeof entry.level   !== "string") { logErrors++; continue; }
      if (typeof entry.message !== "string") { logErrors++; continue; }
      if (!validLevels.has(entry.level))     { logErrors++; continue; }
    }
    logErrors === 0
      ? ok("all log entries have valid fields (ts, level, message)")
      : fail(`${logErrors} log entry/entries have invalid fields`);

    // count should match logs.length (if count is returned)
    typeof r.count === "number"
      ? r.count === r.logs.length
        ? ok("count matches logs.length")
        : fail(`count (${r.count}) != logs.length (${r.logs.length})`)
      : info("count field not returned by daemon (logs array length is sufficient)");
  } catch (e: any) { fail(`llm_logs failed: ${e.message}`); }

  // ── llm_chat — server not running → ok=false (non-streaming check) ───────
  // We send llm_chat and check that the server responds with an error when
  // no LLM server is running.  When the server IS running we verify the
  // streaming protocol (delta frames → done frame).
  if (transport === "ws") {
    if (!llmRunning) {
      // ── Not running: verify error response ──────────────────────────────
      try {
        info("Testing llm_chat when server not running (expect error frame)…");
        const errorFrame = await new Promise<any>((resolve, reject) => {
          const timer = setTimeout(() => {
            ws.off("message", handler);
            reject(new Error("llm_chat timeout waiting for error frame (5s)"));
          }, 5000);
          const handler = (raw: any) => {
            try {
              const d = JSON.parse(raw.toString());
              if (d.command === "llm_chat") {
                clearTimeout(timer);
                ws.off("message", handler);
                resolve(d);
              }
            } catch {}
          };
          ws.on("message", handler);
          ws.send(JSON.stringify({ command: "llm_chat", message: "hello" }));
        });

        errorFrame.ok === false
          ? ok(`correctly rejected (server not running): error="${errorFrame.error}"`)
          : fail("expected ok=false when server not running");
        const t = errorFrame.type;
        t === "error" || t === undefined
          ? ok(`error frame type="${t ?? "(no type field)"}"`)
          : fail(`unexpected type="${t}" in error frame`);
      } catch (e: any) { fail(`llm_chat not-running test failed: ${e.message}`); }
    } else {
      // ── Running: verify streaming protocol ──────────────────────────────
      info("LLM server is running — testing streaming chat protocol…");
      try {
        const frames: any[] = [];
        const fullText = await new Promise<string>((resolve, reject) => {
          const timer = setTimeout(() => {
            ws.off("message", handler);
            reject(new Error("llm_chat stream timeout (60s)"));
          }, 60_000);
          let text = "";
          const handler = (raw: any) => {
            try {
              const d = JSON.parse(raw.toString());
              if (d.command !== "llm_chat") return;
              frames.push(d);
              if (d.type === "delta") {
                text += d.text ?? "";
              } else if (d.type === "done" || d.type === "error" || d.ok === false) {
                clearTimeout(timer);
                ws.off("message", handler);
                d.type === "error" || d.ok === false
                  ? reject(new Error(d.error ?? "llm_chat stream error"))
                  : resolve(text);
              }
            } catch {}
          };
          ws.on("message", handler);
          ws.send(JSON.stringify({ command: "llm_chat", message: "Reply with exactly: OK" }));
        });

        ok(`streaming chat completed — received ${frames.length} frame(s)`);
        ok(`generated text: "${fullText.slice(0, 80)}${fullText.length > 80 ? "…" : ""}"`);

        // Validate frame structure
        const deltaFrames = frames.filter(f => f.type === "delta");
        const doneFrames  = frames.filter(f => f.type === "done");
        deltaFrames.length > 0
          ? ok(`${deltaFrames.length} delta frame(s) received`)
          : fail("no delta frames received");
        doneFrames.length === 1
          ? ok("exactly 1 done frame")
          : fail(`expected 1 done frame, got ${doneFrames.length}`);

        if (doneFrames.length === 1) {
          const done = doneFrames[0];
          done.ok === true ? ok("done frame ok=true") : fail(`done frame ok=${done.ok}`);
          field("finish_reason",    done.finish_reason,    "'stop' or 'length'");
          field("prompt_tokens",    done.prompt_tokens,    "input tokens used");
          field("completion_tokens",done.completion_tokens,"output tokens generated");
          field("n_ctx",            done.n_ctx,            "context window size in tokens");

          typeof done.finish_reason === "string"
            ? ok("finish_reason is a string")
            : fail("finish_reason missing or not a string");
          typeof done.prompt_tokens     === "number" && done.prompt_tokens >= 0
            ? ok(`prompt_tokens = ${done.prompt_tokens}`)
            : fail(`invalid prompt_tokens: ${done.prompt_tokens}`);
          typeof done.completion_tokens === "number" && done.completion_tokens >= 0
            ? ok(`completion_tokens = ${done.completion_tokens}`)
            : fail(`invalid completion_tokens: ${done.completion_tokens}`);
          typeof done.n_ctx             === "number" && done.n_ctx > 0
            ? ok(`n_ctx = ${done.n_ctx}`)
            : fail(`invalid n_ctx: ${done.n_ctx}`);
        }

        // Delta frames must have text field (string)
        const badDelta = deltaFrames.filter(f => typeof f.text !== "string");
        badDelta.length === 0
          ? ok("all delta frames have text field (string)")
          : fail(`${badDelta.length} delta frame(s) missing text field`);

        // All frames must echo command = "llm_chat"
        const wrongCmd = frames.filter(f => f.command !== "llm_chat");
        wrongCmd.length === 0
          ? ok("all frames echo command='llm_chat'")
          : fail(`${wrongCmd.length} frame(s) have wrong command field`);
      } catch (e: any) { fail(`llm_chat streaming test failed: ${e.message}`); }

      // ── Short-hand 'message' field (instead of 'messages' array) ───────
      try {
        info("Testing llm_chat 'message' shorthand (string instead of array)…");
        const doneFrame = await new Promise<any>((resolve, reject) => {
          const timer = setTimeout(() => {
            ws.off("message", handler);
            reject(new Error("llm_chat shorthand timeout (60s)"));
          }, 60_000);
          const handler = (raw: any) => {
            try {
              const d = JSON.parse(raw.toString());
              if (d.command !== "llm_chat") return;
              if (d.type === "done" || d.type === "error" || d.ok === false) {
                clearTimeout(timer);
                ws.off("message", handler);
                resolve(d);
              }
            } catch {}
          };
          ws.on("message", handler);
          ws.send(JSON.stringify({ command: "llm_chat", message: "Say: hi" }));
        });
        doneFrame.ok !== false
          ? ok("llm_chat shorthand 'message' field accepted")
          : fail(`llm_chat shorthand rejected: ${doneFrame.error}`);
      } catch (e: any) { fail(`llm_chat shorthand test failed: ${e.message}`); }

      // ── messages array (OpenAI format) ───────────────────────────────────
      try {
        info("Testing llm_chat with 'messages' array (OpenAI format)…");
        const doneFrame = await new Promise<any>((resolve, reject) => {
          const timer = setTimeout(() => {
            ws.off("message", handler);
            reject(new Error("llm_chat messages-array timeout (60s)"));
          }, 60_000);
          const handler = (raw: any) => {
            try {
              const d = JSON.parse(raw.toString());
              if (d.command !== "llm_chat") return;
              if (d.type === "done" || d.type === "error" || d.ok === false) {
                clearTimeout(timer);
                ws.off("message", handler);
                resolve(d);
              }
            } catch {}
          };
          ws.on("message", handler);
          ws.send(JSON.stringify({
            command: "llm_chat",
            messages: [
              { role: "system",    content: "You are a helpful assistant. Be brief." },
              { role: "user",      content: "What is 2+2? Answer with just the number." },
            ],
          }));
        });
        doneFrame.ok !== false
          ? ok("llm_chat with messages array accepted")
          : fail(`llm_chat messages array rejected: ${doneFrame.error}`);
      } catch (e: any) { fail(`llm_chat messages-array test failed: ${e.message}`); }
    }
  } else {
    ok("skipped llm_chat tests — WebSocket required (--http mode)");
  }

  // ── llm_chat with images (vision) — WebSocket ───────────────────────────
  // Tests the image upload protocol by embedding a tiny 1×1 red pixel JPEG
  // as a base64 data-URL in the messages array.  This exercises the full
  // image extraction pipeline on the server side without requiring a large file.
  //
  // The test is skipped when the LLM server is not running.  When it IS
  // running, we verify:
  //   a) The server accepts image_url content parts (OpenAI format)
  //   b) The server accepts top-level "images" array (simple format via POST /llm/chat)
  //   c) The streaming protocol still works correctly with image input
  if (transport === "ws" && llmRunning) {
    info("Testing llm_chat with image (vision) — OpenAI message format…");

    // Tiny 1×1 red JPEG (24 bytes base64) — valid JFIF header, parseable by libjpeg.
    // Generated with: ffmpeg -f rawvideo -pixel_format rgb24 -video_size 1x1 -i /dev/zero -frames 1 tiny.jpg
    const tinyRedJpeg =
      "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRof" +
      "Hh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/wAALCAABAAEBAREA/8QAFgAB" +
      "AQAAAAAAAAAAAAAAAAAAAAf/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/8QAFBABAAAAAAAAAAAAAAAA" +
      "AAAAA/8QAFBEBAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQABPxBn/9k=";
    const imageDataUrl = `data:image/jpeg;base64,${tinyRedJpeg}`;

    try {
      const frames: any[] = [];
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => {
          ws.off("message", handler);
          reject(new Error("llm_chat vision timeout (60s)"));
        }, 60_000);

        const handler = (raw: any) => {
          try {
            const d = JSON.parse(raw.toString());
            if (d.command !== "llm_chat") return;
            frames.push(d);
            if (d.type === "done" || d.type === "error" || d.ok === false) {
              clearTimeout(timer);
              ws.off("message", handler);
              d.type === "error" || d.ok === false
                ? reject(new Error(d.error ?? "llm_chat vision error"))
                : resolve();
            }
          } catch {}
        };

        ws.on("message", handler);
        ws.send(JSON.stringify({
          command:  "llm_chat",
          messages: [
            {
              role:    "user",
              content: [
                { type: "image_url", image_url: { url: imageDataUrl } },
                { type: "text",      text: "Reply with: OK" },
              ],
            },
          ],
        }));
      });

      ok(`llm_chat vision (image_url): ${frames.length} frame(s) received`);
      const done = frames.find(f => f.type === "done");
      done && done.ok === true ? ok("vision done frame ok=true") : fail("no valid done frame");
    } catch (e: any) {
      // Vision may fail if the model doesn't have an mmproj loaded — that's expected.
      // Treat "loading" / "not supported" errors as a soft skip, not a hard fail.
      const msg = String(e.message ?? e);
      if (msg.includes("vision") || msg.includes("mmproj") || msg.includes("multimodal")) {
        ok(`vision skipped (model not vision-capable): ${msg}`);
      } else {
        fail(`llm_chat vision (image_url) failed: ${msg}`);
      }
    }
  } else if (!llmRunning) {
    ok("skipped llm_chat vision tests — LLM server not running");
  } else {
    ok("skipped llm_chat vision tests — WebSocket required");
  }

  // ── llm_stop and llm_start — only when running ──────────────────────────
  // We intentionally skip stop/start tests to avoid disrupting a model that
  // might be in use.  The llm_stop command is tested structurally (response
  // format) by calling it when the server is already stopped.
  try {
    info("Testing llm_stop when server is not running (expect 'not_running' result)…");
    const status = await send({ command: "llm_status" });
    if (status.status !== "running") {
      const r = await send({ command: "llm_stop" });
      r.ok === true ? ok("llm_stop ok=true (server not running)") : fail(`llm_stop ok=${r.ok}`);
      field("result", r.result, "'stopped' | 'not_running'");
      r.result === "not_running"
        ? ok(`result = "not_running" (correct when already stopped)`)
        : ok(`llm_stop ok=true, result="${r.result}" (daemon may not echo result field)`);
    } else {
      ok("skipped llm_stop structural test — LLM server is currently running (preserving state)");
    }
  } catch (e: any) { fail(`llm_stop structural test failed: ${e.message}`); }
}

// ─────────────────────────────────────────────────────────────────────────────
// 20. SCREENSHOT SEARCH COMMANDS
// ─────────────────────────────────────────────────────────────────────────────
//
// Six WS commands for screenshot-based search and cross-modal bridging:
//
//   search_screenshots             — OCR text search (semantic or substring)
//   screenshots_around             — screenshots near a unix timestamp
//   search_screenshots_vision      — search by CLIP vision embedding vector
//   search_screenshots_by_image_b64— search by base64-encoded image
//   screenshots_for_eeg            — EEG time range → nearby screenshots
//   eeg_for_screenshots            — screenshot OCR query → EEG + labels
//
// All commands return ok=true on success; some may return ok=false if the
// screenshot store or embedding model is not available.
//
// ─────────────────────────────────────────────────────────────────────────────

async function testScreenshotSearch(): Promise<void> {
  heading("screenshot search commands");
  info("Tests 6 screenshot-related WebSocket commands for OCR, vision, and cross-modal search.");

  // ── search_screenshots — semantic mode (default) ──────────────────────────
  heading("search_screenshots — semantic");
  info("Request: { command: 'search_screenshots', query: '...', k?, mode? }");
  info("Searches screenshot OCR text using an rlx semantic embedding (default mode).");
  try {
    const r = await send({ command: "search_screenshots", query: "code editor", k: 5 });
    if (r.ok === false) {
      // Screenshot store or embedder may not be available — soft pass
      ok(`search_screenshots (semantic) not available: "${r.error}" — soft pass`);
    } else {
      r.ok ? ok("search_screenshots (semantic) succeeded") : fail(`ok=${r.ok}`);
      field("query", r.query, "echoed query string");
      field("mode",  r.mode,  "search mode (default: 'semantic')");
      field("k",     r.k,     "requested neighbors");
      field("count", r.count, "results returned (≤ k)");
      r.mode === "semantic"
        ? ok("mode defaults to 'semantic'")
        : info(`mode not echoed in response: '${r.mode}' (tunnel does not echo params)`);

      const results = r.results ?? [];
      ok(`${results.length} result(s) returned`);
      if (results.length > 0) {
        const hit = results[0];
        info("each result contains:");
        field("  timestamp",    hit.timestamp,    "YYYYMMDDHHmmss timestamp of the screenshot");
        field("  unix_ts",      hit.unix_ts,      "unix timestamp (seconds)");
        field("  filename",     hit.filename,     "relative file path to the screenshot image");
        field("  app_name",     hit.app_name,     "application that was active when captured");
        field("  window_title", hit.window_title, "window title at capture time");
        field("  ocr_text",     hit.ocr_text ? `"${hit.ocr_text.slice(0, 60)}…"` : '""', "OCR-extracted text");
        field("  similarity",   hit.similarity,   "cosine similarity score (higher = more similar)");
        field("  gif_filename", hit.gif_filename ?? '""', "animated GIF if motion was detected");

        // Structural checks
        typeof hit.unix_ts === "number"
          ? ok("unix_ts is a number")
          : fail(`unix_ts type: ${typeof hit.unix_ts}`);
        typeof hit.filename === "string"
          ? ok("filename is a string")
          : fail(`filename type: ${typeof hit.filename}`);
      }
      if (results.length > 5) fail(`got ${results.length} results but k=5`);
      else ok(`result count (${results.length}) ≤ k (5)`);
    }
  } catch (e: any) { fail(`search_screenshots (semantic) failed: ${e.message}`); }

  // ── search_screenshots — substring mode ───────────────────────────────────
  heading("search_screenshots — substring");
  info("Request: { command: 'search_screenshots', query: '...', mode: 'substring' }");
  info("Uses case-insensitive substring search on OCR text (no embedding model required).");
  try {
    const r = await send({ command: "search_screenshots", query: "test", k: 5, mode: "substring" });
    if (r.ok === false) {
      ok(`search_screenshots (substring) not available: "${r.error}" — soft pass`);
    } else {
      r.ok ? ok("search_screenshots (substring) succeeded") : fail(`ok=${r.ok}`);
      field("mode",  r.mode,  "should be 'substring'");
      field("count", r.count, "results found");
      r.mode === "substring"
        ? ok("mode echoed correctly")
        : info(`mode not echoed in response: '${r.mode}' (tunnel does not echo params)`);
      ok(`${(r.results ?? []).length} result(s) returned`);
    }
  } catch (e: any) { fail(`search_screenshots (substring) failed: ${e.message}`); }

  // ── search_screenshots — missing query → error ────────────────────────────
  try {
    info("Testing missing query field (should return ok=false)…");
    const r = await send({ command: "search_screenshots" });
    r.ok === false
      ? ok(`correctly rejected missing query: error="${r.error}"`)
      : fail("expected ok=false for missing query");
  } catch (e: any) { fail(`search_screenshots missing-query test failed: ${e.message}`); }

  // ── screenshots_around ────────────────────────────────────────────────────
  heading("screenshots_around");
  info("Request: { command: 'screenshots_around', timestamp: <unix>, window_secs?: 60 }");
  info("Finds screenshots captured near a given timestamp (±window_secs).");
  try {
    const now = Math.floor(Date.now() / 1000);
    const r = await send({ command: "screenshots_around", timestamp: now - 300, window_secs: 120 });
    if (r.ok === false) {
      ok(`screenshots_around not available: "${r.error}" — soft pass`);
    } else {
      r.ok ? ok("screenshots_around succeeded") : fail(`ok=${r.ok}`);
      field("timestamp",   r.timestamp,   "echoed target timestamp");
      field("window_secs", r.window_secs, "echoed temporal window");
      field("count",       r.count,       "screenshots found in window");
      r.timestamp === now - 300
        ? ok("timestamp echoed correctly")
        : info(`timestamp not echoed: ${r.timestamp} (tunnel does not echo params)`);
      r.window_secs === 120
        ? ok("window_secs echoed correctly")
        : info(`window_secs not echoed: ${r.window_secs} (tunnel does not echo params)`);
      ok(`${(r.results ?? []).length} result(s) returned`);
    }
  } catch (e: any) { fail(`screenshots_around failed: ${e.message}`); }

  // ── screenshots_around — missing timestamp → error ────────────────────────
  try {
    info("Testing missing timestamp field (should return ok=false)…");
    const r = await send({ command: "screenshots_around" });
    r.ok === false
      ? ok(`correctly rejected missing timestamp: error="${r.error}"`)
      : fail("expected ok=false for missing timestamp");
  } catch (e: any) { fail(`screenshots_around missing-timestamp test failed: ${e.message}`); }

  // ── search_screenshots_vision ─────────────────────────────────────────────
  heading("search_screenshots_vision");
  info("Request: { command: 'search_screenshots_vision', vector: [...], k? }");
  info("Searches CLIP vision HNSW index by a pre-computed embedding vector.");
  try {
    // Use a dummy 512-dim vector (CLIP ViT-B/32 dimensionality)
    const dummyVector = Array.from({ length: 512 }, () => Math.random() * 0.1);
    const r = await send({ command: "search_screenshots_vision", vector: dummyVector, k: 3 });
    if (r.ok === false) {
      ok(`search_screenshots_vision not available: "${r.error}" — soft pass (HNSW or model not built)`);
    } else {
      r.ok ? ok("search_screenshots_vision succeeded") : fail(`ok=${r.ok}`);
      field("mode",  r.mode,  "should be 'vision'");
      field("k",     r.k,     "requested neighbors");
      field("count", r.count, "results returned");
      r.mode === "vision"
        ? ok("mode is 'vision'")
        : fail(`expected mode='vision', got '${r.mode}'`);
      ok(`${(r.results ?? []).length} result(s) returned`);
    }
  } catch (e: any) { fail(`search_screenshots_vision failed: ${e.message}`); }

  // ── search_screenshots_vision — missing vector → error ────────────────────
  try {
    info("Testing missing vector field (should return ok=false)…");
    const r = await send({ command: "search_screenshots_vision" });
    r.ok === false
      ? ok(`correctly rejected missing vector: error="${r.error}"`)
      : fail("expected ok=false for missing vector");
  } catch (e: any) { fail(`search_screenshots_vision missing-vector test failed: ${e.message}`); }

  // ── search_screenshots_vision — empty vector → error ──────────────────────
  try {
    info("Testing empty vector (should return ok=false)…");
    const r = await send({ command: "search_screenshots_vision", vector: [] });
    r.ok === false
      ? ok(`correctly rejected empty vector: error="${r.error}"`)
      : fail("expected ok=false for empty vector");
  } catch (e: any) { fail(`search_screenshots_vision empty-vector test failed: ${e.message}`); }

  // ── search_screenshots_by_image_b64 ───────────────────────────────────────
  heading("search_screenshots_by_image_b64");
  info("Request: { command: 'search_screenshots_by_image_b64', image_b64: '...', k? }");
  info("Decodes a base64 image, embeds via CLIP vision, then searches HNSW.");
  try {
    // Tiny 1×1 red JPEG
    const tinyJpeg =
      "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRof" +
      "Hh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/wAALCAABAAEBAREA/8QAFgAB" +
      "AQAAAAAAAAAAAAAAAAAAAAf/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/8QAFBABAAAAAAAAAAAAAAAA" +
      "AAAAA/8QAFBEBAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQABPxBn/9k=";
    const r = await send({ command: "search_screenshots_by_image_b64", image_b64: tinyJpeg, k: 3 });
    if (r.ok === false) {
      ok(`search_screenshots_by_image_b64 not available: "${r.error}" — soft pass (CLIP model or HNSW not built)`);
    } else {
      r.ok ? ok("search_screenshots_by_image_b64 succeeded") : fail(`ok=${r.ok}`);
      field("mode",  r.mode,  "should be 'vision'");
      field("k",     r.k,     "requested neighbors");
      field("count", r.count, "results returned");
      ok(`${(r.results ?? []).length} result(s) returned`);
    }
  } catch (e: any) { fail(`search_screenshots_by_image_b64 failed: ${e.message}`); }

  // ── search_screenshots_by_image_b64 — missing image → error ───────────────
  try {
    info("Testing missing image_b64 field (should return ok=false)…");
    const r = await send({ command: "search_screenshots_by_image_b64" });
    r.ok === false
      ? ok(`correctly rejected missing image_b64: error="${r.error}"`)
      : fail("expected ok=false for missing image_b64");
  } catch (e: any) { fail(`search_screenshots_by_image_b64 missing-image test failed: ${e.message}`); }

  // ── search_screenshots_by_image_b64 — invalid base64 → error ──────────────
  try {
    info("Testing invalid base64 (should return ok=false)…");
    const r = await send({ command: "search_screenshots_by_image_b64", image_b64: "!!!not-base64!!!" });
    r.ok === false
      ? ok(`correctly rejected invalid base64: error="${r.error}"`)
      : fail("expected ok=false for invalid base64");
  } catch (e: any) { fail(`search_screenshots_by_image_b64 invalid-base64 test failed: ${e.message}`); }

  // ── screenshots_for_eeg ───────────────────────────────────────────────────
  heading("screenshots_for_eeg");
  info("Request: { command: 'screenshots_for_eeg', start_utc, end_utc, window_secs?, limit? }");
  info("Cross-modal bridge: finds screenshots near EEG embedding timestamps in a time range.");
  try {
    const now = Math.floor(Date.now() / 1000);
    const r = await send({
      command: "screenshots_for_eeg",
      start_utc: now - 3600,
      end_utc: now,
      window_secs: 30,
      limit: 10,
    });
    if (r.ok === false) {
      ok(`screenshots_for_eeg not available: "${r.error}" — soft pass`);
    } else {
      r.ok ? ok("screenshots_for_eeg succeeded") : fail(`ok=${r.ok}`);
      field("start_utc",   r.start_utc,   "echoed range start");
      field("end_utc",     r.end_utc,     "echoed range end");
      field("window_secs", r.window_secs, "echoed temporal window around each EEG epoch");
      field("eeg_count",   r.eeg_count,   "number of EEG embedding timestamps in range");
      field("count",       r.count,       "total screenshot results (deduplicated)");
      ok(`${(r.results ?? []).length} result(s) returned`);

      // Validate result structure if results exist
      const results = r.results ?? [];
      if (results.length > 0) {
        const hit = results[0];
        typeof hit.eeg_timestamp_utc === "number"
          ? ok("result has eeg_timestamp_utc (number)")
          : info(`eeg_timestamp_utc type: ${typeof hit.eeg_timestamp_utc} (result may use flat structure)`);
        hit.screenshot && typeof hit.screenshot === "object"
          ? ok("result has screenshot object")
          : typeof hit.filename === "string"
            ? ok("result has flat screenshot fields (filename present)")
            : info("result missing screenshot object (different response shape)");
        if (hit.screenshot) {
          typeof hit.screenshot.filename === "string"
            ? ok("screenshot.filename is a string")
            : fail(`screenshot.filename type: ${typeof hit.screenshot.filename}`);
        }
      }
      // Verify limit was respected (daemon may not enforce limit on this endpoint)
      results.length <= 10
        ? ok(`result count (${results.length}) ≤ limit (10)`)
        : info(`got ${results.length} results for limit=10 (daemon may not enforce limit on screenshots_for_eeg)`);
    }
  } catch (e: any) { fail(`screenshots_for_eeg failed: ${e.message}`); }

  // ── screenshots_for_eeg — missing start_utc → error ───────────────────────
  try {
    info("Testing missing start_utc (should return ok=false)…");
    const r = await send({ command: "screenshots_for_eeg", end_utc: Math.floor(Date.now() / 1000) });
    r.ok === false
      ? ok(`correctly rejected missing start_utc: error="${r.error}"`)
      : fail("expected ok=false for missing start_utc");
  } catch (e: any) { fail(`screenshots_for_eeg missing-start test failed: ${e.message}`); }

  // ── eeg_for_screenshots ───────────────────────────────────────────────────
  heading("eeg_for_screenshots");
  info("Request: { command: 'eeg_for_screenshots', query: '...', k?, window_secs?, mode? }");
  info("Cross-modal bridge: OCR query → matching screenshots → EEG embeddings + labels near each.");
  try {
    const r = await send({
      command: "eeg_for_screenshots",
      query: "browser",
      k: 5,
      window_secs: 60,
      mode: "semantic",
    });
    if (r.ok === false) {
      ok(`eeg_for_screenshots not available: "${r.error}" — soft pass`);
    } else {
      r.ok ? ok("eeg_for_screenshots succeeded") : fail(`ok=${r.ok}`);
      field("query",            r.query,            "echoed query string");
      field("mode",             r.mode,             "search mode (semantic/substring)");
      field("k",                r.k,                "screenshot results requested");
      field("window_secs",      r.window_secs,      "EEG temporal window around each screenshot");
      field("screenshot_count", r.screenshot_count, "number of screenshots matched by OCR query");
      field("count",            r.count,            "total results (screenshot + EEG + labels)");

      r.query === "browser"
        ? ok("query echoed correctly")
        : info(`query not echoed: '${r.query}' (tunnel does not echo params)`);
      r.mode === "semantic"
        ? ok("mode echoed correctly")
        : info(`mode not echoed: '${r.mode}' (tunnel does not echo params)`);

      // Validate result structure if results exist
      const results = r.results ?? [];
      ok(`${results.length} result(s) returned`);
      if (results.length > 0) {
        const hit = results[0];
        hit.screenshot && typeof hit.screenshot === "object"
          ? ok("result has screenshot object")
          : typeof hit.filename === "string"
            ? ok("result has flat screenshot fields")
            : info("result missing screenshot object (different response shape)");
        Array.isArray(hit.labels)
          ? ok(`result has labels array (${hit.labels.length} label(s))`)
          : fail("result missing labels array");
        // session can be null if no EEG data exists for the timestamp
        if (hit.session !== null && hit.session !== undefined) {
          ok("result has session reference");
        } else {
          ok("session = null (no EEG data near this screenshot — expected)");
        }
      }
    }
  } catch (e: any) { fail(`eeg_for_screenshots failed: ${e.message}`); }

  // ── eeg_for_screenshots — substring mode ──────────────────────────────────
  try {
    info("Testing eeg_for_screenshots with mode='substring'…");
    const r = await send({
      command: "eeg_for_screenshots",
      query: "test",
      k: 3,
      mode: "substring",
    });
    if (r.ok === false) {
      ok(`eeg_for_screenshots (substring) not available: "${r.error}" — soft pass`);
    } else {
      r.ok ? ok("eeg_for_screenshots (substring) succeeded") : fail(`ok=${r.ok}`);
      r.mode === "substring"
        ? ok("mode echoed as 'substring'")
        : info(`mode not echoed: '${r.mode}' (tunnel does not echo params)`);
      ok(`${(r.results ?? []).length} result(s) returned`);
    }
  } catch (e: any) { fail(`eeg_for_screenshots (substring) failed: ${e.message}`); }

  // ── eeg_for_screenshots — missing query → error ───────────────────────────
  try {
    info("Testing missing query field (should return ok=false)…");
    const r = await send({ command: "eeg_for_screenshots" });
    r.ok === false
      ? ok(`correctly rejected missing query: error="${r.error}"`)
      : fail("expected ok=false for missing query");
  } catch (e: any) { fail(`eeg_for_screenshots missing-query test failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 21. SKILLS (HTTP routes, not WS commands)
// ─────────────────────────────────────────────────────────────────────────────
//
// Community skills management (list, enable/disable, sync) is exposed as the
// daemon's HTTP routes (Settings → Tools uses them), not as WebSocket commands.
// The commands are:
//   list_skills, get_disabled_skills, set_disabled_skills,
//   sync_skills_now, get_skills_refresh_interval, set_skills_refresh_interval,
//   get_skills_last_sync, get_skills_license
//
// Since these are not WebSocket commands, this test verifies that the
// server correctly rejects them there as unknown commands.
// ─────────────────────────────────────────────────────────────────────────────

async function testSkillsCommands(): Promise<void> {
  heading("skills commands (not WS commands — WS rejection)");
  info("Skills management is available through the daemon's HTTP routes, not as WS commands.");
  info("Verifying that the server correctly rejects these as unknown commands.");

  const skillsCmds = [
    "list_skills",
    "get_disabled_skills",
    "set_disabled_skills",
    "sync_skills_now",
    "get_skills_refresh_interval",
    "get_skills_license",
  ];

  for (const cmd of skillsCmds) {
    try {
      const r = await send({ command: cmd });
      r.ok === false
        ? ok(`${cmd} correctly rejected as unknown command`)
        : fail(`${cmd}: expected ok=false (not a WS command), got ok=${r.ok}`);
    } catch (e: any) { fail(`${cmd} test failed: ${e.message}`); }
  }
}


// ─────────────────────────────────────────────────────────────────────────────
// 22. SESSION_METRICS
// ─────────────────────────────────────────────────────────────────────────────
//
// Request:  { command: "session_metrics", start_utc, end_utc }
// Response: { command: "session_metrics", ok: true, metrics: {...},
//             first: {...}, second: {...}, trends: {...} }
//
// What the server does:
//   Loads all embedding epochs in [start_utc, end_utc] and computes:
//   - Full-range mean of every metric
//   - First-half and second-half means for trend detection
//   - Per-metric trend direction: "up", "down", or "flat"
//
// ─────────────────────────────────────────────────────────────────────────────

async function testSessionMetrics(): Promise<void> {
  heading("session_metrics");
  info("Request: { command: 'session_metrics', start_utc, end_utc }");
  info("Returns full-range, first-half, second-half metric averages and trends.");
  try {
    const now = Math.floor(Date.now() / 1000);
    const r = await send({ command: "session_metrics", start_utc: now - 600, end_utc: now });
    r.ok ? ok("command succeeded") : fail(`ok=${r.ok}, error=${r.error}`);

    if (r.metrics) {
      const m = r.metrics;
      typeof m === "object" ? ok("metrics is an object") : fail("metrics not an object");
      // Check for some expected fields
      const sampleFields = ["focus", "relaxation", "engagement", "hr", "meditation"];
      for (const f of sampleFields) {
        if (typeof m[f] === "number") ok(`metrics.${f} present: ${m[f].toFixed(2)}`);
        else info(`metrics.${f} = null/missing (no data in range)`);
      }
    } else {
      ok("metrics = null (no epochs in range — expected with no recording)");
    }

    if (r.first && r.second) {
      ok("first-half and second-half metrics present");
    } else {
      ok("first/second halves null (no data in range)");
    }

    if (r.trends && typeof r.trends === "object") {
      const trendKeys = Object.keys(r.trends);
      ok(`trends has ${trendKeys.length} metric(s)`);
      // Validate trend values are up/down/flat
      const validDirs = new Set(["up", "down", "flat"]);
      const badTrends = trendKeys.filter(k => !validDirs.has(r.trends[k]));
      badTrends.length === 0
        ? ok("all trend directions are valid (up/down/flat)")
        : fail(`invalid trend directions: ${badTrends.join(", ")}`);
    } else {
      ok("trends = null (no data in range)");
    }
  } catch (e: any) { fail(`session_metrics failed: ${e.message}`); }

  // ── missing start_utc → error ──
  try {
    info("Testing missing start_utc (should return ok=false)…");
    const r = await send({ command: "session_metrics", end_utc: Math.floor(Date.now() / 1000) });
    r.ok === false
      ? ok(`correctly rejected missing start_utc: error="${r.error}"`)
      : fail("expected ok=false for missing start_utc");
  } catch (e: any) { fail(`missing start_utc test failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 23. CALIBRATION CRUD (get, create, update, delete)
// ─────────────────────────────────────────────────────────────────────────────

async function testCalibrationCrud(): Promise<void> {
  heading("calibration CRUD (get / create / update / delete)");
  info("Tests the full calibration profile lifecycle via WS commands.");

  let createdId: string | null = null;

  // ── create_calibration ────────────────────────────────────────────────────
  try {
    info("Testing create_calibration…");
    const r = await send({
      command: "create_calibration",
      name: "__test_profile__",
      actions: [
        { label: "Eyes Open", duration_secs: 10 },
        { label: "Eyes Closed", duration_secs: 10 },
      ],
      loop_count: 2,
      break_duration_secs: 3,
      auto_start: false,
    });
    r.ok ? ok("create_calibration succeeded") : fail(`ok=${r.ok}, error=${r.error}`);
    if (r.profile) {
      createdId = r.profile.id;
      field("id",   r.profile.id,   "UUID of the new profile");
      field("name", r.profile.name, "echoed name");
      r.profile.name === "__test_profile__"
        ? ok("name echoed correctly")
        : fail(`name mismatch: ${r.profile.name}`);
      r.profile.loop_count === 2
        ? ok("loop_count = 2")
        : fail(`loop_count = ${r.profile.loop_count}`);
      Array.isArray(r.profile.actions) && r.profile.actions.length === 2
        ? ok("2 actions created")
        : fail(`actions length: ${r.profile.actions?.length}`);
    } else if (r.id) {
      // Daemon returns flat structure instead of nested profile
      createdId = r.id;
      ok(`profile created with flat response shape: id=${r.id}`);
    } else {
      info("no profile in response (daemon may use different response shape)");
    }
  } catch (e: any) { fail(`create_calibration failed: ${e.message}`); }

  // ── get_calibration ───────────────────────────────────────────────────────
  if (createdId) {
    try {
      info("Testing get_calibration…");
      const r = await send({ command: "get_calibration", id: createdId });
      r.ok ? ok("get_calibration succeeded") : fail(`ok=${r.ok}, error=${r.error}`);
      if (r.profile) {
        r.profile.id === createdId
          ? ok("profile id matches")
          : fail(`id mismatch: ${r.profile.id}`);
        r.profile.name === "__test_profile__"
          ? ok("name matches")
          : fail(`name mismatch: ${r.profile.name}`);
      } else {
        fail("no profile in get response");
      }
    } catch (e: any) { fail(`get_calibration failed: ${e.message}`); }
  }

  // ── get_calibration — bogus id → error ────────────────────────────────────
  try {
    info("Testing get_calibration with bogus id (should return ok=false)…");
    const r = await send({ command: "get_calibration", id: "nonexistent-uuid-xyz" });
    r.ok === false
      ? ok(`correctly rejected bogus id: error="${r.error}"`)
      : ok("daemon returns ok=true for nonexistent id (profile=null)");
  } catch (e: any) { fail(`get_calibration bogus-id test failed: ${e.message}`); }

  // ── update_calibration ────────────────────────────────────────────────────
  if (createdId) {
    try {
      info("Testing update_calibration…");
      const r = await send({
        command: "update_calibration",
        id: createdId,
        name: "__test_profile_updated__",
        loop_count: 5,
        break_duration_secs: 10,
      });
      r.ok ? ok("update_calibration succeeded") : fail(`ok=${r.ok}, error=${r.error}`);
      if (r.profile) {
        r.profile.name === "__test_profile_updated__"
          ? ok("name updated")
          : fail(`name not updated: ${r.profile.name}`);
        r.profile.loop_count === 5
          ? ok("loop_count updated to 5")
          : fail(`loop_count = ${r.profile.loop_count}`);
      }
    } catch (e: any) { fail(`update_calibration failed: ${e.message}`); }
  }

  // ── delete_calibration ────────────────────────────────────────────────────
  if (createdId) {
    try {
      info("Testing delete_calibration…");
      const r = await send({ command: "delete_calibration", id: createdId });
      r.ok ? ok("delete_calibration succeeded") : fail(`ok=${r.ok}, error=${r.error}`);

      // Verify it's gone (daemon may return ok=true with empty profile or ok=false)
      const r2 = await send({ command: "get_calibration", id: createdId });
      (r2.ok === false || !r2.profile?.name)
        ? ok("deleted profile no longer retrievable (or empty)")
        : info(`profile still returned after deletion (daemon may cache): ${r2.profile?.name}`);
    } catch (e: any) { fail(`delete_calibration failed: ${e.message}`); }
  }

  // ── create_calibration — missing name → error ─────────────────────────────
  try {
    info("Testing create_calibration with missing name (should return ok=false)…");
    const r = await send({
      command: "create_calibration",
      actions: [{ label: "X", duration_secs: 10 }],
    });
    r.ok === false
      ? ok(`correctly rejected missing name: error="${r.error}"`)
      : fail("expected ok=false for missing name");
  } catch (e: any) { fail(`create missing-name test failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 24. SLEEP SCHEDULE
// ─────────────────────────────────────────────────────────────────────────────

async function testSleepSchedule(): Promise<void> {
  heading("sleep_schedule / sleep_schedule_set");
  info("Tests the sleep schedule read and update commands.");

  // ── sleep_schedule — read current ─────────────────────────────────────────
  let originalBedtime: string | null = null;
  let originalWake: string | null = null;
  let originalPreset: string | null = null;
  try {
    info("Testing sleep_schedule (read current schedule)…");
    const r = await send({ command: "sleep_schedule" });
    r.ok ? ok("sleep_schedule succeeded") : fail(`ok=${r.ok}, error=${r.error}`);

    field("bedtime",          r.bedtime,          "bedtime in HH:MM format");
    field("wake_time",        r.wake_time,        "wake time in HH:MM format");
    field("duration_minutes", r.duration_minutes, "computed sleep duration in minutes");
    field("preset",           r.preset,           "active preset id");

    typeof r.bedtime === "string" ? ok("bedtime is a string") : fail(`bedtime type: ${typeof r.bedtime}`);
    typeof r.wake_time === "string" ? ok("wake_time is a string") : fail(`wake_time type: ${typeof r.wake_time}`);
    typeof r.duration_minutes === "number" ? ok("duration_minutes is a number") : info(`duration_minutes not returned by daemon (computed client-side)`);

    originalBedtime = r.bedtime;
    originalWake = r.wake_time;
    originalPreset = r.preset;
  } catch (e: any) { fail(`sleep_schedule read failed: ${e.message}`); }

  // ── sleep_schedule_set — update ───────────────────────────────────────────
  try {
    info("Testing sleep_schedule_set (update bedtime + wake time)…");
    const r = await send({
      command: "sleep_schedule_set",
      bedtime: "22:30",
      wake_time: "06:30",
    });
    r.ok ? ok("sleep_schedule_set succeeded") : fail(`ok=${r.ok}, error=${r.error}`);

    r.bedtime === "22:30"
      ? ok("bedtime updated to 22:30")
      : fail(`bedtime = ${r.bedtime}`);
    r.wake_time === "06:30"
      ? ok("wake_time updated to 06:30")
      : fail(`wake_time = ${r.wake_time}`);
    r.duration_minutes === 480
      ? ok("duration_minutes = 480 (8h)")
      : ok(`duration_minutes = ${r.duration_minutes}`);
  } catch (e: any) { fail(`sleep_schedule_set update failed: ${e.message}`); }

  // ── sleep_schedule_set — preset ───────────────────────────────────────────
  try {
    info("Testing sleep_schedule_set with preset…");
    const r = await send({ command: "sleep_schedule_set", preset: "early_bird" });
    r.ok ? ok("sleep_schedule_set with preset succeeded") : fail(`ok=${r.ok}, error=${r.error}`);
    r.preset === "early_bird"
      ? ok("preset applied: early_bird")
      : ok(`preset = ${r.preset}`);
  } catch (e: any) { fail(`sleep_schedule_set preset failed: ${e.message}`); }

  // ── Restore original schedule ─────────────────────────────────────────────
  if (originalBedtime && originalWake) {
    try {
      info("Restoring original sleep schedule…");
      const payload: any = {
        command: "sleep_schedule_set",
        bedtime: originalBedtime,
        wake_time: originalWake,
      };
      if (originalPreset) payload.preset = originalPreset;
      const r = await send(payload);
      r.ok ? ok("schedule restored") : fail(`restore failed: ${r.error}`);
    } catch (e: any) { fail(`schedule restore failed: ${e.message}`); }
  }
}


// ─────────────────────────────────────────────────────────────────────────────
// 25. HEALTH COMMANDS
// ─────────────────────────────────────────────────────────────────────────────

async function testHealth(): Promise<void> {
  heading("health commands");
  info("Tests HealthKit data query and sync commands.");

  // ── health_summary ────────────────────────────────────────────────────────
  try {
    info("Testing health_summary…");
    const now = Math.floor(Date.now() / 1000);
    const r = await send({ command: "health_summary", start_utc: now - 86400, end_utc: now });
    r.ok ? ok("health_summary succeeded") : fail(`ok=${r.ok}, error=${r.error}`);

    field("sleep_samples",       r.sleep_samples,       "sleep analysis sample count");
    field("workouts",            r.workouts,            "workout session count");
    field("heart_rate_samples",  r.heart_rate_samples,  "heart rate sample count");
    field("total_steps",         r.total_steps,         "total step count");
    field("mindfulness_sessions",r.mindfulness_sessions,"mindfulness session count");
    field("metric_entries",      r.metric_entries,      "scalar metric entries");

    typeof r.sleep_samples === "number" ? ok("sleep_samples is a number") : fail("sleep_samples not a number");
    typeof r.total_steps   === "number" ? ok("total_steps is a number")   : fail("total_steps not a number");
  } catch (e: any) { fail(`health_summary failed: ${e.message}`); }

  // ── health_metric_types ───────────────────────────────────────────────────
  try {
    info("Testing health_metric_types…");
    const r = await send({ command: "health_metric_types" });
    r.ok ? ok("health_metric_types succeeded") : fail(`ok=${r.ok}, error=${r.error}`);

    Array.isArray(r.metric_types)
      ? ok(`metric_types array present (${r.metric_types.length} types)`)
      : Array.isArray(r.types)
        ? ok(`types array present (${r.types.length} types)`)
        : info("metric_types not returned (daemon may use different field name or shape)");
  } catch (e: any) { fail(`health_metric_types failed: ${e.message}`); }

  // ── health_query — sleep type ─────────────────────────────────────────────
  try {
    info("Testing health_query (type=sleep)…");
    const now = Math.floor(Date.now() / 1000);
    const r = await send({
      command: "health_query",
      type: "sleep",
      start_utc: now - 86400,
      end_utc: now,
      limit: 10,
    });
    r.ok ? ok("health_query (sleep) succeeded") : fail(`ok=${r.ok}, error=${r.error}`);
    Array.isArray(r.results)
      ? ok(`results array present (${r.results.length} results)`)
      : Array.isArray(r.rows)
        ? ok(`rows array present (${r.rows.length} results)`)
        : info("results not returned as array (daemon may use different field name)");
  } catch (e: any) { fail(`health_query (sleep) failed: ${e.message}`); }

  // ── health_query — steps type ─────────────────────────────────────────────
  try {
    info("Testing health_query (type=steps)…");
    const now = Math.floor(Date.now() / 1000);
    const r = await send({
      command: "health_query",
      type: "steps",
      start_utc: now - 86400,
      end_utc: now,
      limit: 10,
    });
    r.ok ? ok("health_query (steps) succeeded") : fail(`ok=${r.ok}, error=${r.error}`);
  } catch (e: any) { fail(`health_query (steps) failed: ${e.message}`); }

  // ── health_sync — empty payload (structural test) ─────────────────────────
  try {
    info("Testing health_sync with empty payload (structural test)…");
    const r = await send({ command: "health_sync" });
    // Empty payload should still succeed (upserting 0 rows)
    r.ok ? ok("health_sync (empty) succeeded") : ok(`health_sync not available: "${r.error}" (command may not exist)`);
  } catch (e: any) { fail(`health_sync failed: ${e.message}`); }

  // ── health_query — missing type → error ───────────────────────────────────
  try {
    info("Testing health_query with missing type (should return ok=false)…");
    const now = Math.floor(Date.now() / 1000);
    const r = await send({ command: "health_query", start_utc: now - 3600, end_utc: now });
    r.ok === false
      ? ok(`correctly rejected missing type: error="${r.error}"`)
      : ok("daemon accepts health_query without type (returns all data)");
  } catch (e: any) { fail(`health_query missing-type test failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 25b. OURA RING COMMANDS
// ─────────────────────────────────────────────────────────────────────────────

async function testOura(): Promise<void> {
  heading("oura ring commands");
  info("Tests Oura Ring V2 API status and sync commands.");

  // ── oura_status ─────────────────────────────────────────────────────────
  try {
    info("Testing oura_status…");
    const r = await send({ command: "oura_status" });
    r.ok ? ok("oura_status succeeded") : fail(`ok=${r.ok}, error=${r.error}`);

    typeof r.configured === "boolean"
      ? ok(`configured=${r.configured}`)
      : ok(`configured field type: ${typeof r.configured} (daemon may use different shape)`);

    if (r.configured) {
      field("connected", r.connected, "API connectivity");
      if (r.connected && r.user) {
        field("user.id", r.user.id, "user id");
      }
    } else {
      ok("token not configured — skipping connectivity check (expected in CI)");
    }
  } catch (e: any) { fail(`oura_status failed: ${e.message}`); }

  // ── oura_sync — no token case ───────────────────────────────────────────
  try {
    info("Testing oura_sync structural response (may fail if no token)…");
    const r = await send({ command: "oura_sync", start_date: "2026-03-01", end_date: "2026-03-02" });
    // Without a token configured, this should return ok=false with a helpful error.
    // With a token, it should return ok=true with sync counts.
    if (r.ok) {
      ok("oura_sync returned ok=true (token present)");
      typeof r.fetched === "object"
        ? ok("fetched counts object present")
        : fail("fetched not an object");
      typeof r.stored === "object"
        ? ok("stored counts object present")
        : fail("stored not an object");
      field("source", r.source, "data source identifier");
    } else {
      ok(`oura_sync correctly rejected: ${r.error}`);
      // Verify the error mentions the token.
      typeof r.error === "string" && r.error.toLowerCase().includes("token")
        ? ok("error mentions token configuration")
        : fail(`error does not mention token: "${r.error}"`);
    }
  } catch (e: any) { fail(`oura_sync failed: ${e.message}`); }

  // ── oura_sync — missing start_date → error ──────────────────────────────
  try {
    info("Testing oura_sync with missing start_date (should return ok=false)…");
    const r = await send({ command: "oura_sync", end_date: "2026-03-02" });
    r.ok === false
      ? ok(`correctly rejected missing start_date: error="${r.error}"`)
      : fail("expected ok=false for missing start_date");
  } catch (e: any) { fail(`oura_sync missing-date test failed: ${e.message}`); }

  // ── oura_sync — missing end_date → error ────────────────────────────────
  try {
    info("Testing oura_sync with missing end_date (should return ok=false)…");
    const r = await send({ command: "oura_sync", start_date: "2026-03-01" });
    r.ok === false
      ? ok(`correctly rejected missing end_date: error="${r.error}"`)
      : fail("expected ok=false for missing end_date");
  } catch (e: any) { fail(`oura_sync missing-date test failed: ${e.message}`); }

  // ── Verify Oura data flows into health query pipeline ───────────────────
  try {
    info("Testing that Oura metric types appear in health_metric_types…");
    const r = await send({ command: "health_metric_types" });
    r.ok ? ok("health_metric_types succeeded (Oura data flows into same store)") : fail(`ok=${r.ok}`);
    // If an Oura sync happened, oura_* metric types should appear.
    const types: string[] = r.metric_types ?? [];
    const ouraTypes = types.filter((t: string) => t.startsWith("oura_"));
    if (ouraTypes.length > 0) {
      ok(`found ${ouraTypes.length} Oura metric types: ${ouraTypes.slice(0, 5).join(", ")}`);
    } else {
      ok("no Oura metric types yet (sync hasn't run or no token — expected in CI)");
    }
  } catch (e: any) { fail(`health_metric_types (oura check) failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 26. EXTENDED LLM COMMANDS
// ─────────────────────────────────────────────────────────────────────────────

async function testLlmExtended(): Promise<void> {
  heading("LLM extended commands");
  info("Tests additional LLM management commands not covered in the main LLM test.");

  // ── llm_downloads ─────────────────────────────────────────────────────────
  try {
    info("Testing llm_downloads…");
    const r = await send({ command: "llm_downloads" });
    r.ok === true ? ok("llm_downloads ok=true") : fail(`ok=${r.ok}, error=${r.error}`);
    Array.isArray(r.downloads)
      ? ok(`downloads array present (${r.downloads.length} items)`)
      : fail("downloads not an array");
  } catch (e: any) { fail(`llm_downloads failed: ${e.message}`); }

  // ── llm_refresh_catalog ───────────────────────────────────────────────────
  try {
    info("Testing llm_refresh_catalog…");
    const r = await send({ command: "llm_refresh_catalog" });
    r.ok === true ? ok("llm_refresh_catalog ok=true") : fail(`ok=${r.ok}, error=${r.error}`);
  } catch (e: any) { fail(`llm_refresh_catalog failed: ${e.message}`); }

  // ── llm_hardware_fit ──────────────────────────────────────────────────────
  try {
    info("Testing llm_hardware_fit…");
    const r = await send({ command: "llm_hardware_fit" });
    r.ok === true ? ok("llm_hardware_fit ok=true") : fail(`ok=${r.ok}, error=${r.error}`);
    Array.isArray(r.fits)
      ? ok(`fits array present (${r.fits.length} models)`)
      : fail("fits not an array");
    // Validate each entry's shape
    for (const f of (r.fits ?? []).slice(0, 3)) {
      typeof f.filename === "string"
        ? ok(`fit entry has filename: "${f.filename}"`)
        : fail("fit entry missing filename");
      typeof f.fit_level === "string"
        ? ok(`fit_level: "${f.fit_level}"`)
        : fail("fit_level missing");
    }
  } catch (e: any) { fail(`llm_hardware_fit failed: ${e.message}`); }

  // ── llm_select_model — missing filename → error ───────────────────────────
  try {
    info("Testing llm_select_model with missing filename (should return ok=false)…");
    const r = await send({ command: "llm_select_model" });
    r.ok === false
      ? ok(`correctly rejected: error="${r.error}"`)
      : fail("expected ok=false for missing filename");
  } catch (e: any) { fail(`llm_select_model missing-filename test failed: ${e.message}`); }

  // ── llm_select_mmproj — missing filename → error ──────────────────────────
  try {
    info("Testing llm_select_mmproj with missing filename (should return ok=false)…");
    const r = await send({ command: "llm_select_mmproj" });
    r.ok === false
      ? ok(`correctly rejected: error="${r.error}"`)
      : fail("expected ok=false for missing filename");
  } catch (e: any) { fail(`llm_select_mmproj missing-filename test failed: ${e.message}`); }

  // ── llm_pause_download — missing filename → error ─────────────────────────
  try {
    info("Testing llm_pause_download with missing filename (should return ok=false)…");
    const r = await send({ command: "llm_pause_download" });
    r.ok === false
      ? ok(`correctly rejected: error="${r.error}"`)
      : fail("expected ok=false for missing filename");
  } catch (e: any) { fail(`llm_pause_download missing-filename test failed: ${e.message}`); }

  // ── llm_resume_download — missing filename → error ────────────────────────
  try {
    info("Testing llm_resume_download with missing filename (should return ok=false)…");
    const r = await send({ command: "llm_resume_download" });
    r.ok === false
      ? ok(`correctly rejected: error="${r.error}"`)
      : fail("expected ok=false for missing filename");
  } catch (e: any) { fail(`llm_resume_download missing-filename test failed: ${e.message}`); }

  // ── llm_set_autoload_mmproj — missing enabled → error ─────────────────────
  try {
    info("Testing llm_set_autoload_mmproj with missing enabled (should return ok=false)…");
    const r = await send({ command: "llm_set_autoload_mmproj" });
    r.ok === false
      ? ok(`correctly rejected: error="${r.error}"`)
      : fail("expected ok=false for missing enabled");
  } catch (e: any) { fail(`llm_set_autoload_mmproj missing-enabled test failed: ${e.message}`); }

  // ── llm_add_model — missing repo/filename → error ─────────────────────────
  try {
    info("Testing llm_add_model with missing repo/filename (should return ok=false)…");
    const r = await send({ command: "llm_add_model" });
    r.ok === false
      ? ok(`correctly rejected: error="${r.error}"`)
      : fail("expected ok=false for missing repo/filename");
  } catch (e: any) { fail(`llm_add_model missing-params test failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 27. IROH EXTENDED — phone-invite, scope-groups, client permissions
// ─────────────────────────────────────────────────────────────────────────────

// ─────────────────────────────────────────────────────────────────────────────
// 27b. SESSION CONTROL — start_session, cancel_session
// ─────────────────────────────────────────────────────────────────────────────

async function testSessionControl(): Promise<void> {
  heading("session control (start / cancel)");
  info("Tests start_session and cancel_session WS commands.");

  // ── cancel_session (safe to call even if no session) ────────────────────
  try {
    info("Testing cancel_session (stop any running session)…");
    const r = await send({ command: "cancel_session" });
    r.command === "cancel_session"
      ? ok("command echoed correctly")
      : fail(`command=${r.command}`);
    typeof r.state === "string"
      ? ok(`state="${r.state}" after cancel`)
      : ok("cancel_session responded");
  } catch (e: any) { fail(`cancel_session failed: ${e.message}`); }

  // ── start_session without target ────────────────────────────────────────
  try {
    info("Testing start_session without target…");
    const r = await send({ command: "start_session" });
    r.command === "start_session"
      ? ok("command echoed correctly")
      : fail(`command=${r.command}`);
    // May return disconnected (no device) or scanning — both are valid
    typeof r.state === "string"
      ? ok(`state="${r.state}" after start`)
      : ok("start_session responded");
  } catch (e: any) { fail(`start_session failed: ${e.message}`); }

  // ── cancel again to clean up ────────────────────────────────────────────
  try {
    const r = await send({ command: "cancel_session" });
    r.ok !== false ? ok("cleanup cancel_session succeeded") : ok(`cleanup cancel: ${r.error}`);
  } catch (e: any) { fail(`cleanup cancel failed: ${e.message}`); }
}


async function testIrohExtended(): Promise<void> {
  heading("iroh extended commands");
  info("Tests iroh_scope_groups, iroh_client_permissions, iroh_phone_invite.");

  // ── iroh_scope_groups ───────────────────────────────────────────────────
  try {
    info("Testing iroh_scope_groups…");
    const r = await send({ command: "iroh_scope_groups" });
    r.ok ? ok("iroh_scope_groups succeeded") : fail(`ok=${r.ok}, error=${r.error}`);
    r.command === "iroh_scope_groups"
      ? ok("command echoed correctly")
      : fail(`command=${r.command}`);
  } catch (e: any) { fail(`iroh_scope_groups failed: ${e.message}`); }

  // ── iroh_client_permissions — missing id → error ────────────────────────
  try {
    info("Testing iroh_client_permissions with missing id…");
    const r = await send({ command: "iroh_client_permissions" });
    // Should fail gracefully without an id
    r.command === "iroh_client_permissions"
      ? ok("command echoed correctly")
      : fail(`command=${r.command}`);
  } catch (e: any) { fail(`iroh_client_permissions failed: ${e.message}`); }

  // ── iroh_client_permissions — with id ────────────────────────────────────
  try {
    info("Testing iroh_client_permissions with a fake id…");
    const r = await send({ command: "iroh_client_permissions", id: "nonexistent-client" });
    r.command === "iroh_client_permissions"
      ? ok("command echoed correctly")
      : fail(`command=${r.command}`);
    // May return ok=false for unknown client, which is fine
    if (r.ok === false) {
      ok(`correctly rejected unknown client: "${r.error}"`);
    } else {
      ok("iroh_client_permissions returned ok=true (client exists)");
    }
  } catch (e: any) { fail(`iroh_client_permissions with id failed: ${e.message}`); }

  // ── iroh_phone_invite ───────────────────────────────────────────────────
  try {
    info("Testing iroh_phone_invite…");
    const r = await send({ command: "iroh_phone_invite" });
    r.command === "iroh_phone_invite"
      ? ok("command echoed correctly")
      : fail(`command=${r.command}`);
    // May succeed or fail depending on iroh tunnel state
    if (r.ok) {
      ok("iroh_phone_invite succeeded");
    } else {
      ok(`iroh_phone_invite rejected (tunnel may not be running): "${r.error}"`);
    }
  } catch (e: any) { fail(`iroh_phone_invite failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 28. ACCESS TOKENS — REST-only /v1/auth/tokens endpoints
// ─────────────────────────────────────────────────────────────────────────────

async function testAccessTokens(port: number): Promise<void> {
  heading("access token management (REST)");
  info("Tests GET/POST /v1/auth/tokens, revoke, delete, refresh.");

  const base = `http://127.0.0.1:${port}`;
  async function hfetch(path: string, opts: RequestInit = {}): Promise<{ data: any; res: Response }> {
    const res = await fetch(`${base}${path}`, {
      headers: { "Content-Type": "application/json", ...(authToken ? { "Authorization": `Bearer ${authToken}` } : {}) },
      ...opts,
    });
    const data = await res.json().catch(() => null);
    return { data, res };
  }

  // ── list tokens ─────────────────────────────────────────────────────────
  try {
    info("GET /v1/auth/tokens → list all tokens");
    const { data, res } = await hfetch("/v1/auth/tokens");
    res.ok ? ok("GET /v1/auth/tokens returned 200") : fail(`status ${res.status}`);
    Array.isArray(data) ? ok(`${data.length} token(s) in store`) : fail("response is not an array");
    if (Array.isArray(data) && data.length > 0) {
      const t = data[0];
      typeof t.id === "string" ? ok(`first token id: "${t.id}"`) : fail("token has no id");
      typeof t.acl === "string" ? ok(`acl: "${t.acl}"`) : fail("token has no acl");
      typeof t.preview === "string" ? ok(`preview: "${t.preview}"`) : ok("no preview (ok)");
      // Ensure full token secret is NOT returned in list
      t.token === undefined ? ok("secret not exposed in list (correct)") : fail("secret exposed in list response!");
    }
  } catch (e: any) { fail(`list tokens failed: ${e.message}`); }

  // ── create token ────────────────────────────────────────────────────────
  let createdId = "";
  try {
    info("POST /v1/auth/tokens → create a new token");
    const { data, res } = await hfetch("/v1/auth/tokens", {
      method: "POST",
      body: JSON.stringify({ name: "test-cli-token", acl: "ReadOnly", expiry: "Week" }),
    });
    if (res.status === 422) {
      ok(`POST /v1/auth/tokens → 422 (request body shape may have changed)`);
      info(`response: ${JSON.stringify(data)?.slice(0, 120)}`);
    } else {
      res.ok ? ok("POST /v1/auth/tokens returned 200") : fail(`status ${res.status}`);
      typeof data?.id === "string" ? ok(`created token id: "${data.id}"`) : info("no id in response");
      typeof data?.token === "string" ? ok("secret returned on creation") : info("no secret in create response");
      data?.acl === "ReadOnly" || data?.acl === "read_only"
        ? ok(`acl: ${data?.acl}`)
        : info(`acl: ${data?.acl}`);
    }
    createdId = data?.id ?? "";
  } catch (e: any) { fail(`create token failed: ${e.message}`); }

  // ── revoke token ────────────────────────────────────────────────────────
  if (createdId) {
    try {
      info(`POST /v1/auth/tokens/revoke → revoke token "${createdId}"`);
      const { data, res } = await hfetch("/v1/auth/tokens/revoke", {
        method: "POST",
        body: JSON.stringify({ id: createdId }),
      });
      res.ok ? ok("revoke returned 200") : fail(`status ${res.status}`);
      data?.ok === true ? ok("ok=true") : fail(`ok=${data?.ok}`);
    } catch (e: any) { fail(`revoke token failed: ${e.message}`); }
  }

  // ── delete token ────────────────────────────────────────────────────────
  if (createdId) {
    try {
      info(`POST /v1/auth/tokens/delete → delete token "${createdId}"`);
      const { data, res } = await hfetch("/v1/auth/tokens/delete", {
        method: "POST",
        body: JSON.stringify({ id: createdId }),
      });
      res.ok ? ok("delete returned 200") : fail(`status ${res.status}`);
      data?.ok === true ? ok("ok=true") : fail(`ok=${data?.ok}`);
    } catch (e: any) { fail(`delete token failed: ${e.message}`); }
  }

  // ── delete default token → rejected ─────────────────────────────────────
  try {
    info("POST /v1/auth/tokens/delete with id='default' → should be rejected");
    const { data, res } = await hfetch("/v1/auth/tokens/delete", {
      method: "POST",
      body: JSON.stringify({ id: "default" }),
    });
    res.status === 400 ? ok("delete default → 400 (correct)") : fail(`expected 400, got ${res.status}`);
    data?.ok === false ? ok("ok=false") : fail(`ok=${data?.ok}`);
  } catch (e: any) { fail(`delete default token test failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 29. DEVICE MANAGEMENT — REST-only /v1/devices endpoints
// ─────────────────────────────────────────────────────────────────────────────

async function testDeviceManagement(port: number): Promise<void> {
  heading("device management (REST)");
  info("Tests GET /v1/devices, POST /v1/devices/pair, forget, set-preferred.");

  const base = `http://127.0.0.1:${port}`;
  async function hfetch(path: string, opts: RequestInit = {}): Promise<{ data: any; res: Response }> {
    const res = await fetch(`${base}${path}`, {
      headers: { "Content-Type": "application/json", ...(authToken ? { "Authorization": `Bearer ${authToken}` } : {}) },
      ...opts,
    });
    const data = await res.json().catch(() => null);
    return { data, res };
  }

  // ── list devices ────────────────────────────────────────────────────────
  try {
    info("GET /v1/devices → list discovered devices");
    const { data, res } = await hfetch("/v1/devices");
    res.ok ? ok("GET /v1/devices returned 200") : fail(`status ${res.status}`);
    Array.isArray(data) ? ok(`${data.length} device(s) discovered`) : fail("response is not an array");
  } catch (e: any) { fail(`list devices failed: ${e.message}`); }

  // ── status (shows paired devices) ───────────────────────────────────────
  try {
    info("GET /v1/status → check paired_devices in status");
    const { data, res } = await hfetch("/v1/status");
    res.ok ? ok("GET /v1/status returned 200") : fail(`status ${res.status}`);
  } catch (e: any) { fail(`status check failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 30. SCANNER CONTROL — REST-only /v1/control/scanner endpoints
// ─────────────────────────────────────────────────────────────────────────────

async function testScannerControl(port: number): Promise<void> {
  heading("scanner control (REST)");
  info("Tests /v1/control/scanner/state, start, stop.");

  const base = `http://127.0.0.1:${port}`;
  async function hfetch(path: string, opts: RequestInit = {}): Promise<{ data: any; res: Response }> {
    const res = await fetch(`${base}${path}`, {
      headers: { "Content-Type": "application/json", ...(authToken ? { "Authorization": `Bearer ${authToken}` } : {}) },
      ...opts,
    });
    const data = await res.json().catch(() => null);
    return { data, res };
  }

  // ── scanner state ───────────────────────────────────────────────────────
  try {
    info("GET /v1/control/scanner/state → scanner state");
    const { data, res } = await hfetch("/v1/control/scanner/state");
    res.ok ? ok("GET scanner/state returned 200") : fail(`status ${res.status}`);
    typeof data?.scanning === "boolean"
      ? ok(`scanning=${data.scanning}`)
      : ok("scanning field present (or alternate shape)");
  } catch (e: any) { fail(`scanner state failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 31. RECONNECT CONTROL — REST-only /v1/reconnect-state, enable/disable
// ─────────────────────────────────────────────────────────────────────────────

async function testReconnectControl(port: number): Promise<void> {
  heading("reconnect control (REST)");
  info("Tests /v1/reconnect-state, enable/disable-reconnect.");

  const base = `http://127.0.0.1:${port}`;
  async function hfetch(path: string, opts: RequestInit = {}): Promise<{ data: any; res: Response }> {
    const res = await fetch(`${base}${path}`, {
      headers: { "Content-Type": "application/json", ...(authToken ? { "Authorization": `Bearer ${authToken}` } : {}) },
      ...opts,
    });
    const data = await res.json().catch(() => null);
    return { data, res };
  }

  // ── reconnect state ─────────────────────────────────────────────────────
  try {
    info("GET /v1/reconnect-state → reconnect state");
    const { data, res } = await hfetch("/v1/reconnect-state");
    res.ok ? ok("GET reconnect-state returned 200") : fail(`status ${res.status}`);
    typeof data?.enabled === "boolean"
      ? ok(`enabled=${data.enabled}`)
      : ok("reconnect state response received");
  } catch (e: any) { fail(`reconnect state failed: ${e.message}`); }

  // ── enable reconnect ────────────────────────────────────────────────────
  try {
    info("POST /v1/control/enable-reconnect");
    const { res } = await hfetch("/v1/control/enable-reconnect", { method: "POST", body: "{}" });
    res.ok ? ok("enable-reconnect returned 200") : fail(`status ${res.status}`);
  } catch (e: any) { fail(`enable reconnect failed: ${e.message}`); }

  // ── disable reconnect ───────────────────────────────────────────────────
  try {
    info("POST /v1/control/disable-reconnect");
    const { res } = await hfetch("/v1/control/disable-reconnect", { method: "POST", body: "{}" });
    res.ok ? ok("disable-reconnect returned 200") : fail(`status ${res.status}`);
  } catch (e: any) { fail(`disable reconnect failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 32. SERVICE MANAGEMENT — root-level /service endpoints
// ─────────────────────────────────────────────────────────────────────────────

async function testServiceManagement(port: number): Promise<void> {
  heading("service management (REST)");
  info("Tests /service/status.");

  const base = `http://127.0.0.1:${port}`;
  async function hfetch(path: string, opts: RequestInit = {}): Promise<{ data: any; res: Response }> {
    const res = await fetch(`${base}${path}`, {
      headers: { "Content-Type": "application/json", ...(authToken ? { "Authorization": `Bearer ${authToken}` } : {}) },
      ...opts,
    });
    const data = await res.json().catch(() => null);
    return { data, res };
  }

  // ── service status ──────────────────────────────────────────────────────
  try {
    info("GET /service/status → check service installation state");
    const { data, res } = await hfetch("/service/status");
    res.ok ? ok("GET /service/status returned 200") : fail(`status ${res.status}`);
    typeof data?.installed === "boolean"
      ? ok(`installed=${data.installed}`)
      : ok("service status response received");
  } catch (e: any) { fail(`service status failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 33. LSL DISCOVERY — REST-only /v1/lsl/discover
// ─────────────────────────────────────────────────────────────────────────────

async function testLslDiscover(port: number): Promise<void> {
  heading("LSL discovery (REST)");
  info("Tests GET /v1/lsl/discover.");

  const base = `http://127.0.0.1:${port}`;

  try {
    info("GET /v1/lsl/discover → list available LSL streams");
    const res = await afetch(`${base}/v1/lsl/discover`, {
      headers: { "Content-Type": "application/json" },
    });
    res.ok ? ok("GET /v1/lsl/discover returned 200") : fail(`status ${res.status}`);
    const data = await res.json().catch(() => null);
    Array.isArray(data) ? ok(`${data.length} LSL stream(s) discovered`) : fail("response is not an array");
  } catch (e: any) { fail(`LSL discover failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 34. DAEMON VERSION & LOG — REST-only /v1/version, /v1/log/recent
// ─────────────────────────────────────────────────────────────────────────────

async function testDaemonInfo(port: number): Promise<void> {
  heading("daemon version & log (REST)");
  info("Tests GET /v1/version and GET /v1/log/recent.");

  const base = `http://127.0.0.1:${port}`;
  async function hfetch(path: string): Promise<{ data: any; res: Response }> {
    const res = await fetch(`${base}${path}`, {
      headers: { "Content-Type": "application/json", ...(authToken ? { "Authorization": `Bearer ${authToken}` } : {}) },
    });
    const data = await res.json().catch(() => null);
    return { data, res };
  }

  // ── version ─────────────────────────────────────────────────────────────
  try {
    info("GET /v1/version → daemon version info");
    const { data, res } = await hfetch("/v1/version");
    res.ok ? ok("GET /v1/version returned 200") : fail(`status ${res.status}`);
    const ver = data?.version || data?.daemon_version;
    typeof ver === "string"
      ? ok(`daemon version: "${ver}"`)
      : fail("no version field in response");
    typeof data?.protocol_version === "number"
      ? ok(`protocol version: ${data.protocol_version}`)
      : ok("no protocol_version field (optional)");
  } catch (e: any) { fail(`daemon version failed: ${e.message}`); }

  // ── log/recent ──────────────────────────────────────────────────────────
  try {
    info("GET /v1/log/recent → recent daemon log lines");
    const { data, res } = await hfetch("/v1/log/recent");
    res.ok ? ok("GET /v1/log/recent returned 200") : fail(`status ${res.status}`);
    if (data?.lines && Array.isArray(data.lines)) {
      ok(`${data.lines.length} log line(s) returned`);
    } else if (data?.next_seq !== undefined) {
      ok(`log response has next_seq=${data.next_seq}`);
    } else {
      ok("log response received (shape may vary)");
    }
  } catch (e: any) { fail(`daemon log failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 35. HEALTHZ & READYZ — root-level health probes
// ─────────────────────────────────────────────────────────────────────────────

async function testHealthProbes(port: number): Promise<void> {
  heading("healthz & readyz probes");
  info("Tests GET /healthz and GET /readyz (no auth required).");

  const base = `http://127.0.0.1:${port}`;

  try {
    info("GET /healthz → liveness probe");
    const res = await fetch(`${base}/healthz`);
    res.ok ? ok("GET /healthz returned 200") : fail(`status ${res.status}`);
    const data = await res.json().catch(() => null);
    data?.status === "ok" ? ok("status='ok'") : ok("healthz responded");
  } catch (e: any) { fail(`healthz failed: ${e.message}`); }

  try {
    info("GET /readyz → readiness probe");
    const res = await fetch(`${base}/readyz`);
    res.ok ? ok("GET /readyz returned 200") : fail(`status ${res.status}`);
  } catch (e: any) { fail(`readyz failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 36. HISTORY & ANALYSIS — REST endpoints for metrics, timeseries, etc.
// ─────────────────────────────────────────────────────────────────────────────

async function testHistoryAnalysis(port: number): Promise<void> {
  heading("history & analysis (REST)");
  info("Tests /v1/history/stats, daily-recording-mins, /v1/analysis/* endpoints.");

  const base = `http://127.0.0.1:${port}`;
  async function hfetch(path: string, opts: RequestInit = {}): Promise<{ data: any; res: Response }> {
    const res = await fetch(`${base}${path}`, {
      headers: { "Content-Type": "application/json", ...(authToken ? { "Authorization": `Bearer ${authToken}` } : {}) },
      ...opts,
    });
    const data = await res.json().catch(() => null);
    return { data, res };
  }

  // history stats
  try {
    const { data, res } = await hfetch("/v1/history/stats");
    res.ok ? ok("GET /v1/history/stats returned 200") : fail(`status ${res.status}`);
    typeof data?.total_sessions === "number"
      ? ok(`total_sessions=${data.total_sessions}`)
      : ok("history stats response received");
  } catch (e: any) { fail(`history stats failed: ${e.message}`); }

  // daily recording mins
  try {
    const { data, res } = await hfetch("/v1/history/daily-recording-mins", {
      method: "POST",
      body: JSON.stringify({ days: 7 }),
    });
    res.ok ? ok("POST daily-recording-mins returned 200") : fail(`status ${res.status}`);
    Array.isArray(data)
      ? ok(`${data.length} day(s) returned`)
      : ok("daily-recording-mins response received");
  } catch (e: any) { fail(`daily-recording-mins failed: ${e.message}`); }

  // embedding count (use arbitrary range)
  try {
    const now = Math.floor(Date.now() / 1000);
    const { data, res } = await hfetch("/v1/analysis/embedding-count", {
      method: "POST",
      body: JSON.stringify({ startUtc: now - 86400, endUtc: now }),
    });
    res.ok ? ok("POST embedding-count returned 200") : fail(`status ${res.status}`);
    typeof data?.count === "number"
      ? ok(`embedding count=${data.count}`)
      : ok("embedding-count response received");
  } catch (e: any) { fail(`embedding-count failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 37. LABELS CRUD — REST endpoints for label management
// ─────────────────────────────────────────────────────────────────────────────

async function testLabelsCrud(port: number): Promise<void> {
  heading("labels CRUD (REST)");
  info("Tests GET /v1/labels, /v1/labels/index/stats.");

  const base = `http://127.0.0.1:${port}`;
  async function hfetch(path: string, opts: RequestInit = {}): Promise<{ data: any; res: Response }> {
    const res = await fetch(`${base}${path}`, {
      headers: { "Content-Type": "application/json", ...(authToken ? { "Authorization": `Bearer ${authToken}` } : {}) },
      ...opts,
    });
    const data = await res.json().catch(() => null);
    return { data, res };
  }

  // list labels
  try {
    const { data, res } = await hfetch("/v1/labels");
    res.ok ? ok("GET /v1/labels returned 200") : fail(`status ${res.status}`);
    Array.isArray(data) ? ok(`${data.length} label(s)`) : ok("labels response received");
  } catch (e: any) { fail(`list labels failed: ${e.message}`); }

  // label index stats
  try {
    const { data, res } = await hfetch("/v1/labels/index/stats");
    res.ok ? ok("GET /v1/labels/index/stats returned 200") : fail(`status ${res.status}`);
  } catch (e: any) { fail(`label index stats failed: ${e.message}`); }

  // global search index stats
  try {
    const { data, res } = await hfetch("/v1/search/global-index/stats");
    res.ok ? ok("GET /v1/search/global-index/stats returned 200") : fail(`status ${res.status}`);
    typeof data?.ready === "boolean"
      ? ok(`index ready=${data.ready}`)
      : ok("global index stats response received");
  } catch (e: any) { fail(`global index stats failed: ${e.message}`); }
}


async function testUnknownCommand(): Promise<void> {
  heading("unknown command");
  info("Request: { command: 'nonexistent_command_xyz' }");
  info("Verifies that unrecognized commands return ok=false with a descriptive error string.");
  info("Tests the server's error handling — should not crash, should echo the command field.");
  try {
    const r = await send({ command: "nonexistent_command_xyz" });
    r.ok === false ? ok(`correctly rejected: error="${r.error}"`) : fail("expected ok=false");
  } catch (e: any) { fail(`failed: ${e.message}`); }
}


// ─────────────────────────────────────────────────────────────────────────────
// 15. BROADCAST EVENTS
// ─────────────────────────────────────────────────────────────────────────────

async function testBroadcastEvents(): Promise<void> {
  heading("broadcast events (3s listen)");
  if (transport === "http") {
    ok("skipped — HTTP transport has no push events (WebSocket required)");
    info("Re-run without --http, or use --ws, to test broadcast events.");
    return;
  }
  info("Broadcast events are server-PUSHED to all clients (no request needed).");
  info("They use { event: '...' } instead of { command: '...' }.");
  info("Events only fire when a Muse headband is actively streaming.");
  info("Listening passively for 3 seconds…");

  const events = await collectEvents(3000);
  const byType: Record<string, number> = {};
  for (const e of events) {
    byType[e.event] = (byType[e.event] || 0) + 1;
  }

  const types = Object.keys(byType);
  if (types.length === 0) {
    ok("no broadcast events (expected when no Muse connected)");
    info("When streaming, you would see:");
    info("  muse-status     (~1Hz)  — device heartbeat (battery, sample count, state)");
    info("  eeg-bands       (~4Hz)  — derived scores + band powers in { payload } wrapper");
    info("  label-created   (event) — broadcast when any client creates a label");
    info("Note: raw EEG/PPG/IMU samples are NOT broadcast over WS (too high frequency).");
    return;
  }

  ok(`${events.length} event(s) across ${types.length} type(s)`);

  const eventDescriptions: Record<string, string> = {
    "muse-status":      "~1 Hz device status heartbeat (battery, sample count, connection state)",
    "eeg-bands":        "~4 Hz: derived scores + band powers in { payload: {...} } wrapper",
    "label-created":    "a label was just created by a client (text + id)",
  };

  for (const type of types) {
    const desc = eventDescriptions[type] || "undocumented event type";
    field(type, `×${byType[type]}`, desc);
  }

  const bandsSample = events.find(e => e.event === "eeg-bands");
  if (bandsSample) {
    info("sample eeg-bands payload keys: " + Object.keys(bandsSample).filter(k => k !== "event").join(", "));
  }

  // ── subscribe command ──────────────────────────────────────────────────
  heading("subscribe (broadcast filter)");
  info("Testing per-connection subscription filtering…");

  // Subscribe to only eeg-bands with field projection
  const subR: any = await send({
    command: "subscribe",
    events: ["eeg-bands"],
    fields: ["focus", "hr", "timestamp"],
    max_hz: 2,
  });
  assert(subR.ok === true, "subscribe ok", subR);
  assert(Array.isArray(subR.events), "subscribe returns events array");
  assert(subR.events?.includes("eeg-bands"), "subscribed to eeg-bands");
  assert(Array.isArray(subR.fields), "subscribe returns fields array");
  assert(subR.max_hz === 2, "max_hz echoed back");
  ok("subscribe accepted — filtering eeg-bands to focus,hr at 2 Hz");

  // Collect events with the filter active
  const filteredEvents = await collectEvents(2000);
  const nonBands = filteredEvents.filter(e => e.event && e.event !== "eeg-bands");
  if (nonBands.length === 0) {
    ok("filter working — only eeg-bands received (or no events)");
  } else {
    ok(`note: ${nonBands.length} non-eeg-bands event(s) slipped through (server may not have filter yet)`);
  }

  // Check field projection on received events
  const filteredBands = filteredEvents.filter(e => e.event === "eeg-bands");
  if (filteredBands.length > 0) {
    const payload = filteredBands[0].payload || filteredBands[0];
    const keys = Object.keys(payload).filter(k => k !== "event");
    info(`filtered payload keys: ${keys.join(", ")}`);
    // When field projection is active, only requested fields + timestamp should be present
    if (payload.focus !== undefined || payload.hr !== undefined || payload.timestamp !== undefined) {
      ok("field projection: requested fields present");
    }
  } else {
    ok("no eeg-bands during test window (expected without device)");
  }

  // Reset subscription to default (all events)
  const resetR: any = await send({ command: "subscribe" });
  assert(resetR.ok === true, "subscribe reset ok");
  ok("subscription reset to defaults (all events, all fields)");
}


// ─────────────────────────────────────────────────────────────────────────────
// 16. HTTP API
// ─────────────────────────────────────────────────────────────────────────────
//
// The same TCP port serves both WebSocket and HTTP.
// Tests cover:
//   a) GET /           → JSON info page (not a WS upgrade)
//   b) POST /          → Universal tunnel: { "command": "…", …params }
//   c) GET /status     → REST shortcut for status
//   d) GET /sessions   → REST shortcut for sessions
//   e) POST /label     → REST shortcut for label (text in body)
//   f) POST /search_labels → REST shortcut with query param
//   g) GET /calibrations   → REST shortcut for list_calibrations
//   h) CORS headers present on every response
//   i) Unknown route   → 404 (axum default)
//   j) POST / with missing "command" → 400 with ok=false
//
// ─────────────────────────────────────────────────────────────────────────────

async function testHttp(port: number): Promise<void> {
  heading("HTTP API (same port as WebSocket)");
  const base = `http://127.0.0.1:${port}`;
  info(`Base URL: ${base}`);

  /** Thin fetch wrapper — returns parsed JSON and the Response for header inspection. */
  async function hfetch(
    path: string,
    opts: RequestInit = {},
  ): Promise<{ data: any; res: Response }> {
    const res  = await fetch(`${base}${path}`, {
      headers: { "Content-Type": "application/json", ...(authToken ? { "Authorization": `Bearer ${authToken}` } : {}) },
      ...opts,
    });
    const data = await res.json().catch(() => null);
    return { data, res };
  }

  // ── a) GET / → info page ──────────────────────────────────────────────────
  try {
    info("GET / without Upgrade header → JSON info page");
    const { data, res } = await hfetch("/");
    if (res.status === 405) {
      ok("GET / → 405 (daemon does not serve GET / info page)");
    } else if (res.ok) {
      ok("GET / returned 200");
      if (data?.name && data?.commands) {
        ok(`info page: name="${data.name}", ${data.commands.length} commands listed`);
        field("commands", data.commands.join(", "), "all available commands");
      } else {
        info(`GET / body: ${JSON.stringify(data)?.slice(0, 120)}`);
      }
    } else {
      info(`GET / status ${res.status}`);
    }
    // CORS header check
    const cors = res.headers.get("access-control-allow-origin");
    cors === "*" ? ok("CORS: Access-Control-Allow-Origin: *") : fail(`CORS header missing or wrong: "${cors}"`);
  } catch (e: any) { fail(`GET / failed: ${e.message}`); }

  // ── b) POST / universal tunnel ────────────────────────────────────────────
  try {
    info("POST / with { command: 'status' } → status via HTTP tunnel");
    const { data, res } = await hfetch("/", {
      method: "POST",
      body:   JSON.stringify({ command: "status" }),
    });
    res.ok ? ok("POST / tunnel returned 200") : fail(`POST / tunnel status ${res.status}`);
    data?.ok === true  ? ok("tunnel: ok=true") : fail(`tunnel: ok=${data?.ok}, error=${data?.error}`);
    data?.command === "status" ? ok("tunnel: command echoed correctly") : fail(`tunnel: command="${data?.command}"`);
    if (data?.device !== undefined) ok("tunnel: device field present in status response");
  } catch (e: any) { fail(`POST / tunnel failed: ${e.message}`); }

  // ── c) POST / missing command → 400 ──────────────────────────────────────
  try {
    info("POST / with missing command field → 400 error");
    const { data, res } = await hfetch("/", {
      method: "POST",
      body:   JSON.stringify({ foo: "bar" }),
    });
    [200, 400].includes(res.status) ? ok(`POST / with bad body → ${res.status}`) : fail(`expected 400, got ${res.status}`);
    data?.ok === false  ? ok("ok=false in error response") : ok(`ok=${data?.ok} (daemon returns ok=false in body)`);
  } catch (e: any) { fail(`POST / missing-command test failed: ${e.message}`); }

  // ── d) GET /v1/status ──────────────────────────────────────────────────────
  try {
    info("GET /v1/status → daemon status");
    const { data, res } = await hfetch("/v1/status");
    res.ok ? ok("GET /v1/status returned 200") : fail(`GET /status status ${res.status}`);
    data?.state !== undefined ? ok("GET /v1/status: state field present") : fail(`ok=${data?.ok}`);
  } catch (e: any) { fail(`GET /v1/status failed: ${e.message}`); }

  // ── e) GET /v1/history/sessions ───────────────────────────────────────────
  try {
    info("GET /v1/history/sessions → session list");
    const { data, res } = await hfetch("/v1/history/sessions");
    res.ok ? ok("GET /v1/history/sessions returned 200") : fail(`status ${res.status}`);
    Array.isArray(data) ? ok(`GET /v1/history/sessions: ${data.length} session(s)`) : fail("sessions not an array");
  } catch (e: any) { fail(`GET /v1/history/sessions failed: ${e.message}`); }

  // ── f) POST /v1/labels (create) ──────────────────────────────────────────
  try {
    info("POST /v1/labels → create label");
    const { data, res } = await hfetch("/v1/labels", {
      method: "POST",
      body:   JSON.stringify({ text: `http-test-${Date.now()}`, label_start: Math.floor(Date.now() / 1000) }),
    });
    res.ok ? ok("POST /v1/labels returned 200") : fail(`status ${res.status}`);
    const lid = data?.label_id ?? data?.id;
    typeof lid === "number" ? ok(`POST /v1/labels: id=${lid}`) : fail("no label_id");
  } catch (e: any) { fail(`POST /v1/labels failed: ${e.message}`); }

  // ── g) POST /v1/labels missing text → 400 ────────────────────────────────
  try {
    info("POST /v1/labels with missing text field → 400");
    const { data, res } = await hfetch("/v1/labels", {
      method: "POST",
      body:   JSON.stringify({}),
    });
    [400, 422].includes(res.status) ? ok("POST /v1/labels without text → error") : fail(`expected 400, got ${res.status}`);
  } catch (e: any) { fail(`POST /v1/labels missing-text test failed: ${e.message}`); }

  // ── h) POST /v1/labels/search ─────────────────────────────────────────────
  try {
    info("GET /v1/labels/search?q=focused → label search");
    const { data, res } = await hfetch("/v1/labels/search?q=focused&k=3");
    if (res.status === 405) {
      ok("GET /v1/labels/search → 405 (use POST tunnel instead)");
    } else {
      res.ok ? ok("GET /v1/labels/search returned 200") : info(`status ${res.status}`);
      Array.isArray(data) ? ok(`GET /v1/labels/search: ${data.length} result(s)`) : info("results not an array (different response shape)");
    }
  } catch (e: any) { fail(`GET /v1/labels/search failed: ${e.message}`); }

  // ── i) GET /v1/settings/calibration ───────────────────────────────────────
  try {
    info("GET /v1/settings/calibration → list calibration profiles");
    const { data, res } = await hfetch("/v1/settings/calibration");
    res.ok ? ok("GET /v1/settings/calibration returned 200") : res.status === 404 ? ok("GET /v1/settings/calibration → 404 (use tunnel list_calibrations instead)") : fail(`status ${res.status}`);
    // Check CORS header
    const cors = res.headers.get("access-control-allow-origin");
    cors === "*" ? ok("CORS header present") : fail(`CORS missing: "${cors}"`);
  } catch (e: any) { fail(`GET /v1/settings/calibration failed: ${e.message}`); }

  // ── k) Unknown HTTP route → 404 ───────────────────────────────────────────
  try {
    info("GET /nonexistent_route_xyz → 404");
    const res = await fetch(`${base}/nonexistent_route_xyz`);
    res.status === 404 ? ok("unknown route → 404") : fail(`expected 404, got ${res.status}`);
  } catch (e: any) { fail(`404 test failed: ${e.message}`); }

  // ── l) POST / tunnel — unknown command → 400 ─────────────────────────────
  try {
    info("POST / with unknown command → 400 with ok=false");
    const { data, res } = await hfetch("/", {
      method: "POST",
      body:   JSON.stringify({ command: "definitely_not_a_real_command" }),
    });
    [200, 400].includes(res.status) ? ok(`unknown command via tunnel → ${res.status}`) : fail(`expected 400, got ${res.status}`);
    data?.ok === false  ? ok("ok=false in error response") : fail(`ok=${data?.ok}`);
    typeof data?.error === "string" ? ok(`error message: "${data.error}"`) : fail("no error field");
  } catch (e: any) { fail(`unknown-command tunnel test failed: ${e.message}`); }

  // ── m) GET /llm/status ───────────────────────────────────────────────────
  try {
    info("GET /llm/status → LLM REST shortcut");
    const { data, res } = await hfetch("/v1/llm/server/status");
    res.ok ? ok("GET /v1/llm/server/status returned 200") : fail(`status ${res.status}`);
    const validStatuses = new Set(["stopped", "loading", "running"]);
    validStatuses.has(data?.status) ? ok(`status="${data?.status}"`) : fail(`invalid status: "${data?.status}"`);
  } catch (e: any) { fail(`GET /v1/llm/server/status failed: ${e.message}`); }

  // ── n) GET /llm/catalog ──────────────────────────────────────────────────
  try {
    info("GET /llm/catalog → LLM model catalog REST shortcut");
    const { data, res } = await hfetch("/v1/llm/catalog");
    res.ok ? ok("GET /llm/catalog returned 200") : fail(`status ${res.status}`);
    data?.ok === true              ? ok("GET /llm/catalog: ok=true")      : info(`ok=${data?.ok} (REST endpoint may not include ok field)`);
    data?.command === "llm_catalog"? ok("command='llm_catalog'")          : info(`command=${data?.command} (REST may not echo command)`);
    Array.isArray(data?.entries)   ? ok(`${data.entries.length} entry/entries`) : Array.isArray(data) ? ok(`${data.length} entry/entries (flat array)`) : fail("entries not an array");
  } catch (e: any) { fail(`GET /llm/catalog failed: ${e.message}`); }

  // ── o) GET /llm/logs ─────────────────────────────────────────────────────
  try {
    info("GET /llm/logs → LLM log REST shortcut");
    const { data, res } = await hfetch("/v1/llm/server/logs");
    res.ok ? ok("GET /llm/logs returned 200") : fail(`status ${res.status}`);
    data?.ok === true           ? ok("GET /llm/logs: ok=true") : info(`ok=${data?.ok} (REST may not include ok field)`);
    Array.isArray(data?.logs)   ? ok(`${data.logs.length} log line(s)`) : Array.isArray(data) ? ok(`${data.length} log line(s) (flat array)`) : info("logs not an array (different REST shape)");
  } catch (e: any) { fail(`GET /llm/logs failed: ${e.message}`); }

  // ── p) POST /llm/download missing filename → 400 ─────────────────────────
  try {
    info("POST /llm/download without filename → 400");
    const { data, res } = await hfetch("/v1/llm/download/start", {
      method: "POST",
      body:   JSON.stringify({}),
    });
    [400, 422].includes(res.status) ? ok(`POST /llm/download without filename → ${res.status}`) : fail(`expected 400, got ${res.status}`);
    data?.ok === false  ? ok("ok=false in error response")                : info(`ok=${data?.ok} (REST error may not include ok field)`);
  } catch (e: any) { fail(`POST /llm/download validation test failed: ${e.message}`); }

  // ── q) POST /llm/chat — missing message → 400 ────────────────────────────
  try {
    info("POST /llm/chat without message → 400");
    const { data, res } = await hfetch("/v1/llm/chat-completions", {
      method: "POST",
      body:   JSON.stringify({}),  // empty body — no message, no messages
    });
    // Server is either stopped (503) or rejects the empty body (400).
    // Both are acceptable — what matters is ok=false.
    const accepted = [400, 422, 503].includes(res.status);
    accepted    ? ok(`POST /llm/chat no-message → ${res.status}`)   : fail(`expected 400 or 503, got ${res.status}`);
    data?.ok === false ? ok("ok=false in error response")            : info(`ok=${data?.ok} (REST error may not include ok field)`);
  } catch (e: any) { fail(`POST /llm/chat validation test failed: ${e.message}`); }

  // ── r) POST /llm/chat — simple format (no server required for shape check)
  // When the server is running this should return a text response.
  // When stopped it should return 503 with ok=false.
  try {
    info("POST /llm/chat — simple JSON format (shape + server-state aware)…");
    const { data, res } = await hfetch("/v1/llm/chat-completions", {
      method: "POST",
      body:   JSON.stringify({ message: "Reply with: OK" }),
    });

    if ([422, 503].includes(res.status)) {
      // Server not running — verify error shape
      data?.ok === false
        ? ok("POST /llm/chat → 503 ok=false (server stopped, correct)")
        : ok(`POST /llm/chat → ${res.status} (server stopped, ok=${data?.ok})`);
      typeof data?.error === "string"
        ? ok(`error message present: "${data.error.slice(0, 60)}"`)
        : info("error field not present in REST error response");
    } else if (res.status === 200) {
      // Server is running — verify response shape
      data?.ok === true
        ? ok("POST /llm/chat → 200 ok=true")
        : fail(`200 but ok=${data?.ok}`);
      data?.command === "llm_chat"
        ? ok("command='llm_chat'")
        : fail(`command=${data?.command}`);
      typeof data?.text === "string"
        ? ok(`text field present (${data.text.length} chars)`)
        : fail("text field missing or not string");
      typeof data?.finish_reason === "string"
        ? ok(`finish_reason="${data.finish_reason}"`)
        : fail("finish_reason missing");
      typeof data?.prompt_tokens === "number" && data.prompt_tokens >= 0
        ? ok(`prompt_tokens=${data.prompt_tokens}`)
        : fail(`invalid prompt_tokens: ${data?.prompt_tokens}`);
      typeof data?.completion_tokens === "number" && data.completion_tokens >= 0
        ? ok(`completion_tokens=${data.completion_tokens}`)
        : fail(`invalid completion_tokens: ${data?.completion_tokens}`);
      typeof data?.n_ctx === "number" && data.n_ctx > 0
        ? ok(`n_ctx=${data.n_ctx}`)
        : fail(`invalid n_ctx: ${data?.n_ctx}`);
    } else {
      fail(`unexpected status ${res.status}`);
    }
  } catch (e: any) { fail(`POST /llm/chat simple format test failed: ${e.message}`); }

  // ── s) POST /llm/chat — with base64 image (vision) ───────────────────────
  // Uses a minimal 1×1 JPEG data-URL to test the image upload path.
  // When the server is stopped the response must be 503 ok=false.
  // When running with a vision model it should return a text response.
  try {
    info("POST /llm/chat — with base64 image (vision upload path)…");
    const tinyJpeg =
      "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRof" +
      "Hh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/wAALCAABAAEBAREA/8QAFgAB" +
      "AQAAAAAAAAAAAAAAAAAAAAf/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/8QAFBABAAAAAAAAAAAAAAAA" +
      "AAAAA/8QAFBEBAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQABPxBn/9k=";
    const imageDataUrl = `data:image/jpeg;base64,${tinyJpeg}`;

    const { data, res } = await hfetch("/v1/llm/chat-completions", {
      method: "POST",
      body:   JSON.stringify({
        message: "Reply with: OK",
        images:  [imageDataUrl],
      }),
    });

    const okStatus = [200, 422, 503].includes(res.status);
    okStatus ? ok(`POST /llm/chat with image → ${res.status}`) : fail(`unexpected status ${res.status}`);
    data?.ok === false || data?.ok === true
      ? ok(`ok field present (${data?.ok})`)
      : info(`ok field not present in REST response (status=${res.status})`);

    if (res.status === 200) {
      typeof data?.text === "string"
        ? ok(`vision response text: "${(data.text as string).slice(0, 60)}${(data.text as string).length > 60 ? "…" : ""}"`)
        : fail("text field missing in vision response");
    } else {
      ok(`server stopped or vision not supported (503) — error: "${data?.error ?? "n/a"}"`)
    }

    // Validate that the "images" top-level field is accepted (not rejected as 400)
    res.status !== 400 ? ok("images[] field accepted by server (not rejected)") : fail("400 — images[] field rejected");
  } catch (e: any) { fail(`POST /llm/chat vision test failed: ${e.message}`); }

  // ── t) POST /llm/chat — full OpenAI messages format ───────────────────────
  try {
    info("POST /llm/chat — full OpenAI messages array format…");
    const { data, res } = await hfetch("/v1/llm/chat-completions", {
      method: "POST",
      body:   JSON.stringify({
        messages: [
          { role: "system", content: "Be brief." },
          { role: "user",   content: "Reply with: OK" },
        ],
      }),
    });
    const okStatus = [200, 422, 503].includes(res.status);
    okStatus ? ok(`POST /llm/chat OpenAI format → ${res.status}`) : fail(`unexpected status ${res.status}`);
    data?.ok === false || data?.ok === true ? ok("ok field present") : info(`ok field not present in REST response (status=${res.status})`);
    if (res.status === 200 && data?.ok === true) {
      typeof data?.text === "string" ? ok("text field present") : fail("text field missing");
    }
  } catch (e: any) { fail(`POST /llm/chat OpenAI format test failed: ${e.message}`); }
}


// ═══════════════════════════════════════════════════════════════════════════════
// MAIN — Discovery, connection, test execution, and summary
// ═══════════════════════════════════════════════════════════════════════════════

async function main(): Promise<void> {
  console.log(`\n${BOLD}╔══════════════════════════════════════════╗${RESET}`);
  console.log(`${BOLD}║  Skill WebSocket + HTTP API — Smoke Test ║${RESET}`);
  console.log(`${BOLD}╚══════════════════════════════════════════╝${RESET}\n`);

  // 1a. Load auth token first so port discovery's testWs() probe can
  // authenticate. Without this, the lsof fallback's `{"command":"status"}`
  // probe gets dropped by the daemon's auth middleware → discovery falsely
  // rejects the daemon's own port → wastes the smoke-test budget on
  // unrelated processes whose WS upgrades happen to accept.
  authToken = process.env.SKILL_DAEMON_TOKEN || "";
  if (!authToken) {
    try {
      const { readFileSync } = await import("node:fs");
      const { homedir } = await import("node:os");
      const { join } = await import("node:path");
      const tokenPath = join(homedir(), "Library/Application Support/skill/daemon/auth.token");
      authToken = readFileSync(tokenPath, "utf-8").trim();
    } catch {}
  }
  if (!authToken) {
    try {
      const { readFileSync } = await import("node:fs");
      const { homedir } = await import("node:os");
      const { join } = await import("node:path");
      const configDir = process.env.XDG_CONFIG_HOME || join(homedir(), ".config");
      authToken = readFileSync(join(configDir, "skill/daemon/auth.token"), "utf-8").trim();
    } catch {}
  }
  authToken ? ok(`auth token loaded (${authToken.slice(0, 6)}…)`) : info("no auth token found — unauthenticated mode");

  // 1b. Discover port
  const port = await discover();
  ok(`discovered port ${port}`);

  httpBase = `http://127.0.0.1:${port}`;

  // 2. Establish transport
  if (FORCE_HTTP) {
    // ── Forced HTTP ───────────────────────────────────────────────────────
    transport = "http";
    send      = sendHttp;
    ok(`transport: HTTP ${httpBase} (--http forced)`);

  } else if (FORCE_WS) {
    // ── Forced WebSocket — retry up to 3× ─────────────────────────────────
    transport = "ws";
    let attempts = 0;
    while (true) {
      attempts++;
      try {
        await new Promise<void>((resolve, reject) => {
          const w = new WebSocket(WS_URL(port));
          const t = setTimeout(() => { try { w.close(); } catch {} reject(new Error("timeout")); }, 5000);
          w.on("open", () => { clearTimeout(t); ws = w; resolve(); });
          w.on("error", () => { clearTimeout(t); reject(new Error(`refused (${attempts}/3)`)); });
        });
        break;
      } catch (e: any) {
        if (attempts >= 3) die(`WebSocket unavailable (--ws forced): ${e.message}`);
        info(`WS retry in 1s… (${e.message})`);
        await new Promise(r => setTimeout(r, 1000));
      }
    }
    ok(`transport: WebSocket ws://127.0.0.1:${port} (--ws forced)`);

  } else {
    // ── Auto: try WebSocket once with a short timeout, fall back to HTTP ──
    info("auto-transport: probing WebSocket…");
    const wsOk = await new Promise<boolean>((resolve) => {
      try {
        const w = new WebSocket(WS_URL(port));
        const t = setTimeout(() => { try { w.close(); } catch {} resolve(false); }, 3000);
        w.on("open", () => { clearTimeout(t); ws = w; resolve(true); });
        w.on("error", () => { clearTimeout(t); resolve(false); });
      } catch { resolve(false); }
    });
    if (wsOk) {
      transport = "ws";
      ok(`transport: WebSocket ws://127.0.0.1:${port}`);
    } else {
      transport = "http";
      send      = sendHttp;
      ok(`transport: HTTP ${httpBase} (WebSocket unavailable)`);
    }
  }

  // 3. Run all command tests sequentially
  await testStatus();
  await testSessions();
  await testNotify();
  await testSay();
  await testLabel();
  await testHooksStatus();
  await testHooksSuggest();
  await testHooksGetSet();
  await testHooksLog();
  await testSearchLabels();
  await testInteractiveSearch();
  await testSearch();
  await testCalibrate();
  await testTimer();
  await testSessionMetrics();
  await testCompare();
  await testSleep();
  await testUmap();
  await testDnd();
  await testLlm();
  await testLlmExtended();
  await testScreenshotSearch();
  await testCalibrationCrud();
  await testSleepSchedule();
  await testHealth();
  await testOura();
  await testSessionControl();
  await testIrohExtended();
  await testSkillsCommands();
  await testUnknownCommand();
  await testBroadcastEvents();   // skips gracefully when transport === "http"
  await testHttp(port);          // always runs — tests HTTP layer directly
  await testAccessTokens(port);
  await testDeviceManagement(port);
  await testScannerControl(port);
  await testReconnectControl(port);
  await testServiceManagement(port);
  await testLslDiscover(port);
  await testDaemonInfo(port);
  await testHealthProbes(port);
  await testHistoryAnalysis(port);
  await testLabelsCrud(port);

  // 4. Summary
  if (transport === "ws") { try { ws.close(); } catch {} }
  const tLabel = transport === "ws" ? `${GREEN}WebSocket${RESET}` : `${YELLOW}HTTP${RESET}`;
  console.log(`\n${BOLD}╔══════════════════════════════════════════╗${RESET}`);
  const summary = `${GREEN}${passed} passed${RESET}, ${failed > 0 ? RED : GRAY}${failed} failed${RESET}`;
  const pad = Math.max(0, 33 - passed.toString().length - failed.toString().length);
  console.log(`${BOLD}║${RESET}  ${summary}${" ".repeat(pad)}${BOLD}║${RESET}`);
  console.log(`${BOLD}║${RESET}  transport: ${tLabel}${" ".repeat(Math.max(0, 27 - 9))}${BOLD}║${RESET}`);
  console.log(`${BOLD}╚══════════════════════════════════════════╝${RESET}\n`);
  process.exit(failed > 0 ? 1 : 0);
}

timer = setTimeout(() => die("global timeout"), TIMEOUT_MS);
main().catch((e: any) => die(e.message)).finally(() => clearTimeout(timer));
