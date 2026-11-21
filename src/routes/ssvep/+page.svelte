<!-- SPDX-License-Identifier: GPL-3.0-only -->
<!-- Copyright (C) 2026 NeuroSkill.com

This program is free software: you can redistribute it and/or modify
it under the terms of the GNU General Public License as published by
the Free Software Foundation, version 3 only. -->
<!--
  SSVEP / cVEP: select by looking. SSVEP targets flicker at different
  frequencies; cVEP targets flash one binary code, each shifted by its own lag.
  The daemon (`ssvep.rs`) detects which one the user looks at, runs its action
  and turns the page. This page only draws — SSVEP as sampled sinusoidal
  brightness (any frequency below half the refresh rate works), cVEP as black /
  white bits taken from elapsed time, so a late frame never shifts the code —
  and reports to the daemon when it starts drawing a cVEP code.
-->
<script lang="ts">
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { onDestroy, onMount } from "svelte";
import { Badge } from "#lib/components/ui/badge";
import { Button } from "#lib/components/ui/button";
import { ChipGroup } from "#lib/components/ui/chip-group";
import { getDeviceStatus } from "#lib/daemon/devices";
import {
  getSsvepLayouts,
  getSsvepStatus,
  onSsvepScores,
  onSsvepSelect,
  onSsvepState,
  pauseSsvep,
  type SsvepDetectorConfig,
  type SsvepLayout,
  type SsvepRun,
  type SsvepScoresEvent,
  setSsvepStimulus,
  startSsvep,
  stopSsvep,
} from "#lib/daemon/ssvep";
import { t } from "#lib/i18n/index.svelte";
import { openChatWithDraft } from "#lib/navigation";
import { addToast } from "#lib/stores/toast.svelte";
import { useWindowTitle } from "#lib/stores/window-title.svelte";
import type { DeviceStatus } from "#lib/types";

useWindowTitle("window.title.ssvep");

// ── State ──────────────────────────────────────────────────────────────────
let device = $state<DeviceStatus | null>(null);
let layouts = $state<SsvepLayout[]>([]);
let layoutId = $state("speller");
let detector = $state<SsvepDetectorConfig | null>(null);
/** The photosensitivity warning, acknowledged each time the window opens. */
let acknowledged = $state(false);
let run = $state<SsvepRun | null>(null);
let scores = $state<SsvepScoresEvent | null>(null);
let flashPosition = $state<number | null>(null);
let lastSelection = $state("");
let showScores = $state(false);
let busy = $state(false);
let error = $state("");
let baselineLeft = $state(0);
let calibrationLeft = $state(0);
/** cVEP: calibrate even when a saved calibration fits. */
let recalibrate = $state(false);
/** Measured display refresh rate (Hz); 0 until measured. */
let refreshHz = $state(0);
/** Share of stimulus frames that came late (0–1), updated once a second. */
let lateShare = $state(0);

const connected = $derived(device?.state === "connected");
const page = $derived(run ? (run.layout.pages[run.page] ?? null) : null);
const stimulusOn = $derived(run?.phase === "running");
const layoutFreqs = $derived.by(() => {
  const l = layouts.find((x) => x.id === layoutId);
  if (!l) return [];
  const n = Math.max(...l.pages.map((p) => p.targets.length));
  return (l.frequencies ?? detector?.frequencies ?? []).slice(0, n);
});
const selectedLayout = $derived(layouts.find((x) => x.id === layoutId) ?? null);
const isCvep = $derived((run ? run.paradigm : selectedLayout?.paradigm) === "cvep");
const shownFreqs = $derived(run ? run.frequencies : layoutFreqs);
const cvepBitRate = 60;
// SSVEP needs two frames per cycle of its fastest target; cVEP a frame per bit.
const refreshTooLow = $derived(
  refreshHz > 0 &&
    (isCvep
      ? refreshHz < 0.95 * (run?.bit_rate_hz ?? cvepBitRate)
      : shownFreqs.length > 0 && refreshHz < 2 * Math.max(...shownFreqs)),
);
const columns = $derived.by(() => {
  const n = page?.targets.length ?? 0;
  return n <= 4 ? 2 : n <= 6 ? 3 : n <= 12 ? 4 : n <= 24 ? 6 : 8;
});

