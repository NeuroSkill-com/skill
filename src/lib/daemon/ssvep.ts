// SPDX-License-Identifier: GPL-3.0-only
/**
 * SSVEP and cVEP runs (daemon: `ssvep.rs`, `routes/ssvep.rs`): start, steer and
 * follow a run in which the user selects targets by looking at them. SSVEP
 * targets flicker at their own frequencies; cVEP targets flash one binary code,
 * each shifted by its own lag.
 */
import { daemonGet, daemonPost } from "./http";
import { onDaemonEvent } from "./ws";

export type SsvepAction =
  | { kind: "none" }
  | { kind: "type"; text: string }
  | { kind: "backspace" }
  | { kind: "clear" }
  | { kind: "send" }
  | { kind: "chat"; text: string }
  | { kind: "stop" };

export interface SsvepTarget {
  label: string;
  action?: SsvepAction;
  /** Page to turn to after the selection. */
  goto?: number;
}

export type SsvepParadigm = "ssvep" | "cvep";

export interface SsvepLayout {
  id: string;
  name: string;
  paradigm?: SsvepParadigm;
  /** cVEP: lag (bits) of target position `i` on every page; absent: spread over the code. */
  lags?: number[];
  /** Frequency (Hz) of target position `i` on every page; absent: the detector's. */
  frequencies?: number[];
  pages: { targets: SsvepTarget[] }[];
  builtin?: boolean;
}

export interface SsvepDetectorConfig {
  frequencies: number[];
  harmonics: number;
  window_s: number;
  step_s: number;
  sub_bands: number;
  dwell: number;
  min_margin: number;
  refractory_s: number;
}

export type SsvepPhase = "baseline" | "calibration" | "running" | "paused";
export type SsvepCoverage = "occipital" | "parietal" | "none";

export interface SsvepRun {
  run_id: number;
  layout: SsvepLayout;
  paradigm: SsvepParadigm;
  /** SSVEP: frequency (Hz) per target position. */
  frequencies: number[];
  /** cVEP: lag (bits) per target position. */
  lags: number[];
  /** cVEP: the code (0/1 per bit) and its rate. */
  code?: number[];
  bit_rate_hz?: number;
  /** cVEP: when the page started drawing the code (Unix ms). */
  stimulus_t0_unix_ms: number | null;
  calibration_s: number;
  calibration_started_unix_ms: number | null;
  /** cVEP: how repeatable the calibration's response is (0–1). */
  template_reliability: number | null;
  page: number;
  text: string;
  phase: SsvepPhase;
  started_unix_ms: number;
  baseline_s: number;
  selections: number;
  channels: string[];
  coverage: SsvepCoverage | null;
  normalized: boolean;
  device_kind: string | null;
  device_id: string | null;
}

export interface SsvepStateEvent {
  running: boolean;
  run: SsvepRun | null;
  /** `started`, `baseline_done`, `calibrating`, `calibrated`, `calibrated_weak`,
   *  `calibration_failed`, `paused`, `resumed`, `stopped`, `selected`, `replaced`. */
  reason: string | null;
  error?: string | null;
}

export interface SsvepScoresEvent {
  run_id: number;
  /** Per target position; 1 = resting level once normalized. */
  scores: number[];
  leader: number;
  margin: number;
  dwell: number;
  normalized: boolean;
  baseline: boolean;
  device_kind: string;
  device_id: string | null;
}

export interface SsvepSelectEvent {
  run_id: number;
  position: number;
  label: string;
  /** SSVEP: the target's frequency (Hz). */
  frequency?: number;
  /** cVEP: the target's lag (bits). */
  lag?: number;
  action: SsvepAction;
  page_before: number;
  page: number;
  text: string;
  /** Text to hand to the chat as a draft. */
  chat?: string;
  margin: number;
  device_kind: string;
  device_id: string | null;
}

interface Reply {
  ok: boolean;
  error?: string;
}

function check<T extends Reply>(r: T): T {
  if (!r.ok) throw new Error(r.error ?? "SSVEP request failed");
  return r;
}

export async function getSsvepStatus(): Promise<SsvepRun | null> {
  return check(await daemonGet<Reply & { run: SsvepRun | null }>("/v1/ssvep/status")).run;
}

export async function startSsvep(req: {
  layoutId?: string;
  layout?: SsvepLayout;
  baselineS?: number;
  calibrationS?: number;
  /** cVEP: calibrate even when a saved calibration fits. */
  recalibrate?: boolean;
}): Promise<SsvepRun> {
  return check(await daemonPost<Reply & { run: SsvepRun }>("/v1/ssvep/start", req)).run;
}

export async function stopSsvep(): Promise<void> {
  check(await daemonPost<Reply>("/v1/ssvep/stop", {}));
}

export async function pauseSsvep(paused: boolean): Promise<void> {
  check(await daemonPost<Reply>("/v1/ssvep/pause", { paused }));
}

/** cVEP: the page started drawing the code at `t0UnixMs`. */
export async function setSsvepStimulus(runId: number, t0UnixMs: number): Promise<void> {
  check(await daemonPost<Reply>("/v1/ssvep/stimulus", { runId, t0UnixMs }));
}

export interface SsvepLayouts {
  layouts: SsvepLayout[];
  detector: SsvepDetectorConfig;
  baselineS: number;
  cvep: { code: number[]; bit_rate_hz: number; dwell: number; min_gap: number; window_cycles: number };
  calibrationS: number;
}

export async function getSsvepLayouts(): Promise<SsvepLayouts> {
  return check(await daemonGet<Reply & SsvepLayouts>("/v1/ssvep/layouts"));
}

/** Replace the user's own layouts (built-ins are not stored). */
export async function setSsvepLayouts(layouts: SsvepLayout[]): Promise<SsvepLayouts> {
  return check(await daemonPost<Reply & SsvepLayouts>("/v1/ssvep/layouts", { layouts }));
}

export function onSsvepState(handler: (ev: SsvepStateEvent) => void): () => void {
  return onDaemonEvent("SsvepState", (ev) => handler(ev.payload as unknown as SsvepStateEvent));
}

export function onSsvepScores(handler: (ev: SsvepScoresEvent) => void): () => void {
  return onDaemonEvent("SsvepScores", (ev) => handler(ev.payload as unknown as SsvepScoresEvent));
}

export function onSsvepSelect(handler: (ev: SsvepSelectEvent) => void): () => void {
  return onDaemonEvent("SsvepSelect", (ev) => handler(ev.payload as unknown as SsvepSelectEvent));
}
