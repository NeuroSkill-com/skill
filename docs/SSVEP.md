# SSVEP / cVEP control

Select by looking. Two paradigms share one window, API and run machinery:

- **SSVEP** — targets flicker at different frequencies; the visual cortex
  follows the one the user looks at. No training: a few seconds of rest start
  each run.
- **cVEP** (code-modulated VEP) — every target flashes one binary code, each
  shifted by its own lag. Many more targets (a 31-target one-look speller), at
  the cost of a one-off ~40 s calibration per headset and montage.

> ⚠ The stimulus flickers (SSVEP, 8–15 Hz) or flashes fast and irregularly
> (cVEP), the stimuli most likely to trigger photosensitive seizures. The window requires the warning to be acknowledged
> each time it opens, and Esc turns the flicker off.

## Pieces

| Where | What |
|---|---|
| `crates/skill-eeg/src/ssvep.rs` | SSVEP detector: filter-bank CCA, resting baseline |
| `crates/skill-eeg/src/cvep.rs` | cVEP detector: m-sequence, calibration → template + spatial filter, shifted-template correlation |
| `crates/skill-eeg/src/vep.rs` | Shared: electrode choice, band-pass, dwell / margin / refractory gate |
| `crates/skill-settings/src/ssvep.rs` | Settings: detector tuning, baseline length, layouts (built-in + user's) |
| `crates/skill-daemon-state/src/ssvep.rs` | `SsvepHub`: the run, shared by routes and the session; marker queue |
| `crates/skill-daemon/src/session/pipeline.rs` | `push_ssvep`: the session's detector follows the run |
| `crates/skill-daemon/src/ssvep.rs` | The run: phases, selections, actions, events, markers |
| `crates/skill-daemon/src/routes/ssvep.rs` | HTTP API |
| `crates/skill-app/src/pages/ssvep.rs` | Stimulus and feedback (draws only) |
| `src/lib/daemon/ssvep.ts` | Typed client and event subscriptions |

## SSVEP detection

Every 0.25 s, over the last 2 s of the occipital/parietal channels (O*, PO*,
Iz, then P*; all channels if there are none, with a warning):

1. band-pass the window into 5 sub-bands (6–88 Hz, 14–88 Hz, …);
2. in each, the largest canonical correlation ρₖ between the channels and
   sin/cos references at each target's first 3 harmonics;
3. score = Σₖ (k⁻¹·²⁵ + 0.25) · ρₖ².

Raw scores are biased: resting alpha alone lifts the targets near 10 Hz. So a
run starts with `baseline_s` (default 6 s) of rest with the stimulus off, and
every later score is divided by that target's resting score (1 = rest).

A target is selected when it has led the runner-up by `min_margin` (1.6) for
`dwell` (3) updates in a row; then nothing is selected for `refractory_s` (1 s).
A page turn clears the window, since it held the old page's response.

Tuning: `cargo test --release -p skill-eeg --lib ssvep::tests::threshold_sweep
-- --ignored --nocapture` prints false selections per minute of rest against
accuracy and time to select, for a grid of `min_margin` × `dwell`.

## cVEP detection

The code is a 63-bit m-sequence at 60 bit/s (a 1.05 s cycle; one bit per frame
at 60 Hz). Target `i` shows the code delayed by `lags[i]` bits. An m-sequence's
circular autocorrelation is −1 at every non-zero shift, so shifts are
near-orthogonal.

- **Calibration** (first run on a device + montage + code, or on request):
  `calibration_s` (40 s, ~38 cycles) looking at one target showing the
  unshifted code. EEG is band-passed 2–40 Hz (causal; its fixed lag is learned
  into the template). The mean response per point of the cycle is the
  template; a spatial filter maximising its SNR over the residual noise is
  learned with it (generalised eigenproblem). *Reliability* is the correlation
  of the responses from odd and even cycles; under 0.3 the run warns. Templates
  are saved in `<data dir>/cvep_templates.json`, keyed by device kind + id,
  channel names, sample rate, code and band.
- **Detection**, every 0.25 s over the last 2 cycles: the spatially filtered
  EEG is correlated with the template shifted by each target's lag. Selection:
  lead the runner-up by `min_gap` (0.1 correlation) for 3 updates, then 1 s
  refractory.
- **Timing.** Phase is the signal. The page draws bit `⌊(now − t0)·rate⌋`
  from wall-clock time (a late frame skips a bit, never shifts the code) and
  reports `t0` (`POST /v1/ssvep/stimulus`) whenever it starts drawing; the
  detector lines `t0` up with the EEG timestamps (Unix seconds). A constant
  delay (display, Bluetooth) is learned into the template; a *change* of more
  than ~10 ms from calibration costs selections, and ≥ 20 ms picks the
  neighbouring target. Recalibrate after changing display or headset.

Tuning: `cargo test --release -p skill-eeg --lib
cvep::tests::threshold_and_timing_sweep -- --ignored --nocapture` prints
accuracy, false selections and speed against `min_gap` and window, and the
timing-drift tolerance. Synthetic numbers (31 targets): 100 % of selections
right, none in 2 min of rest, ~2.7 s per selection — real heads will do worse.

## Layouts

A layout is pages of targets for one `paradigm` (`ssvep` | `cvep`); target `i`
of every page uses frequency `i` (SSVEP) or lag `i` (cVEP), so one detector —
and one baseline or template — serves the whole run. A target has a label,
an action (`none`, `type`, `backspace`, `clear`, `send`, `chat`, `stop`) and an
optional `goto` page. Built in: `yes-no` (8, 13 Hz), `directions` (8, 10, 12,
14 Hz), `speller` (7 targets, 8–14 Hz: six letter groups + send, each group a
page of six characters + back); and for cVEP `cvep-yes-no` (lags 0, 31),
`cvep-directions`, `cvep-speller` (31 targets on one page, lags 2 bits apart:
A–Z, space, backspace, `.`, `?`, send). `send` and `chat` open the chat with
the text as a draft; nothing is sent without the user.

## Waveform

Each run draws its targets as a `sine` or a `square` (chosen on the page, or
`waveform` when starting). SSVEP: a sine at the target's frequency, or a
square wave (fully on for the sine's top half) — square gives a stronger
response with harmonics, sine is gentler on the eyes. cVEP: each code bit
fully on or off (square), or eased from the bit before with a raised cosine
(sine). A sine code runs at most 15 bits/s (`SINE_MAX_BIT_RATE_HZ`, four
frames a bit on a 60 Hz screen — at the default 60 bits/s each bit would get
one frame, catching the ease at a drifting point and blurring the code), so a
code cycle takes ~4 s instead of ~1 s and selections are slower; the default
calibration length stretches to the slower code's minimum. The default is the
one each paradigm had before there was a choice
(SSVEP sine, cVEP square). A cVEP template is learned for one waveform: the
template key gains `|sine` for sine runs, so square templates saved earlier
still fit and a sine run calibrates once.

## API

| | |
|---|---|
| `GET  /v1/ssvep/status` | `{running, run}` |
| `POST /v1/ssvep/start` | `{layoutId \| layout, baselineS?, calibrationS?, recalibrate?, waveform?}` — needs a streaming EEG device; `waveform` is `"sine"` or `"square"` (default: SSVEP sine, cVEP square) |
| `POST /v1/ssvep/stop` | end the run |
| `POST /v1/ssvep/pause` | `{paused}` (not during a baseline or calibration) |
| `POST /v1/ssvep/stimulus` | cVEP: `{runId, t0UnixMs}`, when the page started drawing the code |
| `GET  /v1/ssvep/layouts` | layouts, detector settings, baseline length |
| `POST /v1/ssvep/layouts` | replace the user's layouts `{layouts}` |

Events: `SsvepState` (`{running, run, reason, error}` on every change; cVEP
reasons include `calibrating`, `calibrated`, `calibrated_weak`,
`calibration_failed`), `SsvepScores`
(every update), `SsvepSelect` (each selection; `chat` when text is handed
over). Scores and selections carry `device_kind` / `device_id`.

## Recording

Markers with source `ssvep` go into the recording's `_markers` sidecar (and so
into BIDS `events.tsv`): run start/end, stimulus on/off, each selection
(`SSVEP select: <label> (<f> Hz)` / `cVEP select: <label> (lag <n>)`), each
cVEP code start (stamped with the page's `t0`, so recordings can be re-analysed
offline), calibration results and sent text. Run start/end, calibrations and
sent text also become labels; individual selections do not.

## Trying it without a headset

The virtual EEG source simulates an SSVEP response (cVEP needs the page's
stimulus clock, so it is exercised by the daemon test
`cvep_run_calibrates_once_then_selects_by_code_shift` instead):

```sh
curl -X POST -H "Authorization: Bearer $TOKEN" localhost:18444/v1/lsl/virtual-source/config \
  -d '{"ssvep": {"frequency_hz": 12, "amplitude_uv": 4}}'
```

`/config` replaces the whole configuration (fields left out take their
defaults), so send the template, noise and faults you want along with `ssvep`.
Use a montage with occipital channels (8, 16 or more channels), and change
`frequency_hz` to "look" at another target; `"ssvep": null` stops looking.