function layoutName(l: SsvepLayout): string {
  return l.builtin ? t(`ssvep.layout.${l.id}`) : l.name;
}

function targetLabel(label: string): string {
  if (run?.layout.builtin && (run.layout.id === "yes-no" || run.layout.id === "cvep-yes-no")) {
    if (label === "Yes") return t("ssvep.target.yes");
    if (label === "No") return t("ssvep.target.no");
  }
  return label;
}

// ── Stimulus ───────────────────────────────────────────────────────────────
// Brightness is written straight to the elements every frame: going through
// Svelte state would re-render the page 60+ times a second.
let targetEls: (HTMLElement | null)[] = [];
let raf = 0;
let lastFrame = 0;
let frameInterval = 0;
let framesOn = 0;
let framesLate = 0;
let frameCountAt = 0;
/** cVEP: when this page started drawing the code (wall-clock ms), per run. */
let cvepT0: number | null = null;
let cvepRunId = 0;

function frame(now: number) {
  raf = requestAnimationFrame(frame);
  const r = run;
  const on = r?.phase === "running" || r?.phase === "calibration";
  if (on && lastFrame && frameInterval) {
    framesOn++;
    if (now - lastFrame > 1.5 * frameInterval) framesLate++;
  }
  lastFrame = now;
  if (now - frameCountAt > 1000) {
    lateShare = framesOn ? framesLate / framesOn : 0;
    framesOn = 0;
    framesLate = 0;
    frameCountAt = now;
  }
  if (!r) return;
  if (r.paradigm === "cvep") {
    drawCvep(r, now);
    return;
  }
  const n = r.layout.pages[r.page]?.targets.length ?? 0;
  for (let i = 0; i < n; i++) {
    const el = targetEls[i];
    if (!el) continue;
    if (on) {
      const level = 0.5 * (1 + Math.sin((2 * Math.PI * r.frequencies[i] * now) / 1000));
      const v = Math.round(255 * level);
      el.style.backgroundColor = `rgb(${v},${v},${v})`;
    } else {
      el.style.backgroundColor = "";
    }
  }
}

/** One cVEP frame: every target shows its bit of the code, shifted by its lag. */
function drawCvep(r: SsvepRun, now: number) {
  const drawing = r.phase === "running" || r.phase === "calibration";
  const n = r.phase === "calibration" ? 1 : (r.layout.pages[r.page]?.targets.length ?? 0);
  if (!drawing) {
    // The next start (resume) is a new stimulus: it is reported again.
    cvepT0 = null;
    for (const el of targetEls) if (el) el.style.backgroundColor = "";
    return;
  }
  const wall = performance.timeOrigin + now;
  if (cvepT0 === null || cvepRunId !== r.run_id) {
    cvepT0 = wall;
    cvepRunId = r.run_id;
    setSsvepStimulus(r.run_id, wall).catch((e) => (error = e instanceof Error ? e.message : String(e)));
  }
  const code = r.code ?? [];
  if (!code.length) return;
  const bit = Math.floor(((wall - cvepT0) / 1000) * (r.bit_rate_hz ?? cvepBitRate));
  for (let i = 0; i < n; i++) {
    const el = targetEls[i];
    if (!el) continue;
    const lag = r.phase === "calibration" ? 0 : (r.lags[i] ?? 0);
    const on = code[(((bit - lag) % code.length) + code.length) % code.length] === 1;
    el.style.backgroundColor = on ? "rgb(255,255,255)" : "rgb(0,0,0)";
  }
}

