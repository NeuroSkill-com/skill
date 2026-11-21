// SPDX-License-Identifier: GPL-3.0-only
// Concurrent subscriptions share one daemon WebSocket (ws.ts).
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async () => ({ token: "t" })),
}));
vi.mock("#lib/daemon/http", () => ({
  getDaemonPort: vi.fn(async () => 18444),
}));

class FakeSocket {
  static CONNECTING = 0;
  static OPEN = 1;
  static instances: FakeSocket[] = [];
  readyState = FakeSocket.CONNECTING;
  onopen: (() => void) | null = null;
  onmessage: ((m: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  constructor(public url: string) {
    FakeSocket.instances.push(this);
  }
  send() {}
  close() {}
}

describe("connectDaemonWs", () => {
  beforeEach(() => {
    FakeSocket.instances = [];
    vi.stubGlobal("WebSocket", FakeSocket);
    vi.resetModules();
  });
  afterEach(() => vi.unstubAllGlobals());

  it("opens one socket for subscriptions made back to back", async () => {
    const ws = await import("#lib/daemon/ws");
    const got: string[] = [];
    ws.onDaemonEvent("SsvepState", (e) => got.push(e.type));
    ws.onDaemonEvent("SsvepScores", (e) => got.push(e.type));
    ws.onDaemonEvent("SsvepSelect", (e) => got.push(e.type));
    await ws.connectDaemonWs();
    await new Promise((r) => setTimeout(r, 0));
    expect(FakeSocket.instances).toHaveLength(1);

    // So each event is delivered once.
    FakeSocket.instances[0].onmessage?.({ data: JSON.stringify({ type: "SsvepState", ts_unix_ms: 0, payload: {} }) });
    expect(got).toEqual(["SsvepState"]);
  });
});
