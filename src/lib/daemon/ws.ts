// SPDX-License-Identifier: GPL-3.0-only
// WebSocket client for daemon event stream (/v1/events).
// Replaces Tauri IPC Channels for EEG/PPG/IMU streaming + band power.

import { getDaemonPort } from "./http";

export interface DaemonEvent {
  type: string;
  ts_unix_ms: number;
  correlation_id?: string | null;
  payload: Record<string, unknown>;
}

export type EventHandler = (event: DaemonEvent) => void;

// Per-sample event types the daemon filters by default — must opt in via
// `{command:"subscribe",events:[...]}`. Mirrors `HIGH_RATE_EVENT_TYPES`
// in `crates/skill-daemon/src/handlers.rs`. Adding a handler for any of
// these via `onDaemonEvent` triggers an automatic subscribe; the last
// handler being removed triggers unsubscribe.
const HIGH_RATE_EVENT_TYPES: ReadonlySet<string> = new Set([
  "EegSample",
  "EegBands",
  "ImuSample",
  "PpgSample",
  "FnirsSample",
  "SensorSample",
  "SignalQuality",
]);

let _ws: WebSocket | null = null;
const _handlers = new Map<string, Set<EventHandler>>();
const _globalHandlers = new Set<EventHandler>();
let _reconnectTimer: ReturnType<typeof setTimeout> | null = null;
let _token: string | null = null;

/**
 * Compute the high-rate event types that should be subscribed to right now.
 * A global handler (`onAnyDaemonEvent`) wants everything; otherwise we only
 * subscribe to types with at least one registered handler.
 */
function desiredHighRateSubscriptions(): string[] {
  if (_globalHandlers.size > 0) {
    return Array.from(HIGH_RATE_EVENT_TYPES);
  }
  return Array.from(HIGH_RATE_EVENT_TYPES).filter((t) => (_handlers.get(t)?.size ?? 0) > 0);
}

/**
 * Send subscribe/unsubscribe so the daemon's per-connection subscribed set
 * matches what this client actually wants. Idempotent: always clears then
 * re-adds, so it's safe to call on initial connect, reconnect, or
 * whenever handlers are added/removed.
 */
function syncSubscriptions(): void {
  if (_ws?.readyState !== WebSocket.OPEN) return;
  const desired = desiredHighRateSubscriptions();
  _ws.send(JSON.stringify({ command: "unsubscribe", events: ["*"] }));
  if (desired.length > 0) {
    _ws.send(JSON.stringify({ command: "subscribe", events: desired }));
  }
}

async function getWsUrl(): Promise<string> {
  const port = await getDaemonPort();
  const tokenParam = _token ? `?token=${encodeURIComponent(_token)}` : "";
  return `ws://127.0.0.1:${port}/v1/events${tokenParam}`;
}

/** In-flight connection attempt, shared by concurrent callers. */
let _connecting: Promise<void> | null = null;

/** Connect to the daemon WebSocket event stream. */
export async function connectDaemonWs(): Promise<void> {
  if (_ws && (_ws.readyState === WebSocket.OPEN || _ws.readyState === WebSocket.CONNECTING)) {
    return;
  }
  // A page that subscribes to several events in a row calls this once per
  // subscription before the first socket exists (it is created after an
  // await). Each call used to open its own socket, and every event then
  // arrived once per socket. One attempt at a time.
  _connecting ??= openSocket().finally(() => {
    _connecting = null;
  });
  return _connecting;
}

async function openSocket(): Promise<void> {
  try {
    // Get token from bootstrap
    const { invoke } = await import("@tauri-apps/api/core");
    const bootstrap = await invoke<{ token: string }>("get_daemon_bootstrap");
    _token = bootstrap.token;
  } catch {
    _token = null;
  }

  const url = await getWsUrl();
  _ws = new WebSocket(url);

  _ws.onopen = () => {
    import("./status.svelte").then(({ setDaemonConnected }) => setDaemonConnected()).catch(() => {});
    // Re-sync subscriptions on every (re)connect so EEG/PPG/IMU streams
    // resume automatically.
    syncSubscriptions();
  };

  _ws.onmessage = (msg) => {
    try {
      const event: DaemonEvent = JSON.parse(msg.data);
      // Dispatch to type-specific handlers
      const handlers = _handlers.get(event.type);
      if (handlers) {
        for (const h of handlers) h(event);
      }
      // Dispatch to global handlers
      for (const h of _globalHandlers) h(event);
    } catch {
      // Ignore malformed messages
    }
  };

  _ws.onclose = () => {
    _ws = null;
    import("./status.svelte").then(({ setDaemonDisconnected }) => setDaemonDisconnected()).catch(() => {});
    scheduleReconnect();
  };

  _ws.onerror = () => {
    import("./status.svelte").then(({ notifyDaemonError }) => notifyDaemonError("WebSocket error")).catch(() => {});
    _ws?.close();
  };
}

function scheduleReconnect() {
  if (_reconnectTimer) return;
  if (_handlers.size === 0 && _globalHandlers.size === 0) return;
  _reconnectTimer = setTimeout(async () => {
    _reconnectTimer = null;
    // Health-check before reconnecting
    try {
      const port = await getDaemonPort();
      const resp = await fetch(`http://127.0.0.1:${port}/healthz`, { signal: AbortSignal.timeout(2000) });
      if (!resp.ok) return scheduleReconnect();
    } catch {
      return scheduleReconnect();
    }
    connectDaemonWs().catch(() => {});
  }, 3000);
}

/** Subscribe to a specific event type. Returns an unsubscribe function. */
export function onDaemonEvent(type: string, handler: EventHandler): () => void {
  const isHighRate = HIGH_RATE_EVENT_TYPES.has(type);
  const wasEmpty = isHighRate && (_handlers.get(type)?.size ?? 0) === 0;
  if (!_handlers.has(type)) _handlers.set(type, new Set());
  _handlers.get(type)?.add(handler);
  // Auto-connect on first subscription
  connectDaemonWs().catch(() => {});
  if (wasEmpty) syncSubscriptions();
  return () => {
    _handlers.get(type)?.delete(handler);
    const becameEmpty = isHighRate && (_handlers.get(type)?.size ?? 0) === 0;
    if (_handlers.get(type)?.size === 0) _handlers.delete(type);
    if (becameEmpty) syncSubscriptions();
  };
}

/** Subscribe to all events. Returns an unsubscribe function. */
export function onAnyDaemonEvent(handler: EventHandler): () => void {
  const wasEmpty = _globalHandlers.size === 0;
  _globalHandlers.add(handler);
  connectDaemonWs().catch(() => {});
  if (wasEmpty) syncSubscriptions();
  return () => {
    _globalHandlers.delete(handler);
    if (_globalHandlers.size === 0) syncSubscriptions();
  };
}

/** Disconnect the WebSocket. */
export function disconnectDaemonWs(): void {
  if (_reconnectTimer) {
    clearTimeout(_reconnectTimer);
    _reconnectTimer = null;
  }
  _ws?.close();
  _ws = null;
}

/** Check if the WebSocket is connected. */
export function isDaemonWsConnected(): boolean {
  return _ws?.readyState === WebSocket.OPEN;
}

/** Inject a synthetic event into the dispatch pipeline (used by Virtual EEG). */
export function injectDaemonEvent(event: DaemonEvent): void {
  const handlers = _handlers.get(event.type);
  if (handlers) {
    for (const h of handlers) h(event);
  }
  for (const h of _globalHandlers) h(event);
}