/** Median frame interval over ~1 s of animation frames. */
function measureRefresh(): Promise<number> {
  return new Promise((resolve) => {
    const intervals: number[] = [];
    let prev = 0;
    const tick = (now: number) => {
      if (prev) intervals.push(now - prev);
      prev = now;
      if (intervals.length < 90) requestAnimationFrame(tick);
      else {
        intervals.sort((a, b) => a - b);
        resolve(intervals[Math.floor(intervals.length / 2)]);
      }
    };
    requestAnimationFrame(tick);
  });
}

// ── Run control ────────────────────────────────────────────────────────────
async function start() {
  error = "";
  busy = true;
  try {
    run = await startSsvep(isCvep ? { layoutId, recalibrate } : { layoutId });
    scores = null;
    lastSelection = "";
  } catch (e) {
    error = e instanceof Error ? e.message : String(e);
  } finally {
    busy = false;
  }
}

async function stop() {
  busy = true;
  try {
    await stopSsvep();
  } catch (e) {
    error = e instanceof Error ? e.message : String(e);
  } finally {
    busy = false;
  }
}

async function setPaused(paused: boolean) {
  try {
    await pauseSsvep(paused);
  } catch (e) {
    error = e instanceof Error ? e.message : String(e);
  }
}

function onKey(e: KeyboardEvent) {
  // Escape always turns the flicker off.
  if (e.key === "Escape" && (run?.phase === "running" || run?.phase === "calibration")) {
    e.preventDefault();
    // A calibration cannot be paused: Escape ends the run.
    if (run.phase === "calibration") {
      stop();
      return;
    }
    setPaused(true);
  }
}

// ── Lifecycle ──────────────────────────────────────────────────────────────
let unsubs: (() => void)[] = [];
let unlistenStatus: UnlistenFn | null = null;
let baselineTimer: ReturnType<typeof setInterval> | null = null;
let flashTimer: ReturnType<typeof setTimeout> | null = null;

onMount(async () => {
  unsubs.push(
    onSsvepState((ev) => {
      run = ev.run;
      if (!ev.running) scores = null;
      if (ev.reason === "calibration_failed") error = `${t("ssvep.calibrationFailed")}: ${ev.error ?? ""}`;
      if (ev.reason === "calibrated_weak")
        addToast("warning", t("ssvep.calibrationWeak"), t("ssvep.calibrationWeakBody"));
    }),
    onSsvepScores((ev) => {
      if (run && ev.run_id === run.run_id) scores = ev;
    }),
    onSsvepSelect((ev) => {
      if (!run || ev.run_id !== run.run_id) return;
      lastSelection = targetLabel(ev.label);
      flashPosition = ev.page_before === ev.page ? ev.position : null;
      if (flashTimer) clearTimeout(flashTimer);
      flashTimer = setTimeout(() => (flashPosition = null), 400);
      if (ev.chat) {
        openChatWithDraft(ev.chat)
          .then(() => addToast("info", t("ssvep.sentToChat"), ev.chat ?? ""))
          .catch((e) => addToast("warning", t("ssvep.sentToChatFailed"), String(e)));
      }
    }),
  );
  baselineTimer = setInterval(() => {
    baselineLeft =
      run?.phase === "baseline"
        ? Math.max(0, Math.ceil((run.started_unix_ms + run.baseline_s * 1000 - Date.now()) / 1000))
        : 0;
    const calStart = run?.calibration_started_unix_ms;
    calibrationLeft =
      run?.phase === "calibration"
        ? Math.max(0, Math.ceil(((calStart ?? Date.now()) + run.calibration_s * 1000 - Date.now()) / 1000))
        : 0;
  }, 200);
  window.addEventListener("keydown", onKey);

  try {
    device = await getDeviceStatus<DeviceStatus>();
  } catch (_e) {}
  unlistenStatus = await listen<DeviceStatus>("status", (ev) => {
    device = ev.payload;
  });
  try {
    const l = await getSsvepLayouts();
    layouts = l.layouts;
    detector = l.detector;
    run = await getSsvepStatus();
  } catch (e) {
    error = e instanceof Error ? e.message : String(e);
  }

  frameInterval = await measureRefresh();
  refreshHz = frameInterval > 0 ? Math.round(1000 / frameInterval) : 0;
  raf = requestAnimationFrame(frame);
});

onDestroy(() => {
  cancelAnimationFrame(raf);
  for (const u of unsubs) u();
  unlistenStatus?.();
  if (baselineTimer) clearInterval(baselineTimer);
  if (flashTimer) clearTimeout(flashTimer);
  window.removeEventListener("keydown", onKey);
  // No run without its stimulus on screen.
  if (run) stopSsvep().catch(() => {});
});
</script>

<svelte:window onbeforeunload={() => run && stopSsvep().catch(() => {})} />

<main class="h-full flex flex-col bg-background text-foreground">
  {#if !run}
    <!-- ── Setup ─────────────────────────────────────────────────────────── -->
    <div class="flex-1 overflow-y-auto">
      <div class="max-w-2xl mx-auto p-6 flex flex-col gap-5">
        <div>
          <h1 class="text-ui-xl font-semibold">{t("ssvep.title")}</h1>
          <p class="text-ui-base text-muted-foreground mt-1">{t("ssvep.desc")}</p>
        </div>

        <section class="rounded-xl border border-red-500/30 bg-red-500/[0.06] p-4 flex flex-col gap-3" role="alert">
          <h2 class="text-ui-base font-semibold text-red-600 dark:text-red-400">⚠ {t("ssvep.warningTitle")}</h2>
          <p class="text-ui-sm">{t("ssvep.warningBody")}</p>
          <label class="flex items-start gap-2 text-ui-sm font-medium cursor-pointer select-none">
            <input type="checkbox" class="mt-0.5" bind:checked={acknowledged} />
            {t("ssvep.warningAck")}
          </label>
        </section>

        <section class="flex flex-col gap-2">
          <h2 class="text-ui-sm font-semibold uppercase tracking-wider text-muted-foreground/70">
            {t("ssvep.device")}
          </h2>
          {#if connected}
            <p class="text-ui-base">
              {device?.device_name ?? ""}
              <span class="text-muted-foreground">· {(device?.channel_names ?? []).join(", ")}</span>
            </p>
            <p class="text-ui-sm text-muted-foreground">{t("ssvep.electrodeHint")}</p>
          {:else}
            <p class="text-ui-base text-amber-600 dark:text-amber-400">{t("ssvep.noDevice")}</p>
          {/if}
        </section>

        <section class="flex flex-col gap-2">
          <h2 class="text-ui-sm font-semibold uppercase tracking-wider text-muted-foreground/70">
            {t("ssvep.layout")}
          </h2>
          <ChipGroup
            items={layouts.map((l) => l.id)}
            selected={layoutId}
            onselect={(id) => (layoutId = id)}
            labelFn={(id) => {
              const l = layouts.find((x) => x.id === id);
              return l ? layoutName(l) : id;
            }}
          />
          <p class="text-ui-sm text-muted-foreground">
            {layouts.find((l) => l.id === layoutId)?.builtin ? t(`ssvep.layoutDesc.${layoutId}`) : ""}
            <!-- Built-in descriptions already say how many targets there are. -->
            {#if isCvep && selectedLayout && !selectedLayout.builtin}
              <span class="tabular-nums">
                ({t("ssvep.cvepInfo", {
                  n: Math.max(...selectedLayout.pages.map((p) => p.targets.length)),
                })})
              </span>
            {:else if !isCvep && layoutFreqs.length}
              <span class="tabular-nums">({layoutFreqs.join(", ")} Hz)</span>
            {/if}
          </p>
          {#if isCvep}
            <p class="text-ui-sm text-muted-foreground">{t("ssvep.cvepCalibrationHint")}</p>
            <label class="flex items-center gap-2 text-ui-sm cursor-pointer select-none">
              <input type="checkbox" bind:checked={recalibrate} />
              {t("ssvep.recalibrate")}
            </label>
          {/if}
        </section>

        <section class="flex flex-col gap-1 text-ui-sm text-muted-foreground">
          <p>{t("ssvep.howTo")}</p>
          {#if refreshHz}
            <p class:text-amber-600={refreshTooLow} class:dark:text-amber-400={refreshTooLow}>
              {t("ssvep.refresh", { hz: refreshHz })}
              {#if refreshTooLow}— {isCvep ? t("ssvep.refreshTooLowCvep") : t("ssvep.refreshTooLow")}{/if}
            </p>
          {/if}
        </section>

        {#if error}
          <p class="text-ui-sm text-red-600 dark:text-red-400">{error}</p>
        {/if}

        <div>
          <Button onclick={start} disabled={!acknowledged || !connected || busy || refreshTooLow}>
            {t("ssvep.start")}
          </Button>
        </div>
      </div>
    </div>
  {:else}
    <!-- ── Run ───────────────────────────────────────────────────────────── -->
    <header class="flex items-center gap-2 px-4 py-2 border-b border-border dark:border-white/[0.06] flex-wrap">
      <span class="text-ui-base font-semibold">{layoutName(run.layout)}</span>
      <Badge variant="outline" class="text-ui-xs uppercase">{t(`ssvep.phase.${run.phase}`)}</Badge>
      {#if run.coverage === "none"}
        <span class="text-ui-xs text-amber-600 dark:text-amber-400">{t("ssvep.coverageNone")}</span>
      {:else if run.coverage === "parietal"}
        <span class="text-ui-xs text-amber-600 dark:text-amber-400">{t("ssvep.coverageParietal")}</span>
      {/if}
      {#if run.template_reliability != null}
        <span
          class="text-ui-xs {run.template_reliability < 0.3
            ? 'text-amber-600 dark:text-amber-400'
            : 'text-muted-foreground'}"
        >
          {t("ssvep.reliability", { pct: Math.round(run.template_reliability * 100) })}
        </span>
      {/if}
      {#if run.paradigm === "ssvep" && run.phase !== "baseline" && scores && !scores.normalized}
        <span class="text-ui-xs text-amber-600 dark:text-amber-400">{t("ssvep.noBaseline")}</span>
      {/if}
      {#if (stimulusOn || run.phase === "calibration") && lateShare > 0.05}
        <span class="text-ui-xs text-amber-600 dark:text-amber-400">
          {t("ssvep.framesLate", { pct: Math.round(lateShare * 100) })}
        </span>
      {/if}
      <span class="ml-auto"></span>
      <Button variant="ghost" size="sm" onclick={() => (showScores = !showScores)}>
        {showScores ? t("ssvep.hideScores") : t("ssvep.showScores")}
      </Button>
      {#if run.phase === "running"}
        <Button variant="outline" size="sm" onclick={() => setPaused(true)}>{t("ssvep.pause")}</Button>
      {:else if run.phase === "paused"}
        <Button variant="outline" size="sm" onclick={() => setPaused(false)}>{t("ssvep.resume")}</Button>
      {/if}
      <Button variant="destructive" size="sm" onclick={stop} disabled={busy}>{t("ssvep.stop")}</Button>
    </header>

    {#if run.layout.pages.some((p) => p.targets.some((x) => x.action?.kind === "type"))}
      <div class="px-4 py-3 border-b border-border dark:border-white/[0.06]">
        <div
          class="min-h-10 rounded-lg border border-border dark:border-white/[0.08] bg-muted/40 px-3 py-2
                 text-ui-lg font-mono whitespace-pre-wrap break-words"
          aria-live="polite"
        >{run.text}<span class="animate-pulse text-muted-foreground">▌</span></div>
      </div>
    {/if}

    <div
      class="flex-1 relative flex items-center justify-center p-6 min-h-0
             {run.phase === 'baseline' || run.phase === 'paused' ? 'pt-24' : ''}"
    >
      {#if run.phase === "calibration"}
        <!-- cVEP calibration: one target, the unshifted code. -->
        <div class="flex flex-col items-center gap-4 text-center">
          <p class="text-ui-lg font-semibold">{t("ssvep.calibrationTitle")}</p>
          <p class="text-ui-base text-muted-foreground max-w-md">
            {t("ssvep.calibrationBody", { s: calibrationLeft })}
          </p>
          <div bind:this={targetEls[0]} class="w-64 h-64 max-w-full rounded-2xl bg-neutral-700"></div>
        </div>
      {:else if page}
        <div
          class="grid gap-6 w-full h-full max-w-5xl content-center"
          style="grid-template-columns: repeat({columns}, minmax(0, 1fr));"
        >
          {#each page.targets as target, i (`${run.page}-${i}`)}
            {@const leading = scores?.leader === i && (scores?.dwell ?? 0) > 0}
            <div
              bind:this={targetEls[i]}
              class="relative aspect-square max-h-full w-full mx-auto rounded-2xl bg-neutral-700
                     flex items-center justify-center transition-[box-shadow] duration-150
                     {flashPosition === i ? 'ring-8 ring-violet-500' : ''}"
              style:box-shadow={leading && detector
                ? `0 0 0 ${Math.min(1, (scores?.dwell ?? 0) / detector.dwell) * 10}px rgb(139 92 246 / 0.8)`
                : undefined}
            >
              <span
                class="rounded-lg bg-black/80 text-white px-3 py-1.5 font-semibold tracking-wide
                       pointer-events-none select-none {page.targets.length > 12 ? 'text-ui-lg' : 'text-ui-xl'}"
              >
                {targetLabel(target.label)}
              </span>
              {#if showScores}
                <span class="absolute bottom-2 right-3 text-ui-xs tabular-nums rounded bg-black/70 text-white px-1.5">
                  {run.paradigm === "cvep" ? t("ssvep.lag", { lag: run.lags[i] }) : `${run.frequencies[i]} Hz`}{scores
                    ? ` · ${scores.scores[i]?.toFixed(2)}`
                    : ""}
                </span>
              {/if}
            </div>
          {/each}
        </div>
      {/if}

      {#if run.phase === "baseline"}
        <!-- At the top, clear of the targets and their labels. -->
        <div class="absolute inset-x-0 top-1 flex justify-center pointer-events-none">
          <div class="rounded-xl bg-background/90 border border-border px-6 py-4 text-center shadow-lg">
            <p class="text-ui-lg font-semibold">{t("ssvep.baselineTitle")}</p>
            <p class="text-ui-base text-muted-foreground">{t("ssvep.baselineBody", { s: baselineLeft })}</p>
          </div>
        </div>
      {:else if run.phase === "paused"}
        <!-- At the top, clear of the targets and their labels. -->
        <div class="absolute inset-x-0 top-1 flex justify-center pointer-events-none">
          <div class="rounded-xl bg-background/90 border border-border px-6 py-4 text-center shadow-lg">
            <p class="text-ui-lg font-semibold">{t("ssvep.pausedTitle")}</p>
            <p class="text-ui-base text-muted-foreground">{t("ssvep.pausedBody")}</p>
          </div>
        </div>
      {/if}
    </div>

    <footer class="px-4 py-2 border-t border-border dark:border-white/[0.06] flex items-center gap-3 text-ui-sm text-muted-foreground">
      <span>{t("ssvep.selections", { n: run.selections })}</span>
      {#if lastSelection}<span>· {t("ssvep.lastSelection", { label: lastSelection })}</span>{/if}
      {#if showScores && run.channels.length}
        <span class="ml-auto">{t("ssvep.channelsUsed", { channels: run.channels.join(", ") })}</span>
      {/if}
      {#if error}<span class="text-red-600 dark:text-red-400">{error}</span>{/if}
    </footer>
  {/if}
</main>
