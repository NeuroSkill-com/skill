# Changelog

All notable changes to NeuroSkill™ are documented here.
Pending changes live as fragments in [`changes/unreleased/`](changes/unreleased/).
Past releases are archived in [`changes/releases/`](changes/releases/).

---

## [Unreleased]

## [0.1.4-rc.4] — 2026-12-08

### Refactor

- fix dependabot

## [0.1.4-rc.3] — 2026-12-08

### Bugfixes

- **Windows installer back to its real size**: 0.1.4-rc.2's installer was 532 MB because it carried 3,433 Windows system DLLs (1.7 GB unpacked) next to the app. The release build could not find the Visual C++ runtime on Visual Studio 18, fell back to `System32`, and the packaging bundled every DLL there. The runtime is now found for any Visual Studio, exactly its five DLLs are staged in a folder of their own, and packaging refuses a runtime folder holding more than a handful of DLLs.

## [0.1.4-rc.2] — 2026-12-08

### Build

- **webbluetooth lockstep check**: `scripts/check-webbluetooth-lockstep.sh` fails when `Cargo.lock` holds more than one version of any `webbluetooth*` crate, on any target, wasm32 included. It runs in CI ahead of clippy.

### Dependencies

- **webbluetooth** → 0.0.6, together with every BLE device crate on it, so all of them still share one `Bluetooth::shared()` session. muse-rs 0.2.5 comes from crates.io; awear 0.3.1, emotibit 0.1.2, idun 0.0.5, mendi 0.0.4, mw75 0.0.9, poop 0.0.3 and vital 0.0.3 are vendored under `patches/`, since their published releases are on older webbluetooth versions. Each vendored copy differs from upstream only in its `webbluetooth*` requirements, and idun's in also using rustls for its cloud WebSocket (it replaces `patches/idun-0.0.4`).

## [0.1.4-rc.1] — 2026-12-07

### Features

- Build: no OpenSSL. Every HTTPS client in the build is on rustls now. ureq had always used rustls; its `native-tls` was compiled but never used. hf-hub uses its ureq client only. The vendored `oura-api` and a vendored `idun` (`patches/idun-0.0.4`, its cloud WebSocket only) moved from native-tls to rustls. On Linux the app no longer links the system OpenSSL (`openssl-sys`). hf-hub's model downloads (ASR, TTS, screenshot models) now trust rustls' built-in Mozilla roots, as the app's own downloads already did, instead of the system's certificate store. Downloads are slightly quicker (a 711 KB file in 162–182 ms instead of 184–204 ms).
- Build: the old `*.sqlite` stores are imported without SQLite. `skill-db` reads them itself (`sqlite_file`: the file format, overflow pages, and the write-ahead log's committed frames, so a store the old app was killed in imports whole). SQLite (C) is now a test-only dependency. Checked against SQLite on generated files (three page sizes, every value kind, columns added later, a torn log) and on a real `~/.skill`: every table matches value for value (67,485 window rows, 5,933 EEG embeddings).
- Build: calendar (EventKit), location (CoreLocation) and screenshot OCR (Vision) call macOS through `objc2` instead of three Objective-C files compiled by `cc`. OCR reads the same text as before on 30 screenshots.
- Build: the daemon's notifications use `notify-rust` only off macOS (on macOS the app posts them itself). Its macOS side was Objective-C to compile.
- Build: blake3 (iroh's hashing) builds as pure Rust (`pure`), without its C and assembly.
- Build: the tokenizers' regexes in Rust (`fancy-regex`), not Oniguruma (C), in `skill-daemon-state`. The token ids are the same on 28 tokenizers (Qwen3, Llama 3, Whisper, BERT/bge/nomic, NLLB, …). rlx-models made the same change (pinned at `b5ecbd6`), so Oniguruma, the slowest C build step, is out of the build. rlx (pinned at `f0ed6ed`) also reaches CoreML through objc2 now, not an Objective-C shim.
- Build: `skill-screenshots`', `skill-label-index`' and `skill-router`'s build scripts no longer rerun on every edit to their crate (the shared OpenBLAS helper now says what it depends on).
- Build: no zstd C library (`zstd-sys`, ~500 s to build). Recordings' ZSTD pages, the terminal logs, iroh payloads and rlsl's LSL stream compression use `structured-zstd`, a pure-Rust zstd, through a vendored `parquet` whose ZSTD codec is the only change. The format is the same: recordings and logs written before read the same (checked on a real hour of EN32 + EmotiBit recording and on logs from the zstd 1.5.7 CLI), and LSL peers on older rlsl interoperate. Files are the same size (within +0.7%). A received iroh payload stops decompressing at its 8 MiB limit instead of after it.
- `docs/native-dependencies.md`: the C / C++ still in the build, why each stays, and what replaced the rest, with measurements.

- **Native client on threers (start of the move off Tauri)**: a new `skill-app` crate (`cargo run -p skill-app`) is a winit window whose UI is `threers-ui` drawn with wgpu. It is a thin client: everything it shows comes from skill-daemon's HTTP API, using the same token path and wire types as the daemon (`skill-daemon-common`). It has a sidebar for every screen of the Tauri app, the daemon's connection state at the foot of the sidebar, and these native screens: Dashboard (daemon version, protocol and latency; device state, battery and errors; per-channel signal quality; paired devices), Downloads (as the web page: total size, each model's size, parts, state, start time and live status, a progress bar, and pause / resume / cancel / delete), Labels (every label with its context, date and duration; exact or semantic search, debounced and ranked by similarity; inline editing with Esc / ⌘↩; delete after a confirmation; pages of 50; the re-embed banner when the embedding model changed), Help (the web app's help pages in the current language, a tab each, searchable across all of them; the Electrodes and References tabs and the voice test are still the Tauri app's), Settings (the web app's tab groups, Advanced behind a toggle; Sleep — presets, bedtime and wake-up in quarter hours, the night drawn across the day —, UMAP — backend, precision and every parameter, Apply and Reset —, API Tokens — create with an access level and expiry, the secret shown once with Copy, revoke, delete, refresh the default token —, Terminal — install, repair or remove each shell's command hook, and the last hour's commands —, Tools — which tools the chat may use, the search provider (Brave key, SearXNG URL), the web cache with its TTLs and entries, execution mode, rounds, calls, compression and retries, how skills go into the prompt (the seven presets with their token cost, semantic selection), and the skills: on / off each or all, refresh interval, sync on launch, sync now —, Devices — the headsets paired (the default one, forgetting one) and found nearby (pairing one), refreshed while it shows; the scanner's transports; the OpenBCI board with its serial port (from the ports found) or WiFi/Galea address, and connecting it; the BrainMaster model; the cloud devices' credentials, grouped by service and never shown back (each says whether it is set, a new value replaces it); the device log —, Permissions — each OS permission the app uses with whether it holds it and the button that grants it (the settings pane, or the OS prompt for calendar and location), re-read when the app comes back to the front —, Calibration — the profiles (which runs, when each last did), making and editing them — name, actions in order with their lengths, break, rounds, opening at launch — and deleting them —, Embeddings — the text-embedding model, where it runs and its sequence length (Apply), the labels it left stale and re-embedding them, the label search index (backend, size, rebuild), auto re-embedding and the daemon watchdog —, Voice — the daemon's speech engine: its state with load and unload, every engine (those not in this build marked), its voices, a test sentence, loading at start-up —, LLM — the local server (state, start / stop and why it did not start, enable, auto-start), the models in use, on disk and recommended (download with live progress, cancel, use, delete; all models on request), the vision projector, inference settings (runtime, GPU layers, context sized to the model, concurrency; KV-cache types, batch sizes, flash attention and the rest under Advanced), and the server log —, EXG — inference device; the EEG embedding model: its state, every family of the catalog to choose from, weights download with its progress, HNSW index, coverage and re-embedding, background embedding; signal filters, FFT backend and epoch overlap —, Goals — the daily goal with presets, the last 30 days drawn against it, and Do Not Disturb automation with its live state — and Screenshots — capture and what is captured, saved at once; interval, size, quality and embedding model with Apply; OCR engine; re-embedding; the pipeline's live timings — ported, the other tabs still the Tauri app's (Screenshots' macOS permission notice too); long actions (re-embedding screenshots, up to 10 minutes) run beside the status poll instead of stopping it, with the web client's timeouts; each tab sends its whole config back, so fields this build does not know survive), What's new (the changelog a version at a time, opened by itself once per version like the Tauri window; "Got it" records it through the daemon) and About. Markdown (changelog, help) is drawn natively: headings, nested lists, quotes, code, bold / italic / links, never interpreting HTML. The other screens are dimmed and say they still live in the Tauri app, which keeps shipping until the native app catches up. It shows the web app's own translations and help pages, read from `src/lib/i18n` and `src/lib/help/content` at build time (all nine languages, every key checked by a test), including the sidebar's screen names. The language comes from `--lang`, `SKILL_LANG` or `LANG`. ⌘/Ctrl+1…9 jump between screens, `--route <name>` opens on a screen, and `--snapshot out.png` renders one frame without a window.
- **`POST /v1/models/select-family`**: makes an `exg_catalog.json` family the active EEG model (`{ family, repo? }`, the family's own repo when left out); which config fields that sets — a variant and repo of their own for LUNA, EEG-DINO and LuMamba, `hf_repo` for the rest — is decided in `skill_eeg` (`ExgModelConfig::select_family`, tested against every bundled family) instead of in each client. `GET /v1/models/exg-catalog` also says which family is active (`active_family`).
- **The daemon's speech engine, for any client** (`/v1/tts/status`, `/init`, `/unload`, `/voices`, `/voice`, `/speak`): load and unload the active engine and follow its progress, list and choose voices (the choice is kept in settings), speak a test sentence. Until now only the Tauri shell could do these, for the engine it runs inside its own process; the engine the daemon loads (at start-up, and when the engine setting changes) had no controls.
- **Native app is one binary: the daemon runs inside it**: `skill-app` starts skill-daemon in its own process (on a thread with its own tokio runtime) instead of a separate service, still serving the same loopback HTTP API every client uses. Quitting the app (tray → Quit, closing the window without a tray, Ctrl-C) shuts the daemon down as before: clients told, LLM stopped, recording session ended. If the address is already served — the Tauri app's daemon, while both ship — the app uses that one; `--external-daemon` skips starting it. `skill-daemon` is now a library (`skill_daemon::serve(shutdown)`, `run`, `main_entry`); its binary is a three-line wrapper the Tauri app keeps starting.
- **Releases build the native app (macOS, preview)**: the macOS release now also compiles `skill-app` (`compile-product.mjs --with-native`, sharing the daemon's build), assembles it as its own bundle (`NATIVE=1 scripts/assemble-macos-app.sh`: "NeuroSkill Native.app", `com.neuroskill.skill-native`, no daemon sidecar or web frontend, the Tauri app's permission strings and entitlements, `neuroskill://` left to the Tauri app), notarizes and staples it, and publishes it as `NeuroSkill-Native_<ver>_aarch64.app.tar.gz` with its signature and `latest-native.json` (also mirrored to `rc-latest`). A preview: if that step fails, the release goes on without it. The app now points the speech engine at the bundle's resources itself (`SKILL_RESOURCE_DIR`, the NeuTTS samples), as the Tauri shell does.
- **Native app updates itself**: the same scheme as the Tauri updater — a signed manifest per channel (stable / rc, the Tauri app's setting), the archive checked against the release key (read from `tauri.conf.json` at build time, so the two can't differ) before anything is unpacked, then swapped in whole for the running app (its `.app` bundle, else the executable; the old one put back if the swap fails) and the app restarted once its daemon has shut down. It reads `latest-native.json`, not `latest.json`, so neither app installs the other's build. The tray menu has Check for Updates / Install Update; with "update automatically" on it looks on the daemon's check interval. Releases do not publish the native app or its manifest yet.
- **Native app: one at a time, widget links, launch at login**: a second launch hands its request (show, `--route`, a `neuroskill://` widget link mapped as in the Tauri app) to the running app over a loopback port guarded by a lock file, and exits; only "show" or "open a screen" pass. Launch at login is a ticked line in the tray menu (registered as `neuroskill-native`, apart from the Tauri app's entry, through `skill-autostart`).
- **Native app: menu-bar icon and global shortcuts**: `skill-app` now has the Tauri app's tray icon (the same four device-state icons) with a menu saying the device's state and battery, Connect / Disconnect / Cancel through the daemon, every screen, Help and Quit; closing the window keeps the app in the menu bar. The global shortcuts are the user's own, read from the daemon: ⌘⇧O brings the app forward at any time, the rest open their screen while the app has focus, as in the Tauri app (the theme and API-window ones wait for those features).
- **Native app follows threers' `main`**: `skill-app` depends on threers from GitHub (`branch = "main"`, pinned in `Cargo.lock`, as rlx is) instead of the crates.io 0.1.0 release, and draws through threers' own window renderer (`WindowRenderer::present_with`) — its hand-written wgpu surface code is gone. Locally, `.cargo/threers-local.toml` (gitignored, included from `.cargo/config.toml`) can point it at a `../threers` checkout.
- **Native app: SSVEP / cVEP and Add Label — every screen is native**: SSVEP and cVEP runs — a layout chosen (yes/no, directions, speller), started, paused, stopped — with the stimulus drawn every frame straight onto the targets (a sine at each target's frequency, or the code at each target's lag, its start reported to the daemon) while the daemon's `SsvepState` and `SsvepScores` events show the phase, the leading target and what was typed; and Add Label (the Tauri app's label window), opened by the label shortcut or Labels' new button, the label starting when it opened, with context and earlier labels to use again, ⌘↩ to save and Esc to go back. No screen of the native app says "not ported" any more; the SSVEP layout editor and a label's custom start time are still the Tauri app's.
- **Native app: Virtual Devices and Focus Timer**: the daemon's simulated headset with the web page's seven presets (Muse S, OpenBCI Cyton, a 32-channel cap, strong alpha, artefacts, dropouts, one sine channel), started and recorded like a real device and stopped; and the focus timer — Pomodoro, deep work, short focus or custom lengths, pause, skip, a long break every few blocks, each start said by the daemon's voice, each finished focus block labelled over its EEG, today's log — running whatever screen is open. Custom virtual-device settings, file playback and the signal preview are still the Tauri app's; the timer keeps its settings for the session.
- **Native app: Calibration, and the daemon's events**: running a calibration profile — choosing it, Start, the action to do or the break with its countdown and progress, the round, Cancel — follows the daemon's `calibration-phase` events, and the cues it wants spoken (`calibration-tts`) are said by the daemon's own voice. The app now reads the daemon's event stream (`/v1/events`, a WebSocket; reopened if the daemon restarts) instead of only polling.
- **Native app: Compare**: two recordings side by side — chosen A and B from the list (the newest two to start with), their averages with the change from A to B, how many epochs each has, and trend lines for both drawn with threers' charts. Free time ranges, spectra, sleep staging and the UMAP projection are still the Tauri app's.
- **Native app: Find**: three of the search page's modes — EEG (moments whose brain activity resembles the last 5 minutes to 24 hours, the daily indices' results streaming in as each day is searched), Text (labels by meaning, how alike shown as a percentage) and Images (screenshots by the text in them) — with what each has to search. Its interactive graph, code, meetings and brain modes and 3D views are still the Tauri app's.
- **Native app: History**: totals (sessions, time recorded, this and last week), the days with recordings, a day's sessions (time, length, device, signal-to-noise, size), one opened to its averages and trend lines drawn with threers' own charts, and deleting one after a confirmation. The calendar and heat map, activity, screenshots, sleep staging, compare and BIDS export are still the Tauri app's. `--snapshot` now follows a screen's reads through (a day's sessions after the days), reads only.
- **Native app: Chat**: the conversations kept (open, new, delete), one open with its messages (answers in Markdown, the model's thinking set apart, where generation is while it runs), the reply streamed token by token from the daemon's server-sent events — which the webview could not read and faked by chopping a finished answer up —, Stop, the LLM server's state with Start, the tokens used; both turns saved as the web page saves them. Enter sends, Shift+Enter starts a new line. Voice, images, the prompt library, per-chat sampling settings and the EEG context are still the Tauri app's.
- **Native app: first-run setup**: the wizard's core path — welcome with the disclaimer to acknowledge, Bluetooth on (checked, with its settings pane), finding and connecting the headset, fitting it until every channel reads good or fair, the tray icon's states, done (linking to calibration, downloads and settings for the optional steps) — opens at start while the daemon says setup is needed, ahead of What's new, and Finish records it.
- **`/v1/ui/theme`, `/v1/ui/language`, `/v1/ui/onboarding` (+ `/complete`)**: the colour theme, UI language and first-run setup state, which the Tauri shell kept by writing the shared settings file itself, so any client can read and set them; completing setup also fetches the community skills, as the Tauri shell did.
- **`/v1/permissions` (and `skill-permissions`)**: the OS privacy permissions, answered by the daemon for its own process — inside the native app, the app itself: `GET /v1/permissions` (accessibility, screen recording, automation, Bluetooth power, calendar and location status), `POST /v1/permissions/open {pane}` opens the settings pane that grants one, `POST /v1/permissions/request {kind}` shows the OS prompt for calendar or location; unknown names are refused (422). The checks and pane links moved out of the Tauri shell into the new `skill-permissions` crate, which the Tauri commands now call (277 lines of duplicated platform code gone).
- **`GET/POST /v1/settings/shortcuts`**: the global keyboard shortcuts (`skill_daemon_common::Shortcuts`), so clients other than the Tauri shell can read and change them; the POST changes only the shortcuts it names (`ShortcutsPatch`) and refuses an unknown name.
- **`GET /v1/models/text-embedding/catalog`**: the text-embedding models to offer (`[{ code, dim, description }]`), kept beside the text embedder in `skill-daemon-state` instead of in the Embeddings page.
- **`GET/POST /v1/ui/whats-new-seen`**: the version whose What's new was last dismissed (`last_seen_whats_new_version`, the setting the Tauri shell already keeps), so clients other than the Tauri shell can read and record it.
- **Label wire types are shared**: `LabelEntry`, `UpdateLabelRequest` and `SearchLabelsRequest` moved to `skill-daemon-common`, and the hand-built search and embedding-status responses have shared types (`LabelSearchResponse`, `LabelEmbeddingStatus`, `ReembedResponse`) that a daemon test parses its real output into.
- **`GET /v1/llm/downloads` is typed**: the response is `skill_daemon_common::LlmDownloadItem` (same JSON as before), and the download routes take the shared `LlmFilenameRequest`, so the clients and the daemon can't drift.

- **Compare in 3D**: both recordings as clouds on the same three axes (principal components of their scores and bands), turned by dragging or the arrow keys
- **Focus Timer has its own window**, as Add Label does, without the system title bar; closing it leaves the timer running
- History: a 24-hour timeline of the chosen day; each recording opens with a one-line plain summary of how it went; "Export for BIDS…" in a recording's menu, with "Show in Finder" for the result.
- Live: when a device can't be found after a few tries, short troubleshooting tips (switch it on, bring it near, close its phone app, check Bluetooth).
- Onboarding: the Bluetooth step is skipped when it's already on; the fit step shows the electrodes on the 3D head with one thing to fix; Done offers a 2-minute first calibration.
- Settings: a search field over all tabs; a "Glass" appearance switch (translucent window on macOS); Advanced → Raw Signal shows each channel's last 5 seconds and its power by frequency (1–50 Hz), live.
- Faster start: languages are read when first used; the engine is asked again every 200 ms while starting (first answer ~0.8 s after launch, was ~1.9 s). `SKILL_STARTUP_TRACE=1` prints each startup step's time.
- A stress test presses, types and resizes at random on every screen (`SHELL_STRESS_STEPS`).
- History: "Export as EDF" (one EDF file per recording, `POST /v1/history/export/edf`), the whole day exported as BIDS or EDF, and "Compare with…" opening Compare with the recording as A.
- Keyboard: focus moved with Tab is scrolled into view; the Settings sidebar is one Tab stop, the arrow keys move between its tabs. The driver's `--do focus` prints what has the focus.
- Device notifications in the app's language: each problem's title and a short body (its electrodes, battery % or seconds filled in), in all nine languages; English message and advice for any without words of their own.
- Choices are one Tab stop: segmented controls, pickers (language, text size) and the accent swatches (now a radio group: arrows move, Space chooses).
- Raw Signal remembers window, scale, filter and notch (`raw-signal.json` beside the app's files); the first time, the notch follows the EXG mains setting. "Pop out" opens it in a window of its own (`neuroskill://signal`). Its plots stay left to right in Hebrew, axes included.
- Another NeuroSkill's engine on this app's address (an older app still open): Live says so, with its version, and "Stop it and use this app's engine" (asks that process to end, waits for the port, starts this app's; macOS/Linux).
- Exports show their progress (through each recording) with Cancel; a cancelled export leaves nothing behind (`POST /v1/history/export/cancel`; `edf-export-progress` events; `fraction` in both progress events).
- Empty screens say what to do next: History and Compare without recordings, Raw Signal without a device.
- Starting, the engine not yet listening shows as connecting, not as a red "disconnected" banner.
- The device notice under a chat reply is in the app's language (each problem's fix the first time, a short reminder after).
- Taking over another NeuroSkill's engine works on Windows too (`netstat`/`taskkill`).
- Devices → Recording: "Discard recordings when the headset isn't worn" (off by default): a recording in which no electrode ever touched the skin is deleted when it ends (`/v1/settings/discard-unworn`).
- The 3D head appears in ~0.1 s (its renderer makes only the pipelines it draws with; was ~0.7 s, more on a build's first run).
- EDF exports carry the user's labels as EDF+ annotations.
- History: "Ask about this recording…" opens Ask in a new conversation, the question begun.
- Calibration's spoken cues (start, break, done, cancelled) in the voice's language where there are words for it (`skill_tts::speaking_language`), else English. (SSVEP markers stay English: they are recorded data.)
- Raw Signal: a mark can be named (typed beside "Mark"; Return marks too).
- History: deleting or exporting a long recording takes every file it rolled over into (not only the first).
- Trimming a recording not worn throughout works on Parquet recordings too (schema and metadata kept); an end-to-end test puts the headset "on" for 20 s of 120.
- Raw Signal: the marks made are listed (newest first), each renamed or deleted from its menu (the rename box takes the focus).
- History shows labels and marks: as ticks on the day's timeline (name and time on hover) and listed in an opened recording. The day's recordings now carry their labels (`/v1/history/sessions` with the label store).
- Raw Signal on a recording: "Show raw signal" in History's menu; a slider moves through it, its time shown (`POST /v1/history/raw`: a window of samples); filters, spectra and bands as live; "Back to live".
- Export and calibration errors in the app's language (another export under way, recordings not found, nothing exported, calibration running, profile not found).
- `scripts/pi/setup.sh` (on the Pi: packages, Rust, fewer SD-card writes, an external build directory; `--dry-run`) and `scripts/pi/provision.sh` (from a Mac, `--check` to build and test there).
- The driver keeps focus and scroll through a look change, as the window does.
- Raw Signal on a recording: Play (a second each second, to its end); the slider reads once it rests; the recording's labels drawn as lines in the window (`/v1/history/raw` gives them).
- History's timeline: each recording's bar says its time and device on hover. Raw Signal's marks: how far into the recording they were (+m:ss), a name used twice numbered.
- Text fields: a double click selects the word, a triple click the line.
- docs/threers-changes-from-skill.md: what skill changed in threers, for its maintainer.
- The shell's stress test now fails if anything is written to the user's own app folders while it runs (the updater's, the app's); tests set what they rely on in their own folder.
- Raw Signal on a recording: Space plays or pauses, ← → step a second (Shift: a window), unless the focus is on a control that takes the key; "Show raw signal" under each side of Compare; "Save" puts what is shown in Downloads as a picture (PNG) or as the samples shown (CSV).
- Shift-click extends a text field's selection.
- A new version keeps the settings it starts with: `settings.json.bak-<the version before>` (once per version).
- A crash leaves a short report (version, screen, what and where, a backtrace) beside the app's files; the next start says so on Live, with "Show report".
- Multi-line text boxes (Ask's, a label's context) show their caret and selection, and take a click, a drag, a double and triple click and Shift-click as one-line fields do.
- Raw Signal on a recording: where it was left is where it opens again (this run); its labels listed, each to jump to.
- History: "Remove N short recordings" for a day (under 30 s, finished), listing them before they are deleted with their files and metrics.
- The stress test runs in another language or the light theme on its own (`SHELL_STRESS_LANG`, `SHELL_STRESS_LIGHT`); it passes in Hebrew/light and Japanese.
- threers: a press carries the modifier keys held (`EventCx::modifiers`, from `Input::set_modifiers` or the last key event).
- Compare: "Raw signals side by side" opens both recordings in Raw Signal, A's channels over B's, as far into each; one slider, Play and the arrow keys move both, each one's labels drawn on its own rows.
- Multi-line text boxes wrap a long line (and a long hint) to their width; a drag held past the box's edge scrolls it and goes on selecting.
- Multi-line text boxes: Up and Down move by the rows drawn (a wrapped line's too), keeping how far across; a caret moved out of view is scrolled to.
- Raw Signal side by side: the slider goes to the end of the longer recording (the shorter blank past its end), and B's labels can be jumped to too, each marked A or B.
- Raw Signal side by side: "Line up" a label of each recording (the same moment in both), or back to their starts; the slider reaches what of either comes first; Save writes both recordings' columns (`A …`, `B …`) on one time line.
- Raw Signal on a recording: Home and End go to its first and last window.
- History: "Raw signal side by side with…" chooses the other recording in Compare and opens both at once.
- Multi-line text boxes: Home and End go to the ends of the row drawn, Page Up and Down by a box of rows.
- The engine's `/history/raw` reads a window asked from before a recording began as what of it there is, and says the start asked for (`fromUtc`) and its first sample (`firstUtc`); tested.
- Raw Signal's tests no longer share the feed other tests open recordings in (one failed now and then): each makes its own, and the saved picture and data are checked exactly, not just their shape.
- Raw Signal on a recording draws a window's samples where they fall in it (the engine's `/history/raw` now says when its first sample was, `firstUtc`), not pushed to the right edge as live ones are.
- threers: `calc()` takes brackets, and `min()`, `max()` and `clamp()` of one unit, in a `calc()` or on their own.
- Raw Signal side by side: B can be moved by hand (±0.1 s, ±1 s) where no label lines the two up, and the header says how far it is moved ("B moved +53.0s").
- Raw Signal: "Show in History" (side by side, "Show A/B in History") opens the recording's day in History with its row open and scrolled to.
- Compare, reached from History's "Raw signal side by side with…", says that the next choice opens both in Raw Signal.
- Raw Signal's code split by part (recordings, drawing, filters, saving, tests) out of one 2,300-line file.
- Raw Signal on a recording draws (and saves) its samples by when they came: a recording whose clock ran a little off its stated rate (a slow virtual device: 247 a second for 256) fills its window instead of stopping short; the engine's `/history/raw` also says when the window's last sample was (`lastUtc`).
- Device check: EEG samples going missing — fewer arriving than the device's rate (under 97% over half a minute: a weak radio link, or a source falling behind) — is a warning saying how many are lost, in every language.
- Raw Signal says when a recording's window came at another rate than it states (over 3% off: "Recorded at 242.6 samples a second here, though it says 256"), side by side for A or B; and, lining up, which recording has no labels to line up by.
- Debug builds optimise the engine's hot crates (skill-eeg, skill-data, skill-db at opt-level 1): a debug engine took in ~222 of a 32-channel stream's 256 samples a second and fell behind; it now keeps up (257), and `npm run test:device-health` passes 28/28 on it (7 of its checks failed on the stale data before).
- `scripts/device-health-scenarios.py` says when the engine fell behind the stream (a `samples_short` seen), as the likely cause of failures; the `lsl_e2e` test's sender keeps to the clock as the virtual source now does.
- Sample entropy (a brain-state metric, every channel each window) compares each template only with its near neighbours, sorted, not with every other: the same result to the bit, 4x quicker in a release build (0.09 ms a 512-sample window, was 0.37); a window with a gap (NaN) gives 0, as a flat one does, instead of a number from comparing NaN.
- Raw Signal asks for a recording's labels with its first windows only, not with every window (ten a second, playing): the engine's `/history/raw` leaves them out when asked (`allLabels: false`), and skips reading them; the "recorded at … a second here" line stays until a window comes within 2% of the rate (shown past 3%), not on and off.
- `scripts/device-health-scenarios.py` gives its engine a HOME of its own as well (models from the user's Hugging Face cache), so nothing under the user's HOME is a test's to read or take; and removes the engine's folder (~250 MB) after a clean run, keeping it after a failure or with `--keep`.
- ECHT (alpha phase, a brain-state metric) takes the detrended phase's cos and sin by turning its filter's output back, not by `atan2` then `cos` and `sin` each sample: 44 → 27 µs a 512-sample window, the same to 1e-4.
- The terminal-log finalizer drops timing indexes (`.idx`) whose log is gone, once a day old (older versions left hundreds); `scripts/llm-daemon-e2e` gives its engine a HOME of its own as well (the model by path, Hugging Face's from the user's cache).
- Build: `skill-daemon-state` uses the `tokenizers` rlx-models builds (0.22), not a second copy (0.23, with `daachorse`): one large crate less to compile.

- **SSVEP control (select by looking)**: a new SSVEP window (tray, command palette) shows flickering targets — Yes / No, four directions, or a two-level speller — and the daemon detects which one the user looks at with filter-bank CCA (`skill_eeg::ssvep`, no training). Each run records a few seconds of rest first, so resting alpha and per-head frequency bias are divided out; selections need a margin held for several updates, then a refractory period (tuned on synthetic EEG with alpha to about one false selection per 6 minutes of rest). Electrodes over the visual cortex are picked by name, and the window warns when a headset has none. The speller hands its text to the chat as a draft for the user to check and send. Runs, stimulus on/off, selections and sent text are recorded as `ssvep` markers in the recording (and so in BIDS `events.tsv`); run start/end and sent text also become labels. API: `/v1/ssvep/{status,start,stop,pause,layouts}`, events `SsvepState`, `SsvepScores`, `SsvepSelect` (each with `device_kind`/`device_id`). A photosensitivity warning (covering both flicker and cVEP flashes) has to be acknowledged before anything flashes, and Esc turns it off.
- **cVEP control (code-modulated VEP)**: the same window runs cVEP layouts — Yes / No, directions and a 31-target one-look speller (A–Z, space, backspace, `.`, `?`, send). Targets flash a 63-bit m-sequence at 60 bit/s, each shifted by its own lag; the detector (`skill_eeg::cvep`) correlates spatially filtered EEG with the user's template shifted per target. The first run on a headset calibrates for 40 s (looking at one target); the template, its spatial filter and a repeatability score are saved per device, montage, rate and code (`cvep_templates.json`) and reused, with a Recalibrate option. The page draws the code from wall-clock time and reports when it started (`POST /v1/ssvep/stimulus`), so the daemon lines it up with EEG timestamps; each code start is a marker in the recording. On synthetic EEG: every selection right, none in 2 minutes of rest, ~2.7 s per selection, tolerant of ~10 ms timing drift from calibration.
- **Virtual EEG: simulated SSVEP**: the virtual source takes `ssvep: {frequency_hz, amplitude_uv}`, adding an evoked response on occipital electrodes, changeable while it streams — for trying SSVEP without a headset.
- **`npm run help`**: lists every npm script by task, with what it does; `npm run help -- <word>` filters.

### Bugfixes

- The LLM end-to-end test had run nothing in CI and in `npm test -- llm-e2e`. Both built it with `--features llm`, a marker that compiles the test out, so it passed with 0 tests. They now build a real backend (`llm-rlx-cpu` in CI; Metal on macOS, CPU elsewhere locally). CI first downloads the model the test is written for (Qwen3.5-4B Q4_K_M) into its cache. `llm_e2e` and `asr_e2e` print `SKIPPED (not run)` when there is nothing to run, and with `SKILL_E2E_REQUIRE=1` (set by both of those runs) that is a failure instead of a pass.
- Recordings: the PPG, IMU, fNIRS, vitals and sensor files are 2–6× smaller. Each `flush()` (twice a second) cut a new Parquet row group, so a real hour of EmotiBit IMU was 7,032 groups of 51 rows and 58% headers. They now cut a group every 10 s of signal and use ZSTD instead of Snappy. Replaying that hour through the writer: sensors 24.5 → 7.4 MB, IMU 18.9 → 3.0 MB, vitals 1.5 → 0.7 MB, every row back. Each row group is now also checkpointed, so a crash costs these files at most their last 10 s instead of the whole file: the daemon rebuilds them on start, as it does the EEG file. The fNIRS writer also stops cutting a group on every sample after its first 256.
- The macOS DuckDB link fix applies again. Updating dependencies moved `duckdb` to 1.20001.0, and Cargo silently dropped the vendored `libduckdb-sys` patch (the fourth time). It is re-vendored as `patches/libduckdb-sys-1.20001.0` with the same `-bundle` change. `npm test`'s lock check now fails when a vendored patch is no longer used.
- One webbluetooth again. `emotibit` 0.1.1 and `muse-rs` 0.2.4 moved to webbluetooth 0.0.5 while the other device crates are on 0.0.4; two copies mean two CoreBluetooth managers. Both stay at their previous releases until the rest move, and the lock check fails on a second webbluetooth.
- `npm test`'s rlx lock check also fails when `Cargo.lock` holds rlx or rlx-models at more than one revision (an unlocked `cargo fetch` can move some of a repo's crates and not others, and the build then breaks).
- The daemon's high-rate LSL recording test no longer fails on a loaded machine. Stamps are still held to one steady clock within 0.8 ms; that clock is held to the machine's within 20 ms, instead of to the test's own single reading of the clock offset, which a busy scheduler skews by milliseconds.
- Tests: the old-store reader gets no panic or hang from about 9,700 truncated and corrupted stores; screenshot OCR is checked for the About screen's words, light and dark.
- Tests that never ran now do. skill-data's Parquet recording tests needed its `parquet` feature and skill-skills' sync tests needed `sync`; nothing turned those on for the crates' own tests, so both compiled to nothing. Each crate now enables its feature for its own tests. When CI tests skill-llm it adds the CPU backend: its engine and 65 of its 141 unit tests (the streaming guard, memory planning, context limits) only compile with one, and a change to skill-llm alone had run 76.

- Chat: the first reply no longer waits for the text-embedding model. With tools off, every turn still ranked the 33 Agent Skills for a prompt block it then left out, and the first ranking loaded (and, on a fresh profile, downloaded) the embedder inline: a one-line question took 211–262 s through the daemon instead of about 1 s. Skills are ranked only when they will be offered, and a cold embedder ranks by word overlap for that turn while it loads in the background, as the code already said it did.
- Chat: a streamed reply says `prefill` before the model reads the prompt, as image replies already did. Text replies sent nothing until the first token, so a client could not tell a long prompt from a hung request.
- Chat: a streamed reply no longer loses tokens when the client reads slowly. The daemon queued at most 64 chunks and silently dropped the rest.
- Model downloads honour `HF_HOME`. The text and screenshot embedders, the EEG embedders (ZUNA, LUMAMBA, EEG-DINO, NeuroRVQ), NeuTTS, MLX snapshots and the tokenizer fallback downloaded to `~/.cache/huggingface` whatever `HF_HOME` said. Several then looked for the files under `HF_HOME`, never found them, and downloaded them again. ASR and the other TTS engines keep their own folders, as before.
- Logs: the LLM's warnings, errors and lifecycle (server start, model load, ready, each request with its duration) print with LLM logging off, which is the default. Before, a turn that stalled left nothing in the log. The daemon also logs each chat request as it arrives, so time spent before the model shows as a gap.
- Logs: a keychain read that fails is reported once per key and error, not about once a second. Without a usable keychain (headless Linux, CI), the device scanner's read of the Neurosity id repeated the line forever.
- `SKILL_DAEMON_OFFLINE=1` starts the daemon without its iroh tunnel and community-skills sync. The LLM end-to-end test sets it: its daemons had published themselves through the public relay and fetched skills on every run. The test also fails now when the first reply takes over 30 s (`FIRST_REPLY_MAX`). The 3.5-minute first reply above had passed it.
- The device scanner reads the Neurosity device id from the keychain at most once a minute, and again right after it is saved, instead of on every tick (on macOS, a round trip to `securityd` each time).
- Logs: the remote-access tunnel reports the first packet it refuses before a handshake and then a count at 10, 100, 1,000…, instead of one line per packet. They are mostly QUIC probes from scanners at the advertised address, and they carry no peer.
- Location: IP-based lookups are off until allowed in Settings → Location Services ("Allow IP-based location"). Each one sends the IP address to ipwho.is, and they ran without asking: on Linux and Windows for every fix, on macOS whenever CoreLocation failed or was denied, and in the location tool for the city and time zone even after a CoreLocation fix. With it off, Linux and Windows have no location, and the tool reports coordinates without city or time zone.
- The LLM end-to-end test checks that a streamed reply names `prefill` before its first token.
- Recordings: the band-metrics file survives a crash too. Its row groups (a minute each) are checkpointed like the side streams' and rebuilt on start, so a crash costs at most the last minute of metrics, not the file.
- The LLM end-to-end test checks the answers, not just that there are some: multi-turn answers must differ and name a country with the asked letter (one slip allowed). With tools on, four different questions had all got the same wrong web-search answer and passed.
- CI: kache 2.4.0 in every job (was 2.0.0, which leaked its build markers).
- Translations: the new IP-location setting in all nine languages.
- Chat: new profiles start with the date and location tools only; web search, web fetch and the skill API are off until turned on in the tool settings. Measured on the default Qwen3.5-0.8B with the end-to-end test's eight-turn chat: with every default tool, 0 of 8 answers right (it searched the web, then gave each question the same answer) on a 2,159-token prompt; with date and location, 8 of 8 on 1,058 tokens in about half the time a turn. Saved settings are not changed.
- Settings → Tools: a switch for the Skill API tool (it had none in the app, and it is now off by default), and a note while web search, web fetch or the Skill API is on that they lengthen every prompt and cost small models speed and accuracy. Spanish: the web-fetch switch was labelled the same as web search ("Búsqueda web"); it is now "Descarga de páginas web".

- **Compare no longer says the engine took too long just after it starts**: reads of recordings (`/v1/history/…`, `/v1/analysis/…`) gave up after 2 s like a poll, and an engine just started takes 3-4 s over its first list of sessions; they are waited for as actions are
- **Raw Signal's arrows, Home and End work after going to a label**: a focused button kept every key from the recording; it keeps only Space (to press it) now, a box, slider or choice still its own
- **A test or second engine no longer deletes the shell's terminal logs**: the finalizer and the one-time backfill swept `~/.skill/terminal-logs` whatever data folder their engine used, so an engine with a folder of its own (the device-health scenarios, run with the user's HOME) took finished logs into its throwaway database or, finding no commands of theirs, deleted them; only the engine whose data is in `~/.skill` takes them now (none were lost here: no unfinished logs since May)
- **The virtual EEG device streams at its stated rate**: it waited a whole chunk's time after making each chunk, so it ran slow (248 samples a second for 256 on a quiet machine, 216 on a busy one, and its recordings 244-250); it now keeps to the clock (255.6 a second with every core busy). A test, `virtual_rate_test` (ignored: 10 s on the LSL network), measures it
- **Raw Signal draws big montages**: more than 34 rows (a 64-channel cap, or 8 and 32 side by side) made a picture taller than threers keeps images (4096 px) and the traces were blank; rows are drawn lower to fit (saved pictures keep their full height)
- **Raw Signal side by side with recordings of different channel counts**: the second is drawn even if the first has no channels, the rows' names come from the recordings (not the live device's while a window loads), and what was shown before is cleared on opening
- **Saved Raw Signal data at two rates**: a slower recording's samples are in the rows at their own times only, not repeated in the rows between; a window's last sample is no longer dropped by rounding
- **Compare no longer opens Raw Signal out of the blue**: History's "side by side with…", left without a choice, made a later ordinary choice in Compare open both recordings in Raw Signal; it is forgotten on leaving Compare
- **Compare no longer hangs on long recordings**: crowded charts were smoothed into tens of thousands of pieces and every pixel measured against each; they are drawn straight, and a pixel looks only at what is near it
- **Body signals are read once**: a recording's are kept while its files stay as they are, and recordings outside the asked time are not read
- **A paired EmotiBit waits 30 s for a headset, then connects alone**: it waited for a paired headset that was off without end
- **History counts all of a recording**: its size takes in what is beside the EEG (a wristband's showed 12 bytes), and one under way says so with its length so far
- **Compare shows no scores for recordings without EEG**: they were shown as 0.00
- **An empty EEG index is not saved**, so the next session no longer sets it aside as corrupt
- **Pausing or cancelling a finished download no longer breaks it**: a Pause that arrived just after a download completed marked the model on disk "Paused", stuck at "Pausing" with nothing left to pause, and Cancel marked it "Cancelled". Pause now acts only on a running download, Cancel only on a running or paused one. Otherwise they answer `{"ok": false, "error": "not downloading"}` and leave the model as it is.
- **Semantic search on the Labels page found nothing**: the daemon answers `/v1/labels/search` with `{ results, error? }`, but the page read the answer as a bare list, so switching to Semantic and searching broke the list. It now reads both shapes (as the Search page does) and shows the daemon's error when the embedding index isn't ready.
- **Help showed `{dataDir}` literally**: the FAQ and other help pages say where data is kept as `{dataDir}`, which nothing filled in. It now reads `~/.skill`.
- **Saving Sleep, UMAP, filter, NeuTTS, Do-Not-Disturb or EEG-model settings reset them to the defaults**: those tabs send `{ "config": {...} }`, but the daemon's setters read the body as the config itself, and with `#[serde(default)]` on the config types every field was "missing" — the defaults were saved and the answer was `ok`. Choosing the Early Bird sleep preset left 23:00–07:00; applying UMAP settings undid them. The setters now take the config bare or under `config` (one `ConfigBody` extractor, also on UMAP, screenshot and EEG-model config), and a body of neither shape is refused with 422 and the reason instead of saved as defaults.
- **Deleting a downloaded model frees its disk space**: Downloads → Delete used to forget the model and leave its GGUF in the HuggingFace cache, so nothing was freed and downloading it again "finished" at once. The daemon now removes the model's files (every shard) and answers how much it freed (`removed_files`, `removed_bytes`). The cache is shared with other tools, so only the entry's own files inside its repo's cache folder go, a blob only when no other snapshot still links to it, and a model discovered in another app's cache (LM Studio, Ollama, …) is only forgotten, never deleted (`skill_llm::catalog::remove_downloaded`).
- **The daily recording goal was never saved or read back**: Settings → Goals sent the goal as `{ minutes }`, which the daemon refuses (422, it reads `{ value }`), and both Goals and the dashboard read the answer `{ value }` as a bare number, so the goal always showed 60 minutes. The dashboard read the "goal reached" date the same way, so after a restart on a day the goal had been met, the "Daily Goal Reached" notification came again. All three now send and read `{ value }`.
- **Epoch overlap was never saved**: Settings → EXG sent `{ overlapSecs }`; the daemon read only `{ value }`, took the missing value as "use the default", saved that and answered `ok` — so changing the overlap reset it to 0 s. The tab also read the `{ value }` answer as a bare number. It now sends and reads `{ value }`; the daemon reads both keys and refuses a body with neither (422) instead of resetting.
- **"Preload engine on startup" (Settings → Voice) did not save, and always looked on**: it sent `{ preload }`, which the daemon refuses (422, it reads `{ value }`), and read the `{ value }` answer as a bare boolean. It now sends and reads `{ value }`.
- **"Re-embed All Labels" (Settings → Embeddings) re-encoded the EEG instead**: after switching the text-embedding model, the button called `trigger_reembed` — every EEG epoch re-encoded with the EEG model, minutes to hours of work — and left the labels' text embeddings as stale as before. It now re-embeds the labels (`/v1/labels/reembed`, with a 10-minute timeout like the other long commands) and says how many it updated; the tab also shows how many labels are stale, which it never filled in. The model list now comes from the daemon (`list_embedding_models` pointed at the EXG catalog, so the page always fell back to its own copy).
- **Calibration profiles could not be made or edited from Settings**: the tab sends `{ "profile": {...} }`, which the daemon read as a bare profile with every field missing — "New Profile" added a copy of the default profile, whatever was typed, and editing one matched no profile and saved nothing. Both routes now take the profile bare or under `profile` (the same extractor as the settings structs).
- **Chat tool calls were never saved with the answer**: after a reply, the chat saved the assistant message and then its tool calls under the message's id — but the daemon answers `{ id }`, which the page read as a number, so `messageId > 0` was always false and the tool calls (searches, fetches, …) were dropped from the history. It now reads `{ id }`.
- **History listed an empty day beside every day with recordings**: recordings are kept in a folder per UTC day, and the day list took both local days such a folder overlaps — so anywhere not on UTC, a day with a session came with an empty neighbour (at UTC−8, a session at 02:36 on the 21st also listed the 20th, with nothing in it). Days now come from when the folder's sessions start and end.
- **Native app: Settings → Settings** — location services (with what turning them on found), recording format, lossless recording, an EmotiBit alongside, the clock check, the inference device, the GPU and its memory, activity tracking (with the window in front and the last key/mouse input, live), logging, the data folder (Open Folder), the API server's address and port, the Hugging Face endpoint, the API token, and Re-open Wizard. Not yet: the montage editor.
- **The logging switches are the daemon's now** (`GET/POST /v1/settings/log-config`, kept in `settings.json` as `log`): they were the Tauri process's own, so with the daemon inside the native app nothing read them. The daemon applies the TTS, LLM/chat-store and tool switches at start and on every change.
- **Native app: Settings → Extensions** — the NeuroSkill extension for each VS Code-family editor on the computer and each browser: installed or not, Install / Reinstall, Safari's Allow Unsigned; and pairing a browser extension (copy a pairing token, pair in the browser, copy the auth token).
- **Extension install/detection moved out of the Tauri app** into `skill-extensions`, served by the daemon at `GET /v1/extensions`, `POST /v1/extensions/install` and `POST /v1/extensions/safari-unsigned`; the Tauri commands now wrap it.
- **Checking which extensions are installed took ~7 s**: it ran every editor's CLI (`code --version` starts Electron) just to see that it exists. The CLI is now looked up on disk and on `PATH` instead — 23 ms.
- **Native app: Settings → Validation** — flow and quiet-hours gates; the KSS, NASA-TLX, PVT and EEG-fatigue channels with how often each asks; the live fatigue index; Calibration Week; this week's KSS answers. Each change PATCHes one field (the app's daemon client now speaks PATCH). Run PVT now opens the 3-minute reaction-time task in the tab (a click on the field or any key answers, Esc stops; lapses, false starts and the reaction-time summary go to `/v1/validation/pvt`), and the NASA-TLX form's six sliders post to `/v1/validation/tlx` (as surface `native`).
- **Native app: Settings → Clients** — remote access over the iroh tunnel: online or not and its endpoint, pairing a phone (Read Only / Custom / Full Access; the app makes the phone's API token, asks for the invite, and draws its QR code itself, or copies a `skillclient://` link), the paired devices with where and when each last connected, editing a device's permissions (scope and command groups), revoking, and the revoked list. The tunnel and clients are polled while the tab shows, so "Device paired" appears as soon as the phone pairs.
- **Native app: some Settings tabs' live readings were never polled** — the shell copied the open tab's poll flags one by one, and the newer ones (the GPU, window in front and last input on Settings → Settings; the fatigue index on Validation) were left out. It now takes the tab's flags whole.
- **Native app: Settings → Proactive Hooks** — the hooks with their name, on/off, keywords (added by Enter or button, removed by a click, with suggestions from the labels), scenario, command, text, distance threshold (with a threshold suggested from past distances, applied in one click) and recent refs; the three quick examples; when each last fired (polled); and the paged log of firings. Saved whole with `PUT /v1/hooks`. The web tab's "Open session" is left out: the daemon never fills the trigger's EEG start it needs, so the button was always disabled.
- **Saving hooks from the web Settings tab got 405 from the daemon**: it POSTed `{ hooks }` to `/v1/hooks`, which only takes PUT with the bare list, and only worked through the Tauri fallback. (The native tab uses PUT; the web tab is unchanged.)
- **Native app: Settings → LSL** — the session streaming now (its channels); auto-connect (scanning every 10 s while on) and the paired streams; the idle timeout; the virtual test source (start/stop, and a way to Virtual Devices); scanning the network and, per stream, pair/unpair and Pair & Connect / Connect / Switch to / Background; the rlsl-iroh remote sink with its endpoint ID to copy. LSL discovery listens for 3 s, so the app's read of it waits up to 10 s (other reads give up after 2).
- **Native app: Settings → Activity** — the 37 reports of the web tab (today's activity and productivity score, flow, task type, timeline, hourly activity, top files and projects, languages, focus sessions, meetings, code–brain correlation, stale files, the weekly report, developer insights, terminal, context-switch cost, dev loops, AI assistants and conversations, and the browser's reports), drawn by one renderer from a table of routes: numbers as rows (times, durations and percentages read from their names), lists as lines. Reports with nothing in them yet are named in one line instead of drawn empty. Not yet: the web tab's charts, the insight feedback buttons, and the weekly report's CSV export.
- **Native app: every Settings tab is ported.** Settings opens on Devices as the web page does; the "still lives in the Tauri app" placeholder and the dimmed tab buttons are gone.
- **Native app (preview) on Windows and Linux**: the release workflows now compile the native app in a step of its own (a failure there does not stop the release), assemble it as a portable folder — `NeuroSkill Native/` with `neuroskill-native[.exe]`, `resources/` (the Tauri bundle's resources), and on Windows `openblas.dll` and the VC++ runtime beside it, the exe Authenticode-signed when the certificate is there — and publish `NeuroSkill-Native_<ver>_<os>-x86_64.tar.gz` with its signature into `latest-native.json` (`scripts/assemble-native.mjs`). The updater lays such a folder over the installed one file by file, the old files renamed `*.skill-old` and removed on the next start (Windows cannot replace a running executable, only rename it). On Linux the tray icon runs on a GTK thread of its own (tray-icon needs GTK's loop where the icon was made, which the window's winit loop is not); the window thread sends it what to show.
- **NeuroSkill is now the native app; the Tauri app and the Svelte UI are gone.** One binary (`skill-app`, packaged as `NeuroSkill.app` / `neuroskill`), the daemon inside, bundle id `com.neuroskill.skill`, updating from `latest.json`. `src-tauri/` and `src/` are deleted, with the crates only they used (`skill-tray`, `skill-jobs`, `skill-viz3d`) and the web-only scripts. What both shared moved: packaging config, icons, resources, Info.plist, entitlements and the Windows manifest to `app/` (`app/app.json` replaces `tauri.conf.json`), the LLM/EXG catalogs and HF download counts to `catalogs/`, translations and help pages to `crates/skill-app/{i18n,help}`. The build output folder is `target/` (was `src-tauri/target/`).
- **Upgrading from the Tauri builds**: `latest.json` keeps what their updater installs — on macOS the same `NeuroSkill_<ver>_aarch64.app.tar.gz` (now the native bundle), on Windows the zipped NSIS installer (a new, compact `scripts/create-windows-nsis.ps1`: Program Files\NeuroSkill, closes the old app, removes `skill.exe`, `skill-daemon.exe`, the `com.skill.daemon` service and the old Run key), on Linux the portable tarball. The native updater does the same: a `.tar.gz` is swapped or laid over the install, a zip's installer is run once the app has quit (`/S /RELAUNCH`). On start the app removes the old separate daemon's service (`skill_daemon::retire_service`: LaunchAgent, systemd user unit, Windows service) so it cannot hold the port. Launch at login is registered as `neuroskill`, replacing the Tauri app's entry.
- **Windows**: the app manifest (needed for Bluetooth) is embedded in `neuroskill.exe` by the linker.
- **Linux**: the tray icon runs on a GTK thread of its own; deb/rpm install `/opt/neuroskill/neuroskill` (+ `resources/`, `skill-tty`) behind `/usr/bin/neuroskill`.
- **`neuroskill://` links on every OS**: macOS hands the app the URLs it is opened with as Apple Events, which the app now takes (`src/mac_links.rs`); Windows/Linux pass them as arguments, and a second launch hands a link to the running app whole. The WidgetKit widgets are in the macOS bundle again (when built).
- **Pairing a browser extension in the browser works again**: `neuroskill://pair-browser?session_id=…&name=…` opens Settings → Extensions with "Connect a browser extension?" — Approve calls `/v1/pair/approve`, Deny drops it.
- **Native app: the montage editor** — its own screen, from Settings → Settings (the saved library: write a montage, preview it over numbered channels, save it, as the default for a device and channel count, edit, delete) or from a recording in History (its channels as they are read, apply a saved montage, take it away).
- **Native app: Activity** — hourly activity as a bar chart, Accurate? Yes/No on the browser's distraction, procrastination and research-stuck reads (`/v1/brain/feedback`), and Export CSV of the weekly report into Downloads.
- **Proactive Hooks: "Open session" works** — it opens in History the recording that was running when the hook last fired. (The Tauri app's button sent `timestamp_utc`, which the daemon refuses with 422, and waited on a time the daemon never filled in.)
- **Release signing without Tauri**: `crates/skill-sign` signs the update archives (minisign, the same format and key as `tauri signer`, checked by a test against the app's own verifier); `@tauri-apps/cli` is gone. The workflows pass the `TAURI_SIGNING_PRIVATE_KEY[_PASSWORD]` secrets (names kept) to it as `SKILL_SIGNING_PRIVATE_KEY[_PASSWORD]`.
- **No Tauri left in the help, translations, scripts or code comments**: the About text now reads "Built with Rust, threers, and…", the update help describes the signature check, `build-macos.sh` / `npm run help` / the smoke test / setup scripts use the native commands; the validation store records surface `native` (`tauri` rows from older builds stay readable).
- **Native app in your language**: it starts in the system's language (macOS/Windows preferred languages, `LANGUAGE`/`LANG` on Linux; `SKILL_LANG` still overrides), lays out right to left in Hebrew, and draws Japanese, Korean, Chinese and Hebrew in the system's own fonts — they drew as boxes before. Colour emoji (the language flags) draw too.
- **Every screen translated**: the tray menu, update notices, Dashboard, History, Compare, Search, Help and the Settings tabs (Clients, Activity, Extensions, Terminal, LSL, LLM, Voice, EXG, Devices, Goals, …) no longer show hard-coded English — 149 new strings in all nine languages, counted ones in each language's plural forms (`tp()`: Ukrainian one/few/many). Dates and decimals are written as the language writes them (`05.11.2026, 09:04`, `4,4 GB`). The text field's Cut/Copy/Paste menu and the screen-reader names of threers' own buttons follow the language too.
- **More of the app translated**: Settings → LSL and API Tokens (63 strings that German, Spanish, French, Hebrew and Ukrainian showed in English), History's day headings (`Fr., 06.11.`, `11/6（金）` — were English weekday and month names), and durations in each language's units (`3 хв 07 с`, `1,5 Std.`, `20分`). Decimal values on screen take the language's mark (`0,42`), and Help → Voice is translated in every language (it was English in all eight), as are the last English paragraphs of the Chinese hooks help and the Spanish API help. Tests guard it: every key the code names exists, every translation keeps English's `{placeholders}`, and every language has every help page.
- **Hebrew reads from the right edge**: labels, titles and card headings now start at the right of their boxes (they were mirrored into place but drawn from the left). The API Tokens tab is translated, and About names the language ("Deutsch") rather than its code. Settings' group names sit in a fixed column that wraps, so a long one (Ukrainian "Захоплення та приватність") no longer pushes its tabs out of line, and the LSL timeout choices use the language's units. `cargo test -p skill-app i18n_pictures -- --ignored` paints eight screens in Hebrew, Japanese, German and Ukrainian to check by eye.
- **Every screen checked in Ukrainian and Hebrew** (`i18n_pictures` now paints every screen and Settings tab, two per image; `SKILL_I18N_LANGS=uk,he`). Fixed what it showed: the language picker drew Hebrew, Japanese, Korean and Chinese names as boxes (a script's font loads only once it is chosen; until then the name is given in the current language), Settings → Updates showed `v{version}` unfilled, and Search's and Goals' time presets, Sleep and Activity durations wrote English units (`1h 30m` → `1 год 30 хв`). 39 more strings that German, Spanish, French, Hebrew and Ukrainian still showed in English are translated (API Tokens' description and access levels, Help's Voice tab, "No LSL streams found", log categories, "Auto").
- **Nothing cut short in any language, down to the smallest window (640×420)**: setting and toggle titles wrap instead of losing their ends (German, Spanish, French and Ukrainian ones did), Chat's message hint wraps in the box, and the Send/Stop buttons move under the box when the window is narrow. `cargo test -p skill-app i18n_overflows -- --ignored --nocapture` lists any label narrower than its text on every screen, in every language, at both sizes; `SKILL_I18N_SIZE=640x420` paints the pictures small.
- **The daemon's notifications in your language**: the weekly activity digest, the focus-declining nudge and the daily brain report were English whatever the app showed. The translations moved into a crate of their own, `crates/skill-i18n` (files now in `crates/skill-i18n/i18n/<lang>/`), which the app and the daemon inside it share; the daemon writes its notifications in the language saved in settings, else the one the app shows.
- **Live shows the brain, not just the connection**: while a device streams, the Live screen leads with the brain state (focus, relaxation, engagement, meditation, mood, cognitive load, drowsiness as 0–100 bars), the band powers averaged over the channels in use, PPG metrics (heart rate, RMSSD, stress index) when the device has the sensor, and focus and relaxation trends over the last minutes — from `/v1/activity/latest-bands`, polled while the screen is open. The device's state and each channel's quality are in words ("Connected", "Good"). `cargo test -p skill-app live_pictures -- --ignored` paints it with made-up readings.
- **Help → References is in the app**: the research-use disclaimer, the 61 numbered references behind the metrics (title, authors, journal and year, what each backs, a DOI or arXiv link that opens in the browser), and the open-source projects the app is built on (Tauri, Svelte and btleplug, no longer used, are gone from the list). What each reference backs is translated in every language (German, French, Hebrew and Ukrainian had it in English); titles and authors stay as published.
- **Help → Electrodes and the voice test are in the app**: Electrodes draws the head from above (nose up) with the connected device's electrodes at their 10-10 positions (MNE's standard montage), each lit by its live contact quality, with a legend, the placement tips and what each electrode is for; without a device, a Muse's sites, unlit, and a note to connect one. The head keeps its left on the left in Hebrew too. Help → Voice ends with a line to try: type one or pick one the calibration says, and Speak sends it to the voice in use.
- **Light theme**: Settings → Appearance → Theme offers System, Light and Dark (kept in the daemon, `/v1/ui/theme`, as the web app kept it); System follows the OS and switches when it does, and the theme shortcut (Cmd/Ctrl+Shift+T by default) flips between light and dark. The palette is the web app's light and dark tokens; text on coloured surfaces (primary buttons, lit electrodes) stays white in both. `SKILL_I18N_THEME=light` paints the picture tests light.
- **Accent colour**: Settings → Appearance → Accent colour offers the web app's eight presets (violet, the default, indigo, blue, sky, teal, emerald, rose, pink) as swatches; the choice is kept in the daemon (`/v1/ui/accent-color`) and recolours primary buttons, what is chosen and highlights at once, in both themes. `SKILL_I18N_ACCENT=teal` paints the picture tests in another accent.
- **High contrast**: Settings → Appearance → High contrast strengthens borders, secondary text and tracks in both themes. It is kept in the daemon now (`/v1/ui/high-contrast`, `UserSettings.high_contrast`, off by default); the web app only kept it in the browser. The app's window preferences travel as one `Prefs` (language, size, theme, accent, contrast). `SKILL_I18N_CONTRAST=1` paints the picture tests in high contrast.
- **threers' own controls and charts in the app's colours**: the app hands its palette to threers as tokens (`widgets::color::tokens()`), so text fields, toggles and chart lines follow the theme, the accent and high contrast like the app's own widgets (trend lines were threers' fixed blue whatever the accent).
- **Chat: Regenerate, Edit & resend, and the archive**: Regenerate asks the last question again with its answer replaced; Edit & resend puts a question back in the box with it and what followed it gone (as the web page did — the conversation shortened, the question sent again). A conversation can be archived from its header (`/v1/llm/chat/archive`); the sidebar's Archive section lists them, each to restore or delete for good. The token count is translated.
- **The rest of the web chat**: Parameters opens the conversation's settings — the system prompt with the six personas, the live EEG brain-state block put into it (from `latest-bands`, as the web page built it), the thinking depth (minimal…unlimited) and temperature, max tokens, top-K and top-P — kept with the conversation (`/v1/llm/chat/session-params`, the web page's fields plus the prompt and EEG choice) and sent with each question. Prompt templates fill the box by category. Voice input starts the daemon's listening in transcribe-only mode and types each final transcript into the box. Read replies aloud speaks each finished answer without its Markdown. An image dropped on the window goes with the next message as an image part, shown as a chip until sent.
- **Layout tidied**: every gap, padding and margin is on threers' 4-pixel spacing scale (`Space`); shared layout components replace ~70 hand-written flex boxes (`vstack`, `flow` for wrapping chip rows, `fill`/`fill_stack` for the label-beside-a-control column, `end_row` for action rows); text-only buttons (Restore, Show advanced, Archive) now line up with the text around them, in both reading directions.
- **Safer, clearer Chat**: deleting a conversation (×, or Delete permanently in the archive) asks first, in place; the composer shows Send only when there is something to send and Stop only while an answer is coming, and Escape in the message box stops it. History, Labels and Chat share one confirmation (question, then Cancel, then the red button), so History's "Yes, delete" is red now, not the accent colour.
- **Components from threers**: the app's buttons, chips, cards and delete confirmations are threers' new shared components (themed by tokens, with their own hover, press, focus and disabled looks; a disabled button leaves the Tab order); Chat's column breathes (12 px between its parts, the image hint grouped with the tools, which wrap when narrow); toggle knobs are white in the light theme too, not black.
- **Hover and focus follow the theme live**: buttons' and rows' hover, press, focus and disabled colours name the theme's colours (threers' new `var(--token)`), so a theme, accent or contrast change recolours them with the rest, not only after a rebuild.
- **More of the UI from threers**: on/off settings, setting rows, titled sections and progress bars are threers' components (the progress bar is now the accent colour, a little taller); focus rings follow the theme's focus colour.
- **Steppers say what they do**: the − and + beside a number are threers' stepper now, named "Decrease" and "Increase" for a screen reader (in all nine languages) instead of "minus" and "plus", and the side at the end of its range is greyed out and skipped by Tab.
- **Pages from threers' SwiftUI-style views**: Settings → Updates, Sleep, Permissions, Shortcuts, Appearance, UMAP, Terminal, LSL, Extensions, Screenshots, Goals (with its 30-day chart) and API Tokens (its name typed in a kit text field, Enter creating the token) are described as `threers::ui::view` trees (group boxes, described toggles, inline pickers, stacks, the sleep day bar, preset cards as radio buttons, permission rows with status dots, shortcut rows, accent swatches) whose presses do the app's actions (`Shell::perform`, `widgets::act`, `widgets::mount`, `toggle_el`, `setting_el`, `muted_el`, `dot_el`, `css_rgba`, `choices_el`, `note_el`, `row_el`, `flow_el`, `stepper_el`, `number_el`); they look as before, and tests click them as a screen reader finds them, by role and name.
- **All of Settings from threers' SwiftUI-style views**: every one of the 24 tabs is a view function of its model (Voice, Calibration with its profile form, Tools, Devices, General, Hooks, Validation with its sliders and reaction task, EXG, LLM, Embeddings, Clients with its QR code, Activity among the last), composed with the tab bar into one tree mounted once. The category bar names its tabs as tabs (selected one said), the advanced categories and LLM's advanced options and Hooks' history are disclosure groups (expanded state said), the reaction-time field is a named button, long descriptions wrap in their cards.
- **More pages from kit views, and less repeated code**: Live (its cards in an adaptive grid), What's New (its notes hosted as Markdown, Got it in the title bar), Downloads, Virtual Devices, Calibration, Compare, Focus Timer, History (each session a button saying whether it is open; deleting asks in place), Onboarding, SSVEP, the label entry, Search, Montage and Help (their fields and search boxes kit trees built once, so they keep their text as the rest redraws; Help's tabs said as tabs, its electrode map hosted as drawn) are view functions mounted by the page dispatcher, each under a `title_bar`. Repeated patterns became one helper each: `widgets::choice` (every selectable card: an accent outline when chosen, a radio to assistive technology, hover and press when choosable), `end_row_el`, `small_el`, `warn_el`/`warn_tone`, `markdown_el`; 124 `.fill_width()` calls went with `group_box` spanning its column; the imperative `progress`, `choice_row`, `choice_card` and their duplicates are gone; `confirm_el` is the kit's inline confirmation with the app's actions; `drawn(id, f)` hosts anything still drawn the old way; `on_enter`, `fill`, `setting` went with their last users.
- **Every page from threers' SwiftUI-style views**: Labels (its search box kept as the list filters, the edit field focused when editing starts, Esc and ⌘/Ctrl+Enter on it) and Chat (the composer kept as answers stream in, Send or Stop beside it, the sidebar, tools, settings and templates panels, the messages with Markdown answers) were the last; the node-to-action map, the page-wide click listener and the twelve imperative widgets (button, chips, toggle, stepper, number, confirm, …) are gone — the widgets module is the kit bridge alone.
- **Nothing drawn the old way is left on a page**: Help's electrode map (the head, its dots by position and contact, mirrored in right-to-left languages) and About are kit views, Settings has a title bar; text-only buttons stacked in a column (a reference's DOI link, the archive toggle) line up with the text around them. The last imperative widgets (`page_title`, `card`, `row`, `section`, `note`, `hbox`) are gone.
- **Adaptive grids keep their columns**: on Virtual Devices, Live and History a short last row no longer stretches its card across the page (threers' grid now does `repeat(auto-fill, minmax(…))`).
- **SSVEP and cVEP waveform**: each run draws its targets as a sine or a square (a choice on the SSVEP page, `waveform` on `POST /v1/ssvep/start`): SSVEP gains a square wave beside its sine, cVEP gains sine-shaped bits eased with a raised cosine beside its on/off flashes; defaults stay as they were (SSVEP sine, cVEP square). cVEP templates are kept per waveform (`|sine` in the key, so saved square templates still fit). A sine code runs at most 15 bits/s (4 frames a bit on a 60 Hz screen) so its easing is really drawn; selections are slower, and the default calibration stretches to fit.
- **Engine problems explained on every page**: when the engine is unreachable, refuses the app's token or is another version, a banner above the page says so and why (pages no longer just say "Loading…"); it goes when the engine answers. Live hides an empty Address row; Browse Labels shows Exact/Semantic as a choice with Add Label at the row's end and no "0 labels" while loading; Ask's New conversation button no longer looks like a text field.
- **SSVEP Start no longer fails silently**: with no EEG device streaming, the page says so and Start is off; any action the engine refuses with `{"ok": false, "error"}` now shows its reason instead of looking like it worked.
- **The old look, step 1 — font and colours**: the app draws in Absans again (the web app's face, restored to `crates/skill-app/assets/fonts`), with Helvetica Neue / Segoe UI / Noto behind it for letters Absans lacks (Ukrainian і, ї, є); buttons are the web app's near-white (dark) / near-black (light) instead of the accent, which now only highlights; chosen chips are raised and outlined, not filled.
- **The old look, step 2 — sections and footer**: every section is the web app's again — its heading above, in small capitals, the content in a rounded card; disclosure arrows are drawn chevrons; and the "Research tool only" note with the copyright line is back under every page.
- **The old look, step 3 — Settings sidebar**: Settings has the web app's sidebar again — each tab with its icon (the web app's own) and shortcut, under its group's name, Advanced's behind its disclosure — in place of rows of chips; ⌘1–⌘9 / ⌘0 (Ctrl off the Mac) choose the first ten tabs and ⌃⌘1… (Ctrl+Alt) the next, as before.
- **The old look — Ask**: the chat is laid out as the web app's again: the chats in a column of their own ("Chats" with a +), the conversation scrolling beside it with the composer kept at the bottom — the LLM warning above it, the Enter hint under it, Stop/Send in its accent-outlined box; your messages are accent bubbles at the right, answers dark bubbles beside an "AI" mark, Edit & resend / Regenerate under them; the tools are one quiet bar, with no stray "Loading…".
- **The old look — title bar, not sidebar**: the screen list down the left is gone; a title bar across the top, as the web app's, has the label and theme icons at the left, the Live / Find / Ask / History switch in the middle, and the engine's state, Settings (a gear) and the other screens (a ⋯ menu) at the right. Each page has the window's width again; Live is one column down the middle, as the web app's narrow window; Settings' sidebar and tab scroll apart.
- **The old look — tracked headings**: section headings, Settings' group names and Chats are letter-spaced as the web app's were (threers can space letters now).
- **The old look — heads, History, Live**: Settings tabs that had one get the web app's head again (the tab's icon on an accent tile, its name and what it is for); History opens on the streak banner (days in a row, days, hours, sessions, this week) over a month calendar with the recorded days lit to choose; Live leads with the headset's column — its light in a ring, its state, its photo (the web app's, built in), name and battery.
- **More headset photos**: ANT Neuro eego, Emotiv Insight / Flex / MN8 / EPOC X and Vital headphones show their photos on Live too (the web app's WebP files, built in as PNG).
- **Tints as the web app had them**: see-through colours (washes, highlights, hover) now mix as CSS mixes them (threers' sRGB blend space) in the window and in pictures, so a 14 % wash looks like 14 % again rather than about a third.
- **Start starts the LLM server**: with no model chosen, Start picks a downloaded one (a recommended one first, then the smallest), keeps it chosen and starts — no trip to Settings first (a chosen model that isn't downloaded is still not swapped for another, issue #92); it turns the server on if it was off, as before.
- **Starting the LLM server says why it can't**: the engine answers a failed start with the reason (no LLM backend in this build, the server turned off in Settings → LLM, no model selected or downloaded, the model file missing) instead of "init returned none", and keeps it as the server status's `start_error` until a start succeeds, so Ask and Settings → LLM show it beside Start. A build without the LLM server no longer claims a start succeeded. (`skill_llm::try_init` returns the reason; `init` is unchanged.)
- **Inkling 2 Mini**: Thinking Machines' 26.4B looped mixture-of-experts (3.4B active, 1M-token context, Apache-2.0) is in the model catalog — Unsloth's GGUF quants, UD-Q4_K_M recommended (~8–9 tok/s on Metal, ~20 GB of memory) — and runs through rlx-models' `inkling2` runner (`rlx-models/inkling` is on in `skill-llm`). Text chat only for now: its vision projectors are listed but not used. Needs an rlx-models with the Inkling 2 runner (past the pinned 7935c8e): build with `scripts/rlx local` until it is pushed and pinned (`scripts/rlx bump`).
- **LLM screens with the server running**: Settings → LLM no longer offers embedding models found on this machine (nomic-embed, BERTs — by their config's architecture or their name) as language models to use; Ask's message box is one surface inside its accent border instead of a field in a box. A window macOS hides (covered, another Space) no longer spins the main thread at 100 % asking for frames it cannot have: it waits until shown, and a skipped frame is retried after 50 ms rather than at once. `--snapshot` pictures are in the app's font.
- **Ask holds up with real conversations.** Long chat titles are cut short with an ellipsis (they ran over the × and into the conversation); the tool bar stays on one line with a token count shown; the focused message box has one outline; a question that was never answered can be asked again with Regenerate.
- **The LLM server's state is named in your language** in Ask and Settings → LLM, and Start becomes Stop as soon as the server is starting.
- **The footer wraps in a narrow window** instead of being cut off at both ends.
- **Drive the app without a window.** `skill-app --snapshot out.png --do click:NAME --do type:TEXT --do key:Enter --do until:TEXT` presses and types through the app's own input, for trying out a build where the OS lets nothing else do it.
- **Every screen driven and tidied**: labels sit level with the buttons beside them everywhere; one-line fields are one line tall; names in the accent, shortcut hints, the footer and the light theme's green, amber and grey text meet WCAG AA contrast; long model names and choices wrap in a narrow window instead of running out of their cards.
- **Opening Settings → LSL no longer holds up the other screens**: its network scan (3 seconds, repeated while auto-connect is on) runs beside the app's other reads.
- **Fixed on screen**: `{app}` and `{n}` showing as written in setup and Compare, "0-day streak! Great start!", "CVEP", changes of 0.00 coloured as better or worse, "Downloaded" said twice, the Goals icon a solid disc.
- **The window's text and emoji as in the web app**: light text no longer comes out thin (its coverage was corrected for a linear blend the window does not use), and emoji — the footer's ⚠️, flags — are in colour on the GPU too.
- **Starting a calibration answers at once**: the screen says it is getting ready, with Cancel, while the first instruction is read out (it stayed on the profiles for several seconds, Start still lit).
- **Pocket TTS is the voice**: Kyutai's small model (27 voices; English, French, German, Italian, Portuguese, Spanish, Dutch; CC-BY-4.0), on native RLX graphs, replaces KittenTTS, whose graph was an ONNX import. Who had KittenTTS selected gets Pocket TTS.
- **Speaking no longer breaks the LLM**: KittenTTS left a compiler setting on for the whole process, so an LLM loaded after the first words answered nonsense on the GPU.
- **A voice that fails says why**: what stopped the last utterance shows in Settings → Voice (it said Ready), and the log has the whole reason.
- **No ONNX voices**: the optional voice engines built on ONNX imports are gone (Chatterbox, Supertonic, Piper, LuxTTS, StyleTTS2/Kokoro, F5-TTS, MOSS-Nano, Soprano, Parler-TTS, MioTTS, MiraTTS, MeloTTS), and Zonos, which brought the importer along; who had one selected gets Pocket TTS. NeuTTS, Qwen3-TTS, Orpheus, Kyutai-TTS, Voxtral-TTS, Inflect-Nano, RLX-TTS, Sesame, Gepard and MetaVoice stay.
- **Voice language**: Settings → Voice picks Pocket TTS's language (English, French, German, Italian, Portuguese, Spanish, Dutch), with a voice native to it (unless you chose another) and a test sentence in it.
- **Settings use the width**: a setting's control sits at the end of its line (under it in a narrow window), numbers in one − value + control; long lists (the voices) are a menu; pages stop at a readable width in a wide window.
- **Clearer states**: cautions are amber notices, "active", "installed" and "experimental" are pills, empty lists say how to fill them, what is loading shows its shape, the focus timer, calibration and the daily goal are rings, and Compare's figures line up.
- **Chats have a menu**: archive or delete any of them from its ⋯.
- **Narrow windows**: Settings' sidebar becomes a column of icons (named under the pointer), so the page keeps the width; Compare's charts wrap.
- **Ways on**: Live with nothing connected offers Devices and Virtual Devices; a History session's montage and delete are in its ⋯ menu instead of a red Delete on each.
- **Fixed on screen**: a menu left open while the screen changed stayed in the corner.
- **Tidier screens**: Ask's tools are icons on one line; Appearance is rows in two cards; shortcuts show as keycaps; bedtime and wake-up step in one control; Activity's figures are tiles, without what was not measured; first-run setup is centred; About has a head.
- **Light and glass**: what is filled with the accent has a little light on it, and menus are glass.
- **Easier to read**: inline code in the light theme, disabled buttons and keycaps stand out; Add Label and Montage have their fields on a card; Screenshots' Apply follows what it applies.
- **Screenshots settings translated**: the French, Hebrew and Ukrainian pages had "Screenshots" in place of 26 texts each.
- **Hebrew reads right**: mixed Hebrew and Latin lines keep their order when they wrap, carets and selections are where the letters are, arrows point the way the calendar goes, menus open from their button's start, and Activity's main figures are in each language.
- **Keycaps drawn**: ⌘ ⇧ ⌥ ⌃ are drawn the same everywhere instead of in whichever font has them.
- **Read as written**: chat messages and release notes read in the direction of their own language, whatever the app's is.
- **Quieter lists**: a label's Edit and Delete are in its ⋯ menu, and a moment marked no longer says it lasted 0 s; a download with no known start no longer says "Unknown".
- **Activity in every language**: the rest of its figures and the kinds of task are translated.
- **A colour for each metric**: every score has its own colour wherever it is drawn (Live, History, Compare), picked so that neighbours stay apart for colour-blind eyes in both themes; the EEG bands are one ramp, slow to fast, in the accent's hue.
- **Accents that hold**: white text reads on every accent's fill (4.5:1), outlines and focus rings are seen on dark cards, and cards, tracks and the sidebar take the accent's hue rather than violet's.
- **Live in two columns**: charts as wide as their card, a pill per electrode (those not good say so), counts with their thousands apart; a trend starts afresh with a new recording.
- **Goals without alarm**: a day short of the goal is in the accent, not in red.
- **Pictures for developers**: `--do` gained `settle`, `full:`, `crop:`, `sweep:`, `size:`, `theme:`, `accent:`, `contrast:` and `lang:`; pictures are drawn on the GPU as the window is, at `--scale`.
- **Relaxation and engagement were 0 in Compare and search**: recordings write `relaxation`, readers asked for `relaxation_score`; both are read. An opened recording's scores are over its own channels, not always four.
- **Lapses count**: a channel that goes flat for a tenth of a second and comes back is at best "fair" for five seconds (a lossy stream read as all good).
- **Compare on one scale**: A's and B's charts share it and say its range; History's say theirs.
- **A long chart no longer freezes the window**: lines draw no more points than pixels.
- **Errors in words**: a read that fails says what went wrong, not its request; one that takes too long says so.
- **No false settings**: a switch not read yet is dimmed, rather than shown off; Compare leaves out a heart rate no device measured.
- **What to do next**: SSVEP and Calibration offer the devices when none is connected; Find says how to search; About leads to What's New, Help and Downloads; Hooks shows Save when there is something to save.
- **Narrow windows**: the tabs stay in the middle (the engine shows only its light), words stay whole on tiles, permissions line up; leftover English in German, French and Ukrainian translated.
- **Command palette**: ⌘K (Ctrl+K), or the ⋯ menu, finds every screen and Settings tab by typing, in all languages.
- **Offline, honestly**: without the engine, pages say they are loading rather than that there is nothing, and the banner says in words that it is not running.
- **Auto Do Not Disturb works again**: nothing had run it since the daemon took over, so its switch did nothing. It follows live engagement, leaves a focus mode you set yourself alone, and ends its own when the headset stops or the app quits.
- **Settings tabs say what they are for**, each with the same head; label suggestions leave out device markers, quiet hours read as times, and figures without stray decimals.
- **Find searches what you type** even on the EEG tab (it was ignored), and its first view says what each search is for. With the largest text in a small window, the main tabs and the shortcuts no longer overlap. Chat stacks its list over the conversation there; Compare, Extensions and Permissions wrap.
- **Labels**: a device's marker says what marked it, in your language, and the toolbar stays on one line in a small window.
- **Themes**: cards stand off the page in the light theme and the whole dark theme takes the accent's hue; what is chosen (tabs, chips, cards, chats) is marked in the accent; sections are spaced so a caption belongs to its card.
- **Settings keeps its place**: news from the engine no longer scrolls it back to the top, and the sidebar opens with the chosen tab in view.
- **A Mac look**: San Francisco on a Mac, with its real weights and optical sizes; headings in sentence case, neutral greys, hairlines between a card's rows, main buttons in the accent and Settings' sidebar with coloured tiles.
- **No title bar of its own**: on a Mac the app's bar takes its place, with the window's buttons in it; it moves the window, and a double click zooms it.
- **No flicker**: a poll changes a page in place rather than building it again, an open menu stays open, and a resize shows the page's own colour in its first frame.
- **System, light and dark** are followed by the window's frame too, and *System* follows the OS after either was chosen.
- **The window comes to the front** when the app starts, is opened again from the Dock or Finder, or is launched a second time (it opened behind the others, and a closed one could not be opened from the Dock).
- **Paired devices connect by themselves** as they turn up (just paired, switched on, Bluetooth just allowed) — before, only in the first minute after the start. *Connect automatically*, per device, replaces the default device; a paired EmotiBit is recorded alongside the EEG headset.
- **Add label in a window of its own**, a System/Light/Dark switch in the title bar, Inter as the typeface everywhere, VoiceOver and other screen readers, a comparison with both recordings' scores as bars, and no stall while a recording is opened.
- **The body beside the EEG**: skin conductance (level, responses, arousal), heart rate, blood oxygen, skin temperature and fNIRS (relative oxygenation) in History and Compare, and searched in Find → Body for when one was above or below a value.
- **Several devices**: Live has a card for each with its battery and readings, setup lists all that are about to pair, and an EEG headset takes over a wristband's own session, the wristband recorded alongside.
- **Settings → LLM → Auto-start on launch works**: the model loads at launch only with it on (it is off by default; until now it loaded whenever the server was enabled). Ask has a button to start it.
- **Device last seen** is when it last recorded, not when it was paired; a wristband alone is no longer told its EEG stopped.
- **Charts draw faster and sharper**: lines keep their corners, and take a fraction of the work.
- **Devices on Live**: your own with their photo and where they stand, those never connected apart, and one button each to connect, switch, disconnect or stop trying; a wristband alongside is let go of by itself. Only devices that were really found are listed.
- **Auto-reconnect** follows what you asked for: on after Connect, off after Disconnect.
- **Auto-connect on Live**: each of your devices has its own Auto switch beside it; History marks the days with recordings apart from the one chosen.
- **Linux builds install libxdo**, which the tray menu of the native app links against; without it the Linux app did not link.
- **Live leads with now**: one status line (recording, device, how long, signal, battery) and one button; the steps of a connection (looking, connecting, checking the signal, recording); the electrodes on a head, with one plain thing to do about those that read badly; and a first-device card when there is none yet.
- **Electrodes on a 3D head** again (the Tauri app's head model), on Live and in Help → Electrodes: each electrode in its signal colour, turned by dragging or the arrow keys.
- **Each device on the head as it is worn**: a Muse as a band across the forehead and over the ears, MW75 headphones with rings round the ear cups, IDUN/AWEAR in the ears, Vital at the ear cups and top of the band, and caps at their 10-10 sites (now on the scalp, not the face).
- **The 3D head on the GPU**: studio-lit, smooth-edged and drawn at the screen's resolution, about ten times faster to turn than before (a CPU drawing stands in while the GPU starts, or where there is none).
- **Glass**: on a Mac the window is frosted glass (Liquid Glass on macOS 26 and later), what is behind it showing through; not with Reduce transparency or high contrast (`SKILL_NO_GLASS=1` turns it off).
- **Ask from Live**: a question about your recordings typed on Live is asked in Ask; Live leads with one word and a sentence on the state of mind, and shows no scores while no sensor touches the skin.
- **Windows of their own** (Add Label, Focus Timer) have the app's own bar, their name in its middle, as the main window has.
- Text fields: a click puts the caret where it lands, and a drag selects (lost when threers' fields were rewritten).
- Onboarding: the Bluetooth step is passed over when the check finds it on after Next; "Checking Bluetooth…" while it looks; the fit step no longer assumes four sensors; "Paired" in sentence case; Done had `{app}` unfilled; one primary button per step.
- Raw Signal: window 5/10/30 s, scale (auto or ±50/100/200 µV), 1–45 Hz band-pass and 50/60 Hz notch (filtered as samples arrive), pause; each channel's contact as a dot; a bar of each band's share (δ θ α β γ) with a legend and a spoken summary; time and Hz axes. Drawn a column at a time with an FFT: a 32-channel 1000 Hz 30 s frame takes ~17 ms (was 1.2 s).
- Live: once settled, the Now card says the state of mind, which way focus has gone over the last few minutes, and shows it as a sparkline; trends drawn on a fixed 0–100 scale (a steady score sat at the bottom).
- Notifications: device warnings (headset off, battery low) arrive as system notifications while the window is not in front; on macOS through UNUserNotificationCenter (the old API was silently dropped, and the `notify` command hung looking up a bundle id).
- Faster first frame: the window's 3D pipelines are made when first needed (first frame ~0.32 s, was ~0.8 s; the first launch after an update no longer compiles them all before drawing). `scripts/dev-app.sh --trace` prints the startup steps.
- Focus stays where it was when a language, theme, accent or contrast change builds the window anew (its ring too).
- Raw Signal: drawn on a thread of its own; "Mark" adds a label at that moment and shows it as a line on the traces; fixed the pictures freezing a few seconds after the tab opened.
- "Discard recordings when the headset isn't worn" also trims: a CSV recording worn for part of it keeps that part and 5 s either side, when more than 30 s before or after was not worn (its start and length follow).
- Deleting or discarding a recording takes its epochs out of the day's store: search no longer finds it, nor do a range's metrics count it; search skips hits whose epoch is gone.
- A language, theme, accent or contrast change keeps where the page was scrolled.
- A style threers does not take is skipped and logged in the app (a debug build too), not a crash; tests and the driver still stop on it. threers now takes `calc()` of one unit.
- A test draws every screen and Settings tab in every engine state (connecting, unreachable, connected, lost), and Raw Signal on a recording; the driver's sweep was run in Hebrew and light.
- Recordings are closed properly when the app is asked to end (SIGTERM: logging out, an update, `kill`): before, their sidecar was left at 0 samples. History shows such a recording's samples as an estimate (≈).
- The windows of one screen (Raw Signal, a label, the focus timer) open where they were last, if that is still on a screen (`windows.json`).
- Tests no longer write the user's own files: the stress test had turned the installed app's "Install updates automatically" off (`auto-update.txt`); restored, and the updater's and the app's files go to a temporary folder in tests.
- Recordings left open by a crash or power loss are finished when the engine starts (`skill_history::repair_unclosed`: the samples counted from the file, the end worked out, `"recovered": true`); one written to in the last 30 s is left (a session just opened).
- Settings → Appearance → Separate windows: "Reset positions" forgets where the windows of one screen were and brings those open back beside the main window.
- The changelog's own entries were filed under Bugfixes when they were features; sorted.

- **Daemon events no longer arrive several times**: a window that subscribed to several daemon events in a row (calibration, SSVEP) opened one WebSocket per subscription, because each started connecting before the first socket existed — so every event, toast and action ran once per socket. Connection attempts are now shared (`src/lib/daemon/ws.ts`).

## [0.1.3] — 2026-11-20

### Features

- **Raspberry Pi**: the app runs on a 64-bit Raspberry Pi 4 or 5 with Raspberry Pi OS Bookworm or Trixie (aarch64 `.deb`/`.rpm` from the `Trial — Linux arm64 packages` workflow; install and LLM chat verified on a Pi 5). On a Pi, `auto` inference runs every model on the CPU: the VideoCore GPU shows up as a wgpu adapter but is slower, too small for model weights, and has given wrong output. Choosing `wgpu` explicitly still tries it; `SKILL_ACCEL_RASPBERRY_PI=0|1` overrides detection. See `docs/RASPBERRY_PI.md`.
- **LLM on the CPU uses ~4 GB less memory**: Qwen3.5 token embeddings are looked up outside the compiled graphs whenever the model runs on the CPU (`RLX_QWEN35_HOST_EMBED=1`, set automatically unless already set). Each compiled graph used to hold its own 1 GB float copy of the table: Qwen3.5-0.8B peaked at 7.0 GB instead of 3.0 GB at a Pi's cache budget, with byte-identical output.

- **Session trace**: every recording reports once a second what it costs and whether all of it arrives — sample rate, ingest lag, breaks in the time stamps (dropped samples), pipeline CPU, bytes written, failed writes, epochs sent to and dropped by the embedder, daemon CPU and peak memory. Sent as a `SessionTrace` event, logged once a minute (at once when storage fails), and kept under `trace` in the recording's sidecar JSON.
- **Parquet recordings survive a crash**: after every row group the raw EEG file is synced and its footer checkpointed (`.parquet.ckpt`), and rows not yet in a row group go to a small journal (`.parquet.tail`). A recording left without its footer by a crash, a kill or a power cut is rebuilt the next time a recording starts. Both side files are removed on a clean close.
- **LSL streams are stamped on this machine's clock**: EEG samples and markers are mapped to this computer's Unix time through LSL clock synchronisation (the outlet's time service, re-measured every few seconds), so a source on another computer — whose wall clock may differ from ours — is recorded on the same timeline as markers and labels. When the time service does not answer, a stream's declared wall-clock reference (`<clock_reference>`, as the `nesdk-lsl` bridge writes) is used, else its arrival time. Previously LSL recordings carried the sender's process clock.
- **Automatic recording format**: new `auto` storage format, now the default for new installs: CSV for small streams, Parquet once a stream reaches 4 096 values per second (channels × sample rate), e.g. 16 channels at 256 Hz. Existing settings are kept as they are.
- **LSL markers**: during an LSL session every marker stream on the network (type `Markers`, text or numeric, including ones that start later) is followed. The network is searched for new marker streams about once a second: a stream that appears during a session is joined within about 1.5 s, and what it sends before that is lost (LSL does not replay). Each marker is written to the recording's new `_markers.csv` sidecar with its sub-second Unix time, broadcast as a `Marker` event, exported to BIDS as a `marker` event, and stored as a label when it differs from the previous marker of its stream (a repeated trigger becomes one label a minute, not one per repetition).
- **Lossless recording (setting, off by default)**: Settings → Recording Format → *Lossless recording*, or `POST /v1/settings/lossless-recording`. Samples, markers and sensor data that arrive while the recording cannot be opened (disk full, directory missing) are held in memory — up to 128 MB, a quarter of an hour of 32 channels at 500 Hz — and written in order once it opens; and when a session is cancelled, what the device has already delivered is written before the session closes instead of being discarded. Data written late is recorded but not analysed.
- **Integer sources are recorded as integers**: an LSL stream of integers (`int8`…`int64`, e.g. `nesdk-lsl --int`: the amplifier's own nanovolt counts) is stored in the Parquet recording as `int64` counts with delta encoding, with the microvolts one count stands for in the file metadata (`skill.eeg_scale_uv`). Exact, and less than half the size: an hour of a 32-channel 500 Hz amplifier is 163 MB instead of 357 MB as `f64`. Readers (`read_eeg_parquet`, BIDS export, re-embedding) get microvolts as before; crash recovery keeps the form. Other adapters can opt in through `DeviceAdapter::eeg_scale_uv`.
- **LSL units are honoured**: a stream that declares its channels in nanovolts, millivolts or volts is converted to the microvolts the pipeline works in (it used to be taken as microvolts whatever it said). Streams without a unit, or with one that is not a voltage, are unchanged.
- **Clock check while recording (setting, on by default)**: every five minutes during a session this computer's clock is compared with a time server (SNTP; by default the server the operating system's own clock service uses — `time.apple.com`, `time.windows.com`, `pool.ntp.org`). The difference is never applied to the clock or to the time stamps: it is reported (`ClockCheck` event, `clock_offset_ms` / `clock_uncertainty_ms` in the session trace), kept beside the recording in `exg_<ts>_clock.csv`, and a clock more than 50 ms out raises a warning. `skill_data::wall_clock::ClockCorrection` fits a recording's checks (offset and drift, weighted by network round trip) to correct time stamps afterwards, and the BIDS export states the measured offset in the EEG sidecar (`ClockOffsetSeconds`, `ClockDriftPPM`, `ClockChecks`) and gives `acq_time` on the server's clock (`correctClock: false` leaves it). Settings → Recording Format → *Check the clock while recording*, or `/v1/settings/time-check` (`enabled`, `server`, `interval_minutes`, `warn_ms`). A lab with its own time server on the local network — or PTP-disciplined machines — names it in `server` and gets sub-millisecond agreement between its computers; over the internet a check is good to a few milliseconds.
- **LSL accelerometer readings carry their own time**: the accelerometer stream beside an EEG stream is put on this computer's clock like the EEG (it used to be stamped with the moment each reading arrived). `ImuFrame` gained an optional `timestamp_s` for sources that stamp their readings.
- **Companion devices (setting, off by default)**: a second device recorded in parallel with every session, into the same recording and on the same clock — Settings → Recording Format → *Record an EmotiBit alongside*, or any connect targets through `POST /v1/settings/companion-devices` (`["emotibit"]`, `["emotibit:192.168.1.40"]`). The session stays its own device's: a companion's vitals, sensor streams and markers go to the `_vitals`, `_sensors` and `_markers` files, its motion and battery become sensor channels (`accel_x` … `battery_pct`), and its EEG / PPG / fNIRS frames are not recorded. A companion that is missing does not hold a session up and one that drops out does not end it: it is looked for again every five seconds, and every connection and loss is recorded as a marker (`emotibit connected` / `emotibit disconnected`, source `companion`).
- **Montages — by default and after the fact**: a recording's channels can be given labels, a kind each (EEG, EOG, ECG, EMG, reference, trigger, other), bad-channel marks, positions, a reference and a ground.
  - *By default*: Settings → Recording Format → *Montages…* keeps a library of named montages and makes one the default for sessions by device name (`EN32*`), device kind and channel count. Such a session records and analyses under the montage's labels; what the device called its channels is kept beside the recording.
  - *After the fact*: History → a session → *Montage* gives any recording a montage, replaces it or removes it. Nothing recorded is rewritten: the montage is a file of its own beside the recording (`exg_<ts>.montage`) and is laid over it when it is read; BIDS export writes its labels, channel types, bad channels, reference and ground.
  - *Written however is at hand*: labels in channel order (`Fp1 Fp2 F7 …`), single channels (`CH3=Cz`, `CH32=HEOG:eog`, `CH7=T7!` for a bad one), a JSON list, a `{recorded name or number: label}` map, a montage written out in full, or the name of a saved one. A montage may cover only some channels and may name channels a recording does not have; what does not fit comes back as warnings, not as an error.
  - *API*: `GET/POST /v1/settings/montages`, `POST /v1/settings/montages/save` (`{name, montage, defaultFor?}`), `…/delete`, `…/preview` (lay a montage over channels without saving), `GET /v1/history/sessions/montage?csvPath=`, `POST /v1/history/sessions/montage` (`{csvPath, montage | null}`).
- **LSL accelerometer**: the `<name>-Accelerometer` stream a source publishes beside `<name>-EEG` is recorded as IMU data (mm/s² converted to g).

### Performance

- **Faster prompt processing on the CPU**: rlx-models now compiles CPU prefill graphs from a 32-token minimum instead of 256. CPU prefill cost follows the compiled width rather than the prompt, so a short chat prompt paid for 256 tokens. On a Raspberry Pi 5 (Qwen3.5-0.8B, ~22-token prompts, through the daemon) prompts took 3.1 / 5.6 / 5.6 s instead of 12 / 45 / 50 s, with identical output. GPU backends keep the 256 minimum.

- **Smaller Parquet recordings**: raw EEG is written in row groups of 10 s of signal (sized from the stream's own rate, no longer one per 256 samples) with byte-stream-split encoding and ZSTD — about 2.6× smaller than before and 3× smaller than CSV on a 500 Hz test signal.
- **Band-metrics Parquet file 15× smaller**: `_metrics.parquet` was cut into a new row group on every flush — twice a second — and with twelve columns per channel (432 for 32 channels) nearly all of the file was per-column headers: about 700 MB an hour for a 32-channel stream. Row groups are now a minute of metrics, encoded with byte-stream-split and ZSTD and without per-column statistics. Values are unchanged.
- **Whole-frame recording path**: sources that deliver complete frames are written and queued for embedding without per-electrode buffering.

### Bugfixes

- **EEG FFT on a Raspberry Pi**: `auto` no longer probes or calibrates the GPU FFT on a Pi, where the VideoCore's 256-invocation workgroup limit made it panic at startup (caught, but logged and competing with the LLM for the four cores).
- **Bluetooth warnings on Linux say what is wrong**: with no usable Bluetooth the daemon warned "not authorised … needs NSBluetoothAlwaysUsageDescription in its Info.plist" (webbluetooth's Apple wording) every 5 s. On Linux it now says `bluetoothd` is not reachable over D-Bus (install `bluez`, enable the service) or that there is no Bluetooth adapter (on a Raspberry Pi, a `disable-bt` overlay), and warns once per reason instead of on every retry (~17 000 identical lines a day). Verified on a Pi 5 in both states.
- **Clippy 1.100**: index loops rewritten as iterators (`needless_range_loop`) in the CSV and Parquet session writers, the Iroh remote PPG decoder and the NeuroRVQ epoch encoder, and a `needless_bool` in the tool-call filter; no behaviour change. `zero_gpu_layers_does_not_veto_an_explicit_accelerator` now checks against the shared device policy, so it holds on machines with no accelerator (a Raspberry Pi).

- **A recording that cannot be opened is retried**: when the recording could not be created (disk full, directory missing) the session used to run on while silently discarding every sample. It now raises an error toast and retries every 5 s until storage works.
- **Parquet crash recovery could lose every row group of a small stream**: the checkpoint that makes a row group recoverable was written before the writer's own buffer had been flushed, so a row group whose last pages were small (few channels, a low rate, well-compressing data) was not entirely in the file when the checkpoint vouched for it — after a crash recovery then fell back to the journal alone. The buffer is now flushed before the sync.
- **LSL time stamps drifted from the wall clock over long recordings**: the difference between the LSL clock (monotonic) and Unix time (disciplined against a time server) was measured once when a stream was opened. The two run at slightly different rates — in a one-hour recording markers ended up 54 ms from the time they were sent. The difference is now re-measured every 5 s and followed smoothly (at most 500 ppm), so samples stay evenly spaced while they and the markers keep to the wall clock.
- **Failed writes are counted**: CSV and Parquet write errors were ignored; they are now counted, logged and raise a toast.

- **LSL: a restarted sender was sometimes never found again.** A device's streams share one source id (its EEG and its accelerometer), and the search for the restarted stream took the first answer — the accelerometer's as often as not — so the session sat beside a stream that was back until the idle timeout ended it. The stream is now looked for by source id and name. A restart is noted (marker `source restarted`, counted in the trace) whichever way the connection came back, and the new sender is asked for what it sent in the meantime.
- **LSL: time stamps ran ahead on a slow link.** With 400 ms between a sender and this machine, a recording's time stamps drifted up to 92 ms ahead and stayed off for a minute after the link was normal again (rlsl ≤ 0.1.1 reads the answer to a time query against the query sent last, not the one it answers). The sender's clock is now measured by skill itself, every answer matched to its own query, slow exchanges not believed, and the offset moved no faster than clocks drift.
- **LSL: the idle timeout setting had no effect.** The session runner ended every silent session after a fixed 30 s. An LSL session is now ended after what the LSL tab says (and never, when that is off); the default is 2 minutes instead of 15 s, so that a sender that is restarted or cut off for a while is back in the same session.

### Refactor

- **3D views drawn by threers instead of three.js**: the electrode head (onboarding, dashboard, Help → Electrodes), the search graph and the UMAP viewer now render with [threers](https://github.com/eugenehp/threers), a Rust renderer on wgpu, compiled to WebAssembly in the new `crates/skill-viz3d` — WebGPU where the web view has it, WebGL2 otherwise. They look and behave as before: checked side by side against the three.js versions in Chromium and WebKit, including picking, hover, the camera fly-to, the chronological trace and PNG export. The electrode head's placement on the scalp (casting from the cranium centre, falling back to the closest point), the Muse band and hit-testing moved into Rust with it, and the Muse band now shows over the scalp instead of mostly sinking under it.
- `three`, `@types/three`, `@threlte/core` and `@threlte/extras` are gone from the frontend dependencies, with the two unused Threlte UMAP components (`UmapCanvas`, `UmapScene`).

### Build

- **`npm run bump` no longer prints the whole dependency graph**: its Cargo.lock refresh runs `cargo metadata` only for the lockfile update, but inherited stdout and dumped several MB of JSON into the terminal. stdout is now discarded; cargo's progress and errors (stderr) still show.

- **Faster Rust CI**: the Linux Rust job spent ~62 of its 66 minutes compiling and 24 s running tests. Clippy and tests now run as parallel jobs (`Rust — clippy`, `Rust — test`), each with its own kache store. Unit and integration tests run in one cargo invocation per crate selection, so shared dependencies are no longer rebuilt for a second step that selected a different crate set. kache now caches C/C++ (`cache-c-cpp`): DuckDB's bundled C++ — built by the `libduckdb-sys` build script, ~10 min each, six times per run — was the largest cost and was never cached (73% of crates hit but only 23% of compile cost).

- **npm audit clean**: all 7 low-severity warnings came from `deepmerge` 4.3.1 (GHSA-gcqx-w48m-w2h4, prototype poisoning through an own `__proto__` key merged into a null-prototype target), pulled in by `@sveltejs/vite-plugin-svelte`. No patched release exists, and npm's suggested `--force` fix would have downgraded SvelteKit to 0.0.30. `deepmerge` is now overridden with `patches/npm/deepmerge-4.3.1`: upstream 4.3.1 plus a `__proto__` guard in `mergeObject`, with identical output on ordinary merges. Remove it once upstream ships a fix.
- **npm dependencies updated** within their ranges (Biome 2.6.8, SvelteKit 3.2.0, Vite 8.3.8, Tailwind 4.3.5, bits-ui 2.21.0, maplibre-gl 6.18.0, marked 18.2.0, …); `biome.json` schema bumped to match. `allowScripts` now names `esbuild@0.28.2`, so its postinstall runs again after the update.

- **Linux release setup recovers from a bad apt install instead of only reporting it**: the cached install is now non-fatal, `pkg-config` decides whether glib, GTK, libsoup and WebKit are really present, and if not they are installed directly with up to three retries. The step fails, with a clear message, only if that also fails. The package list now lives in one file shared by both paths.

- **macOS DuckDB link fix applies again**: the vendored `libduckdb-sys` patch (`-bundle` on the static-extension autoregister archive, the fix for the v0.1.0-rc.4 "not 8-byte aligned" link failure and the `unable to open object file` warnings) had stopped applying when `duckdb` moved to 1.20000.2 — Cargo reported it as an unused patch. Re-vendored as `patches/libduckdb-sys-1.20000.2`; upstream moved the link line into `build.rs`, so the change is now in one place.
- **Release bump preflight passes again**: Cargo's new `unused_dependencies` lint printed 25 manifest warnings, which `npm run bump` treats as fatal. Unused dependencies removed; dependencies used only behind a feature (`axum`, `async-stream`, `anyhow`, `hf-hub`, `serde_json`, `tokio`) made optional under that feature; `llmfit-core` limited to non-macOS targets; test-only dependencies moved to `[dev-dependencies]`; `src-tauri` takes the workspace `rustls`; the iroh crates inherit the workspace lints.
- **CI**: the integration-test step no longer errors on test targets with `required-features` (skill-eeg's `fft_*` need `slow-tests`), and the release-notes / test-target scripts type-check under `svelte-check`.
- **Advisory ignores pruned**: 23 entries in `.cargo/audit.toml` and one in `deny.toml` matched nothing — crates gone from the graph, fixed by upgrades, or (the gtk-rs GTK3 set) withdrawn by RustSec on 2026-08-14 — and a dead ignore hides a future advisory with the same ID. `cargo-deny`'s `advisory-not-detected` warning is gone.

- **`npm run release -- --stable`** ships the bare version (0.1.2, not 0.1.2-rc.2) instead of promoting an RC build that keeps its `-rc.N` version. Run 1 merges every RC's notes into one fragment, bumps to the bare version, pushes and tags so CI builds a normal release. Run 2, once the builds pass, rebase-merges the PR. It is a fresh build of the same commit, not the exact bytes tested as the RC.
- **Releases are checked against what is published, not what the clone last saw**: `npm run release -- --rc` now fetches first and refuses, with the fix, to cut an RC on a version that already shipped, to reuse an existing tag, to branch from a local `main` behind `origin/main`, or to use a release branch whose upstream is not `origin/<branch>`. From `main` with a shipped version it starts the next patch by itself, and it passes the chosen version to `bump` explicitly.
- **`npm run bump` can be interrupted safely**: Ctrl-C reverts the bump and exits 130 (it used to leave a half-applied bump), and a failed bump now restores only the files it changed instead of running `git checkout -- .`, so your own uncommitted edits are no longer thrown away.
- **`npm run tag` explains itself and is safe to repeat**: it reports a tag that exists on another commit or on a remote instead of exiting silently, checks every remote before changing anything, never moves a published tag, and pushes a tag that already sits on HEAD.
- **`npm run check:test-targets`** fails if a test file in a crate with `autotests = false` is not registered in `tests/it.rs` or as a `[[test]]`, which would otherwise be skipped silently. It also runs in the bump preflight.
- **`npm run check:cross`** type-checks the Windows daemon and app through cargo-xwin, so a break that only shows off macOS (like the `sysinfo` 0.40 change in `skill-gpu`) is found before tagging. `release --rc/--stable --cross-check` runs it first.
- **`npm run clean:rust:debug`** wipes `target/debug` and `tmp` and reports the space reclaimed (`--dry-run`, `--rebuild`), since stale build generations otherwise grow it to about 17 GB.

- **Linux packages built in a Debian container**: `scripts/build-linux-container.sh` builds the app, daemon and tty, and the `.deb`/`.rpm`, inside `debian:bookworm`, so the binaries need glibc 2.35 at most (they needed 2.39 when built on the Ubuntu 24.04 runner, which Raspberry Pi OS Bookworm cannot run) and the `.deb` Depends name versions Bookworm has. It also runs rlx's ISA portability scan with symbols kept (the release link with mold otherwise drops the whole symbol table) and starts the daemon under an emulated Cortex-A72 and A76.
- **Linux arm64 trial**: builds through that script (full app by default, `os: bookworm|trixie`), gates the glibc floor, and installs the `.deb` into `debian:bookworm` and `debian:trixie` arm64 containers to check its dependencies and shared libraries resolve and the daemon starts.
- **rpm spec**: backticks in a comment inside the spec heredoc were run as shell commands by `package-linux-system-bundles.sh` (`Requires:: command not found`); now quoted.

- **`npm run build:viz3d`** rebuilds the 3D views' WebAssembly (`scripts/build-viz3d.sh`: `wasm32-unknown-unknown`, `wasm-bindgen-cli` at the crate's exact version, `wasm-opt` when installed) into `src/lib/viz3d/pkg/`, which is committed so frontend builds and CI need no Rust toolchain. Rebuild it after changing `crates/skill-viz3d`; that crate is its own workspace, so the Rust CI jobs do not compile threers. `cargo test` in the crate renders each view headless and checks electrode placement and picking.
- The app's CSP allows `'wasm-unsafe-eval'` in `script-src`, which WebAssembly needs to compile (it does not allow `eval`). Without it the 3D views show "3D view unavailable".

### Dependencies

- **rlx** → `f6575a59`, **rlx-models** → `7935c8e4` (CPU prefill floor above).

- **bids-rs 0.0.6 from crates.io**: the BIDS export crates (`bids-core`, `bids-io`, `bids-eeg`, `bids-validate`, `bids-layout`) now come from crates.io at 0.0.6 instead of the bids-rs git `main` branch (0.0.4), so builds no longer depend on that branch. 0.0.6 adds no new audit findings (0.0.5 would have brought in `rsa` and an old `rustls-webpki`); `bids-schema` now uses `rustls-graviola` for TLS. Export behaviour is unchanged.

- **jiff 1.0, rusqlite 0.43, jsonschema 0.61**: `skill-time` moves to jiff 1.0 (the `Zoned` → `ZonedDateTime` rename stays inside that crate); rusqlite 0.43 brings a newer bundled SQLite for the legacy-store readers; jsonschema 0.61 for tool-argument validation. jiff 0.2 stays in the lock through `env_logger`.
- **Frontend**: `@sveltejs/kit` 3.3.1, `@tauri-apps/api` and `@tauri-apps/cli` 2.12.5, `maplibre-gl` 6.19, `marked` 18.2.1.

- **rlsl** and **rlsl-iroh** → 0.1.2. The two LSL fixes above are now also made upstream: rlsl's own `time_correction()` matches each answer to the query it echoes, and a lost stream is looked for by source id and name. DNS-SD discovery (rlsl's new `mdns` feature) is not enabled.

- **chrono → jiff, behind the new `skill-time` crate**: skill's own code no longer uses chrono. Every clock read, time-zone lookup and date parse now goes through `crates/skill-time`, the only crate that names the date library, so a future swap is a change there alone. Behaviour is unchanged: the `date` tool, the weekly digest and daily brain report schedules, the validation "disable today" midnight, Oura date parsing and terminal-log names give the same results. Days whose midnight is skipped by a DST change now start at the end of the gap; before, the weekly digest and daily report used 0. chrono is still in the lock through Arrow and Parquet (via DuckDB), `emotibit`, `antneuro` and, on Windows only, `wmi`, so RUSTSEC-2026-0543 (chrono unmaintained) still applies until those move.

- **rlsl / rlsl-iroh 0.0.6 → 0.1.1** (from crates.io), which bring:
  - **A reader that fell behind lost its stream.** rlsl took its buffer length as 360 samples instead of 360 seconds and ended the feed of a consumer that fell further behind — 0.7 s at 500 Hz. A session that stalls for seconds (a slow disk, a long analysis step) now finds the whole stream waiting.
  - **Compressed LSL feeds.** The LSL adapter asks sources on other computers for a compressed feed (`stream-zstd`, about 70 % of the bytes on the network for an EEG stream); sources that cannot give one, and sources on this machine, send the plain protocol as before. `SKILL_LSL_COMPRESSION=1` / `0` forces it on or off.
  - **Streams that answered over IPv6 first.** Resolved LSL streams always carry the IPv4 address they answered from (an IPv6-first reply used to leave a stream unreachable), and inlets connect to that address first.

## [0.1.2] — 2026-11-13

### Features

- **EmotiBit support**: connect an EmotiBit board over Bluetooth (`emotibit-ble` firmware) or WiFi (stock firmware). Heart rate, inter-beat intervals, SpO2 and skin temperature record as device vitals, accelerometer and gyroscope as motion, and battery as battery. A BLE board is found by its GATT service; add a WiFi board as `emotibit:<id or ip>`.
- **Electrodermal activity and other scalar sensor streams are recorded**: a new `_sensors` sidecar (CSV or Parquet) stores one `timestamp_s, channel, unit, value` row per sample, so EDA, the SCR metrics, thermopile, humidity, magnetometer and raw PPG share one file regardless of rate. Subscribers also receive a live `SensorSample` event. Other devices with a scalar stream and no dedicated event can use the same `DeviceEvent::Sensor`.
- **EDA analysis**: skin conductance is analysed as it is recorded. Every five seconds you get the tonic level (SCL), skin conductance responses per minute and their size, and arousal as a z-score against the session's own baseline. Artifacts (lost contact, impossible jumps) are rejected rather than counted. The results are stored beside the raw samples as `eda_*` channels.
- **Live EDA card**: the dashboard shows the skin-conductance trace with the derived metrics, for an EmotiBit or any device that reports an `eda` channel. It says when the baseline is still being learned and warns about poor skin contact.

### Bugfixes

- **Sidecar files were miscounted and left behind**: `_vitals` and `_fnirs` files were treated as sessions by history listing, loaded as EEG by the EEG-file filter, and not removed when a session was deleted. One shared list of sidecar suffixes now drives all three.

### Build

- **`npm run release -- --rc --skip-checks`** (and `npm run bump -- --skip-checks`): cut a release candidate without any local testing or compilation. `bump` skips its preflight (frontend checks, the i18n check, vitest, clippy and cargo test), and `npm run tag` pushes the tag with `--no-verify` so the pre-push hook does not re-run them either. The version and tag safety checks and the pre-commit hook still run, and CI is the first to see the commit.
- **Heavy integration tests are opt-in**: nine model-, GPU- and measurement-dependent test targets (`fft_*`, `qwen3_tts_e2e`, `tts_validate_e2e`, `asr_e2e`, `asr_funasr_nemotron_smoke`, `rlx_image_embed`, `rlx_semantic`) sit behind a per-crate `slow-tests` feature, so `cargo test --workspace` no longer links them. Most were `#[ignore]`d or skip themselves without cached models. `cargo test-slow` runs everything; the documented run commands and the two TTS scripts pass the feature.
- **Smaller dev builds**: dependency crates build with no debug info and DuckDB at `opt-level = 1`, `split-debuginfo = "off"` stops kache writing `.dSYM` bundles, the `skill` library is built as an `rlib` only, benchmark binaries sit behind a `bench-tools` feature, and seven crates link their fast integration tests into one `it` binary each. A full workspace test build is about 6 GB instead of over 49 GB.
- **Linux release and CI builds no longer fail on a stale apt index**: the runner image's package index can be days old and the mirror drops superseded versions, so `cache-apt-pkgs-action` asked for files that were gone, the whole install failed while the step still reported success, and the build died later on `glib-2.0 was not found` (v0.1.1, v0.1.1-rc.3 and v0.1.2-rc.1) or `libsoup-3.0 not found` (PR CI). The apt index is now refreshed first, with retries, and a check right after the install fails immediately with a clear message if glib, GTK, libsoup or WebKit is missing.

### i18n

- **EDA card strings** in all nine languages.

## [0.1.2-rc.2] — 2026-11-13

### Build

- **Linux release and CI builds no longer fail on a stale apt index**: the runner image's package index can be days old and the mirror drops superseded versions, so `cache-apt-pkgs-action` asked for files that were gone, the whole install failed while the step still reported success, and the build died later on `glib-2.0 was not found` (v0.1.1, v0.1.1-rc.3 and v0.1.2-rc.1) or `libsoup-3.0 not found` (PR CI). The apt index is now refreshed first, with retries, and a check right after the install fails immediately with a clear message if glib, GTK, libsoup or WebKit is missing.

## [0.1.2-rc.1] — 2026-11-13

### Features

- **EmotiBit support**: connect an EmotiBit board over Bluetooth (`emotibit-ble` firmware) or WiFi (stock firmware). Heart rate, inter-beat intervals, SpO2 and skin temperature record as device vitals, accelerometer and gyroscope as motion, and battery as battery. A BLE board is found by its GATT service; add a WiFi board as `emotibit:<id or ip>`.
- **Electrodermal activity and other scalar sensor streams are recorded**: a new `_sensors` sidecar (CSV or Parquet) stores one `timestamp_s, channel, unit, value` row per sample, so EDA, the SCR metrics, thermopile, humidity, magnetometer and raw PPG share one file regardless of rate. Subscribers also receive a live `SensorSample` event. Other devices with a scalar stream and no dedicated event can use the same `DeviceEvent::Sensor`.
- **EDA analysis**: skin conductance is analysed as it is recorded. Every five seconds you get the tonic level (SCL), skin conductance responses per minute and their size, and arousal as a z-score against the session's own baseline. Artifacts (lost contact, impossible jumps) are rejected rather than counted. The results are stored beside the raw samples as `eda_*` channels.
- **Live EDA card**: the dashboard shows the skin-conductance trace with the derived metrics, for an EmotiBit or any device that reports an `eda` channel. It says when the baseline is still being learned and warns about poor skin contact.

### Bugfixes

- **Sidecar files were miscounted and left behind**: `_vitals` and `_fnirs` files were treated as sessions by history listing, loaded as EEG by the EEG-file filter, and not removed when a session was deleted. One shared list of sidecar suffixes now drives all three.

### Build

- **`npm run release -- --rc --skip-checks`** (and `npm run bump -- --skip-checks`): cut a release candidate without any local testing or compilation. `bump` skips its preflight (frontend checks, the i18n check, vitest, clippy and cargo test), and `npm run tag` pushes the tag with `--no-verify` so the pre-push hook does not re-run them either. The version and tag safety checks and the pre-commit hook still run, and CI is the first to see the commit.

- **Heavy integration tests are opt-in**: nine model-, GPU- and measurement-dependent test targets (`fft_*`, `qwen3_tts_e2e`, `tts_validate_e2e`, `asr_e2e`, `asr_funasr_nemotron_smoke`, `rlx_image_embed`, `rlx_semantic`) sit behind a per-crate `slow-tests` feature, so `cargo test --workspace` no longer links them. Most were `#[ignore]`d or skip themselves without cached models. `cargo test-slow` runs everything; the documented run commands and the two TTS scripts pass the feature.
- **Smaller dev builds**: dependency crates build with no debug info and DuckDB at `opt-level = 1`, `split-debuginfo = "off"` stops kache writing `.dSYM` bundles, the `skill` library is built as an `rlib` only, benchmark binaries sit behind a `bench-tools` feature, and seven crates link their fast integration tests into one `it` binary each. A full workspace test build is about 6 GB instead of over 49 GB.

### i18n

- **EDA card strings** in all nine languages.

## [0.1.1-rc.3] — 2026-11-03

### Build

- **Fixed the Linux release link.** `skill-daemon` and the Tauri app still asked the linker for `-lvulkan`, so dropping the Vulkan SDK made `mold` fail with `library not found: vulkan` and v0.1.1-rc.2 shipped without Linux packages. Neither binary uses a Vulkan symbol (rc.1's have no `vk*` imports and no `libvulkan` dependency), so both build scripts now drop the directive, along with the app's `sudo apt-get install libvulkan-dev` fallback.

- **`npm run release` now ships the current RC to stable.** It used to exit with an error unless given `--rc`. It checks that the RC is complete (clean tree, pushed and tagged bump commit, mergeable PR, every release workflow green, every platform in `latest.json`), asks you to type the version, rebase-merges the release PR and waits for `promote.yml`. `--dry-run` runs only the checks, and `--rc` is unchanged.

## [0.1.1-rc.2] — 2026-11-03

### Build

- **Linux builds no longer install the Vulkan SDK.** CI, the release setup action and `npm run tauri` added LunarG's apt repo and installed `vulkan-sdk` (or Ubuntu's `libvulkan-dev`) on every Linux build, but nothing compiles or links against it: the only Vulkan code is wgpu's `ash`, which loads the system `libvulkan1` at run time. LunarG publishes no repo for Ubuntu 26.04, so on `ubuntu-latest` the step 404'd and failed the Rust job on `main`. The step, `setup-vulkan-linux`, `install-vulkan-sdk.sh` and the `linux-vulkan-packages` input are gone; apt cache keys are bumped.

- **Removed lockfiles Dependabot flagged but Cargo never reads.** `patches/eegdino-0.2.0/Cargo.lock` and `patches/libduckdb-sys-1.20000.1/Cargo.lock` came with the vendored crates and pinned vulnerable rustls/zip versions; path dependencies resolve through the root `Cargo.lock`. The standalone `crates/skill-tts/e2e` workspace is gone too: it could no longer resolve (no rlx git patches) and duplicated the `kitten-e2e` binary already in `skill-tts`.

### Dependencies

- **keyring 3.6 → 4.2.** One `keyring = "4.2"` line replaces the three per-OS feature blocks: the default `v1` mode picks Keychain on macOS, Credential Manager on Windows (same `user.service` target names as 3.x) and Secret Service on Linux, now through pure-Rust zbus instead of libdbus. 3.x's Linux persistent mode also wrote to Secret Service, so saved secrets stay readable after the upgrade. This also unblocks Dependabot's grouped cargo update, which failed to resolve keyring 4's renamed features.
- **Dependabot ignores hf-hub 1.x.** 1.0 rewrites the API and drops the `ureq` feature, which broke the grouped update; rlx-models still uses 0.5, so both move together later.

## [0.1.1-rc.1] — 2026-11-03

### Bugfixes

- **A pairing code now works only once.** Registering a remote device over iroh used to accept any TOTP code that was still within its ±30 s window, so a code someone had seen or intercepted could be reused for about a minute. Each TOTP credential now remembers the time step of the last code it accepted and rejects that step or any earlier one with "otp already used; wait for the next code" (RFC 6238 §5.2). Pairing a second device, or re-registering one, with the same credential therefore waits for the next code, up to 30 s. See [SECURITY.md](SECURITY.md).
- **Guessing pairing codes is now throttled.** Devices that weren't registered yet could try codes without limit, and a 6-digit code can be guessed in minutes at that rate. After 5 wrong codes in a row, registration is refused for 60 s, doubling with each further wrong code up to an hour; a successful registration resets it.
- **The iroh pairing database is no longer readable by other accounts.** `iroh_auth.json` holds the TOTP secrets but was written with default permissions, typically readable by every local user. On macOS and Linux it is now owner-only (`0600`), existing files are tightened when the daemon opens them, and saves go through a temporary file so a crash can't truncate it.
- **Choosing "vulkan" as a device now means Vulkan.** The device setting treated `vulkan` as another name for wgpu, which on Windows runs on DX12, so asking for Vulkan quietly got DX12. It now asks for rlx's Vulkan backend, and where that isn't built in or present the usual fallback applies (CUDA, then wgpu, then CPU).
- **GPU work on Windows uses DX12 only** (with rlx `main` after 0.2.19). wgpu could pick a Vulkan adapter instead, running models on a second GPU API with different drivers and results. Set `WGPU_BACKEND=vulkan` to use Vulkan anyway.
- **Machines without a GPU run models on the CPU backend again** (with rlx `main` after 0.2.19). On a Windows PC, VM or remote session with no GPU, wgpu picked Microsoft's WARP software renderer (Mesa's llvmpipe on Linux) and skill counted it as a GPU, so models ran on an emulated GPU instead of rlx's native CPU backend. Software adapters are now skipped and the fallback reaches the CPU. `RLX_WGPU_ALLOW_SOFTWARE=1` keeps them.

- **Warp no longer hangs when the zsh or bash hook is installed** (#69). Session recording re-runs the shell on a fresh PTY, which hides Warp's shell-integration handshake, so Warp waited forever at startup. The hooks now recognise the terminal app they run in (Warp, JetBrains, VS Code, Zed, iTerm2, Apple Terminal, Ghostty, WezTerm, Hyper, tmux, kitty, Alacritty, Konsole, GNOME Terminal, or a lowercased `$TERM_PROGRAM`) and skip recording in any app listed in `NEUROSKILL_SKIP_TERMINALS` (space- or comma-separated). It defaults to `warp`; set it to an empty string to record everywhere, or add another app that misbehaves. `NEUROSKILL_SKIP_RECORDING=1` still skips a single shell. Takes effect when the hook is regenerated, which the daemon does on startup.
- **The model picked in Settings → LLM is the one that loads** (#92). Choosing a model only updated the in-memory config, so the previous model's path stayed in `settings.json`, and the LLM page also wrote its stale copy back on every toggle. When the new selection wasn't marked downloaded, Start quietly loaded the old model instead. The daemon now saves the new path when you pick or switch a model, and loads the configured path only when nothing is selected or it is the selected file; otherwise Start says the selected model isn't downloaded.

### Refactor

- **SvelteKit 3 migration.** SvelteKit 3 no longer reads `svelte.config.js`, so its settings (static adapter with the `index.html` fallback, Vite preprocessing) moved into the `sveltekit()` plugin in `vite.config.js`. It also removed the `$lib` import alias: the 907 `$lib/…` imports are now `#lib/…`, mapped in `package.json` `"imports"` (with a matching TypeScript `paths` entry, since TypeScript does not add file extensions to `"imports"` targets). `tsconfig.json` now extends `$app/tsconfig`, the error page reads `page` from `$app/state` instead of the removed `$app/stores`, and the search page updates its URL with a shallow `goto` instead of the deprecated `replaceState`.
- **Biome 2.6 configuration.** `biome.json` was migrated to the 2.6 schema (`"preset": "recommended"`). The new `useDomNodeTextContent` rule is off for the Playwright tests, where it misreads `locator.innerText()` as the DOM property and its fix would change what the tests assert.

### Build

- **kache compiler cache.** CI's Linux and Windows Rust jobs now cache compiled crates with [kache](https://github.com/kunobi-ninja/kache) (`kunobi-ninja/kache-action`, pinned by SHA). "Rust — clippy + test" and "Windows — cargo clippy" each write one store, and the LLM and LSL E2E jobs restore the Linux store read-only. `Swatinem/rust-cache` still caches the Cargo registry. Release jobs still run without a compiler cache. Locally, `npm run tauri dev/build`, the flamegraph script, `scripts/test-all.sh` and the pre-push hook now prefer kache over sccache. An exported `RUSTC_WRAPPER=sccache` used to override a machine-wide kache setup. Set `SKILL_NO_KACHE=1` to fall back to sccache.

- **The RPM and daemon-upgrade container checks run again.** `Dockerfile.rpm-verify` and `Dockerfile.upgrade-test` were deleted in an unrelated commit, so `npm run verify:rpm` and `scripts/test-upgrade-linux-docker.sh` stopped at building their image. Both are restored, and `verify:rpm --synthetic` passes all 24 checks again.
- **`compile-changelog.js` rejects anything that isn't a version.** Any argument counted as the release version, so a typo or `--help` moved every unreleased fragment into a bogus release file. It now requires a version such as `0.1.1` or `0.2.0-rc.1` and a `YYYY-MM-DD` date before touching anything, and `--help` prints usage. `bump.js` gets the same check.
- **Build-cache setup prefers kache.** `npm run setup:build-cache` (and its Windows counterpart) offers kache first and sccache only as a fallback, and reports which one the build will use. `npm run setup` no longer suggests sccache when kache is installed. The build scripts already preferred kache; the setup scripts still offered only sccache.
- **CI reads the Node version from `.nvmrc`**, so it has one source instead of eleven `node-version: 22` lines.
- **Shell scripts are linted.** `npm run lint:sh` runs shellcheck on every tracked shell script and git hook, and a new CI job runs it with a pinned shellcheck 0.11. The existing warnings were fixed: unused variables, unquoted expansions, and a pre-commit step that broke on Rust file names containing spaces.
- **`npm run stop` matches the daemon by name**, and works on Windows. `pkill -f skill-daemon` matched whole command lines, so on Linux it also killed the shell npm ran it in. `npm run pull` now checks out the submodule commits the repo pins; `npm run pull:latest` keeps the old move-to-latest behaviour.
- `bundle-tts-weights.sh` finds rlx-models the way `ensure-rlx.sh` does (`RLX_MODELS_ROOT`, then `rlx-models.path`, then `../rlx-models`) instead of falling back to one machine's absolute path.
- **The app crate's tests compile on Linux and Windows.** `tempfile`, which 50 of the `skill` crate's tests use, was declared in the macOS-only dependency table, so `cargo test -p skill` failed to compile everywhere else. It is now a dev-dependency. The daemon-upgrade container image also gained `libopenblas-dev`, which the tests need to link.
- **Running the app's tests on Windows no longer overwrites your daemon token.** The `daemon_cmds` tests isolated themselves by setting `HOME`, `XDG_CONFIG_HOME` and `APPDATA`, but on Windows the config directory comes from the shell's known-folder API, which ignores `APPDATA`. So `cargo test -p skill` wrote `test-token` into the real `%APPDATA%\skill\daemon\auth.token`, after which the installed app got 401s from its own daemon. The tests now also set `SKILL_DAEMON_CONFIG_ROOT`, which every path helper honours. One mock server also left the request body unread, so Windows sometimes reset the connection before the client read the reply. All 93 of the crate's library tests now pass on Windows (verified twice, with the real token file left untouched) and all 107 on Linux.
- **`cargo update` works with rlx-models 0.2.20.** rlx-models now depends on `rlx-mcu`, a new rlx crate that isn't on crates.io, so `cargo update` failed with "no matching package named `rlx-mcu`". It is now patched to rlx's git `main` like the other rlx crates, and so is `rlx-optim`, which had been resolving from crates.io beside the git copies. Every rlx crate in the lock now comes from one source.
- **The vendored `libduckdb-sys` patch applies again.** It adds `-bundle` to the link of DuckDB's static-extension autoregister archive (the v0.1.0-rc.4 macOS link fix), but it was vendored as 1.20000.0, and once duckdb moved to 1.20000.1 Cargo stopped applying it. Without it, rustc repacks that archive in a temporary directory, and every `skill-daemon` link on macOS printed `warning: (arm64) deps/rustcXXXX/libduckdb_static_extension_autoregister.a(...) unable to open object file`. It is now vendored as 1.20000.1 with the same two-line change, and the warning is gone.
- **`patches/` holds only the four vendored crates still in use** (openbci, eegdino, gpu-allocator, oura-api), each still needed because crates.io has no fixed release. Deleted: the retired btleplug shim, which nothing has compiled since the BLE crates moved to webbluetooth (the `Cargo.toml` comment gives the `git checkout` to restore it), muda and phf_generator, whose patch entries were removed in May, and brainjepa and reve-rs, which are no longer dependencies.
- **Cross-compiled builds pick platform code by target, not by build machine.** Two build scripts used `#[cfg(target_os = …)]`, which describes the machine running the script. So a Windows build cross-compiled from a Mac tried to compile `skill-vision`'s macOS Objective-C OCR shim and failed, and the app's Windows manifest was skipped whenever the Windows binary wasn't built on Windows. Both now read `CARGO_CFG_TARGET_OS`, as `skill-calendar` already did. Native builds, including the CI release jobs, were unaffected.
- **`tsx` is a pinned dev dependency.** Nine npm scripts, including the settings-index step of every `npm run dev` and `npm run build`, called `npx tsx` without `tsx` being installed, so npx fetched whatever version was newest from the registry. They now run the locked version.
- **`npm run neuroskill` and the VS Code extension build use `npm ci`**, installing what their lockfiles pin instead of re-resolving versions.
- **Python and PowerShell scripts are linted too.** `npm run lint:py` runs ruff with the rules in `ruff.toml`, and `npm run lint:ps` runs PSScriptAnalyzer with `PSScriptAnalyzerSettings.psd1`; both run in the same CI job as shellcheck, and `scripts/test-all.sh lint` runs whichever linters are installed. The pre-push hook shellchecks the shell scripts a push changes. Fixes from the first run: unused imports (one of them a Unix-only module that would fail on Windows), three PowerShell scripts with non-ASCII text but no byte-order mark, which Windows PowerShell 5.1 misreads, and a `$Args` parameter that shadowed PowerShell's automatic variable.
- **Removed obsolete scripts:** the root `release.sh` (an old manual macOS release pipeline whose paths no longer resolve; releases go through `npm run release` and CI), `test_daemon_hooks.sh`, `scripts/fix-daemon-rpath.sh` (copied llama.cpp libraries the build no longer produces) and `scripts/extract-help-to-md.mjs` (a finished one-time migration).

- **Linux CI runs again.** GitHub's `ubuntu-latest` image moved to Ubuntu 26.04, and LunarG publishes its Vulkan SDK apt repository only for 24.04 and 22.04, so the "Rust — clippy + test", LLM E2E and coverage jobs failed at setup with `curl: (22) … 404` before compiling anything. Those three jobs now run on `ubuntu-24.04`, the image the Linux release build already uses. The Vulkan setup action now names the cause when LunarG has no list for the runner's Ubuntu release, instead of a bare curl error.

- **Windows builds no longer install the Vulkan SDK.** The app's build script downloaded LunarG's Vulkan SDK 1.3.280 and ran its installer silently whenever `C:\VulkanSDK` was missing, and `npm run tauri` and the local Windows release script (`release-windows.ps1`) ran `install-vulkan-sdk.ps1` on every build. Nothing needed it: GPU work on Windows goes through wgpu on DirectX 12, and the app makes no Vulkan calls of its own. All three installs and the script are gone; Linux, which does use Vulkan, is unchanged.

- **The Homebrew cask follows releases again** (#80). The workflow that bumps `Casks/neuroskill.rb` after a stable release opened a pull request, which GitHub Actions is not allowed to do in this repository, so it failed and the cask stayed at 0.0.129 after 0.1.0 shipped. It now commits the bump (version and the release asset's sha256 digest) straight to `main`, and the cask is updated to 0.1.0.
- **`npm run setup` installs CMake on macOS and uses `npm ci`** (#78). CMake is needed to build `sentencepiece-sys` and `highs-sys` but was only checked on Linux. Dependencies now install with `npm ci` when `package-lock.json` exists, the way CI installs them, instead of `npm install`, which re-resolves versions and can fail on peer ranges the lockfile already settled (#81).
- **Building the frontend needs Node.js 22.17 or newer**, up from 20. SvelteKit 3 requires 22.17 and Vitest 5 requires 22.12, so on Node 20 the dependencies install but the frontend does not build or test. `package.json` `engines`, CONTRIBUTING and the development guide now say 22.17, and `npm run setup` checks the version, which it used to print as fine whatever it was. When Node is missing or older, setup now offers to install the latest Node 22 LTS from nodejs.org into `~/.local` (checksum-verified against the release's `SHASUMS256.txt`, no sudo needed), links `node`, `npm` and `npx` into `~/.local/bin`, and prints the line to add to your shell profile if that directory is not on your `PATH`. A new `.nvmrc` pins Node 22 for nvm, fnm and similar version managers. CI already runs Node 22.

### Docs

- **The development guide lists the scripts you run by hand**, such as the WidgetKit build, the CLI end-to-end tests, the Windows test VM, icon generation and the TTS validation tools, and explains the kache setup.

- **The README's download links work** (#82). They pointed at unversioned file names under `releases/latest/download/` that no release has ever had, and promised a Linux AppImage that isn't built. They now link the latest release page and name the real files: the macOS `.dmg`, the Windows `-setup.exe`, and the Linux `.deb`, `.rpm` or portable `.tar.gz`.

### Dependencies

- **Dependency update** (#95): base64 0.23, rusqlite 0.41, dirs 7, sysinfo 0.39, rodio 0.23, sha2 0.11, rand 0.10, tower-http 0.7, tokio-tungstenite 0.29, tao 0.37, wry 0.57, totp-rs 6, hotpath 0.30, jsonschema 0.60, safetensors 0.7, fancy-regex 0.19, espeak-ng 0.2, cpal 0.18 and tokenizers 0.23. Code was updated for the breaking API changes in totp-rs, cpal, sha2, fancy-regex and safetensors; stored TOTP secrets still load unchanged.

- **Frontend dependency update** (#94): SvelteKit 3.1, adapter-static 4, Vitest 5, Biome 2.6, maplibre-gl 6, tailwind-variants 4, three 0.187, sharp 0.35, Playwright 1.64, svelte-check 4.7 and 18 smaller bumps.

## [0.1.0] — 2026-11-02

### Build

- Minor updates and improvements

## [0.1.0-rc.11] — 2026-11-01

### Bugfixes

- **Multi-step requests now get every step done.** With Qwen3.5 GGUFs, every tool result reached the model without the `<|im_start|>user` line that opens its turn, so the model read the result as part of its own reply. It then skipped later steps of a request ("check my brain state, then tell me the time" only checked the brain state) or echoed `Assistant:` lines into the answer. The cause was the chat-template renderer: the template opens a tool-result turn with `{% if loop.previtem and … %}`, and rlx-text's message objects always tested false there. rlx-text now turns on minijinja's `loop.previtem` support and makes its message objects list their keys, so they test true and can be iterated. The tool prompt also shows a two-part request answered with two tool calls. Measured with Qwen3.5-0.8B: 4 of 4 multi-part requests call every tool they need (rc.10: 1 of 4), and 6 of 6 unseen multi-part prompts. Questions that need no tool ("17 * 3", "define photosynthesis") still get a direct answer.
- **The TTS and speech-recognition self-checks work with the default voice.** `/v1/models/validate/tts` and `/v1/models/validate/asr` (used by the model test suites) failed with "unknown or disabled model 'kitten'" for the default KittenTTS engine: they asked the native engine catalog for it, and Kitten isn't in that catalog. They now synthesise on the Kitten worker that `say` uses, reusing the loaded model. The ASR check, which reads back the synthesised phrase with Whisper, now transcribes it exactly ("Neuroskill voice check. 1, 2, 3."). NeuTTS still can't be validated this way, and now says so instead of naming the wrong model.
- **Web searches no longer run with a placeholder for your city.** Asked for the weather "here", Qwen3.5-0.8B often searched for the literal text `weather <city>` from the tool prompt's example, before the location result was in, and then reported some other place's weather. `web_search` now refuses a query that still has an unfilled location slot (`<city>`, `<your location>`, …) and tells the model to call `location` first. Other bracketed terms (`<div>`) search as before.
- **Multi-part requests get every tool they need, even when the model forgets one.** The daemon now reads which tools a request calls for ("my calendar", "the time", "where am I", "my focus", "news about my city", …) using rlx-text's new `tool_plan`. It lists those calls in the prompt, and runs any the model skips alongside the ones it makes. A search that needs your city waits until the location is in, then the model is asked to make it with the real city. Measured with Qwen3.5-0.8B on 34 requests: 30 right, up from 26. "Check my calendar and tell me the time" now checks the calendar, "what's my focus level, and what day is it?" now gets the day, and "search for news about my city" searches San Jose's news, not the words "my city". Only tools that are switched on are planned. A phrase that's missing from the list just means no plan, as before.
- **Replies no longer show `[Calling tool: …]`.** The model sometimes copied the line the daemon writes into the chat history for each tool round as its reply. That line is now hidden from the answer, and treated as a call the model has to re-send in the proper format.
- **Fewer wrong tool calls on tricky wording.** The planner now skips a tool when the request rules it out: "don't check my calendar", "without looking at my calendar", "I'm in Paris, what's the weather here?" (searches Paris, not your location), "the time difference between London and Tokyo". It also catches indirect asks: "am I free at 3pm?", "my next meeting", "am I stressed?", "my heart rate", "where are we?", and a bare "what's the weather?" (meaning here). Arithmetic and questions like "who painted the Mona Lisa?" no longer trigger a web search or a location lookup, unless you ask for a search. Translations still search: without a search the model got "good morning" wrong in Spanish.
- **A model stuck on tool calls now answers in prose.** When the model kept repeating calls that had already run, or returned nothing after a result, the chat showed the raw JSON of the last tool result. The daemon now asks for one last answer with no tools available, given the question and the results so far. The raw result is shown only if that fails too.

## [0.1.0-rc.10] — 2026-10-31

### Bugfixes

- **Settings → EXG no longer offers an FFT backend that gives wrong answers.** The FFT-backend list showed every backend that is built in and present, so it offered the Neural Engine (`ane`), whose float16 FFT is off by about 1% of the signal amplitude and is refused when picked. The daemon now runs the correctness check on every backend once at startup, in the background, and remembers each result. The list leaves out backends that failed. Picking one directly is still refused, with the reason.
- **The `date` tool no longer makes the model call local time "UTC".** Its result put `iso_utc` next to a `timezone.name` that was only the UTC offset again (chrono can't name the local zone), so Qwen3.5-0.8B answered "…in the UTC timezone" for a local time. The result now includes a readable `local_time`, the real zone name (e.g. `America/New_York`, from the OS) and a one-line note on which time to report. The model now answers "15:31:48 on Saturday, October 31, 2026, in America/New_York (Eastern Time)".

### Build

- **`cargo deny check` passes with no warnings.**
  - It failed outright because the `skill-accel` crate (new in 0.1.0-rc.9) had no GPL-3.0-only license exception in `deny.toml`.
  - Removed two quick-xml advisory ignores (RUSTSEC-2026-0194/0195) that no longer match anything: only fixed quick-xml 0.41/0.42 remain. Removed from `.cargo/audit.toml` too, keeping the two ignore lists in sync.
  - Allowed the bids-rs git source used by BIDS export.
  - `mw75`'s deprecated `GPL-3.0` license ID is now clarified to `GPL-3.0-only`, so its exception no longer needs the deprecated alias.

- **The LLM-catalog sync script now records real file sizes.** It asked Hugging Face for each repo's file list without `blobs=true`, which leaves sizes out, so every added entry silently copied an existing entry's size (a 0.59 GB projector was listed at 3.8 GB). It now fetches sizes. It also names quantized projectors by their quant (`Q8_0`, not `MMPROJ`), and no longer marks a new Q4_K_M or BF16 projector "recommended" in a family that already has a curated pick (LFM2.5-VL would have shown two recommended models).
- **Every release now publishes its LLM catalog.** A new workflow (`release-catalog.yml`) runs on each release tag and attaches `llm_catalog.json` + `llm_catalog.json.sha256` to the release. It also mirrors them to `rc-latest`, the same way as `latest.json`. Stable: `releases/latest/download/llm_catalog.json`; RC channel: `releases/download/rc-latest/llm_catalog.json`. It needs no build, so it publishes in about a minute and survives a failed platform build. The catalog is validated first (`node scripts/ci.mjs publish-llm-catalog`), and the CI self-test in pre-push runs the same validation: every model has a known family and a size, the default model exists and isn't a vision projector, no duplicates.
- **The published catalog says what it is compatible with.** A `compatibility` block comes first: `schema` (catalog layout, now 1), `min_app_version` (oldest app that reads this layout: 0.0.131-rc.10), `bundled_in` (the release version, tag, commit and platforms it shipped in) and `runtime.rlx` (the rlx revision those models were validated against). Everything after it is byte-for-byte the catalog compiled into the app, which ignores the extra block.

### LLM

- **LLM catalog: 41 new quantizations of catalogued models.** Synced from Hugging Face. Nothing was removed and the default model (Qwen3.5-0.8B Q4_K_M) is unchanged. New entries:
  - Qwen3-0.6B: unsloth BF16 and UD Q2–Q8 K_XL quants.
  - LFM2.5-VL-1.6B: Q4_K_M, Q5_K_M and Q6_K.
  - LFM2.5-1.2B-Instruct: QAD Q4_0.
  - Bonsai-27B and Ternary-Bonsai-27B: dspark Q4_1, F16, dspark BF16 and Ternary PQ2_0 / Q2_g64, plus BF16 and Q8_0 vision projectors.
- Hugging Face download counts refreshed (140 repos).

## [0.1.0-rc.9] — 2026-10-30

### Features

- **EEG FFT `auto` now picks the backend per call by batch size.** Small batches use the fastest CPU backend (Accelerate on macOS, rustfft elsewhere). When `auto` is selected, a background thread times every usable GPU backend that passed the correctness check against it, from 32 × 256 up to 512 × 4096 samples. Batches from the size where a GPU is at least 1.25× faster, at that size and every larger one, then run on that GPU. Calibration never blocks the EEG pipeline: everything stays on the CPU while it runs or when no GPU wins. If the GPU fails on a batch, the batch is redone on CPU and the GPU is dropped. `GET /v1/settings/eeg-fft-backend` reports the result under `auto` (`calibrating`, `gpu`, `gpu_min_samples`).
  - On an M-series Mac no GPU wins at any measured size (Accelerate 0.03–1.6 ms against Metal 0.2–6 ms), so `auto` keeps everything on Accelerate.
  - The Neural Engine FFT (`ane`) fails the correctness check with current rlx: it computes in float16, which is off by about 1% of the signal amplitude. It is refused rather than used.

- **wgpu on macOS, and every model falls back instead of failing: Metal → wgpu → CPU.** wgpu is now built into the macOS app as a second GPU backend (daemon +8 MB). LLM chat, TTS (Kitten and the engine framework), speech recognition, text embeddings, screenshot image embeddings, OCR, EEG encoders and UMAP all load through one shared policy (new `skill-accel` crate). They start on the chosen device (or the best available), and if a model fails to load there — or panics — they move on to the next device and log why. Linux and Windows use CUDA → wgpu → CPU.
  - **Failures while running are also handled.** Text embeddings split a batch that is too large for the device and remember the limit (wgpu refuses work buffers over 4 GiB). If a single text still fails, they move to the next device. The LLM moves to the next device and retries the request once when generation fails (e.g. a long prompt needing a 16 GiB buffer on wgpu).
  - Kitten TTS used to turn a CPU request into Metal; now CPU means CPU, so the last step of the chain works.
  - Device settings that can't run here (e.g. CUDA on a Mac) move down the chain instead of turning a feature off. Text embeddings used to stay off in that case.
  - Checked end to end with the device-health suite, including chat (33/33 each): normal on Metal, with Metal forced to fail (everything on wgpu, including correct LLM answers), and with Metal and wgpu forced to fail (everything on CPU). The forcing switch is `SKILL_ACCEL_SIMULATE_FAIL=metal,gpu`, for diagnostics.

### Bugfixes

- **Turning on location in Settings no longer hangs, and location lookups no longer take 15 s.** The CoreLocation bridge sent its work to the main thread's dispatch queue, which the daemon never services (its main thread runs the async runtime). Checking permission waited forever, so the Settings toggle never returned. Every lookup waited out its full 10 s + 5 s timeout before falling back to IP geolocation. The bridge now does all CoreLocation work on the calling thread and runs that thread's run loop. Lookups take 0.1 s instead of 15 s, and the toggle returns at once.
- **Small models no longer call tools for general-knowledge questions.** The tool instructions only showed examples that call a tool, so Qwen3.5-0.8B answered "What is the capital of France?" by calling `location` and replied with the user's own city ("San Jose"). The instructions now also show questions answered directly and say that `location` is only about where the user is. Query mode still answers only from tool results.

- **Opening Settings → EXG no longer crashes the daemon (0.1.0-rc.8).** The new FFT-backend picker asked rlx for every available device. For MLX, rlx checks by running a kernel, and the app bundle doesn't include MLX's Metal library, so MLX trapped in C++ and took the daemon down (`EXC_BREAKPOINT` in `mlx::core::metal::Device`; it can't be caught). The picker now asks each device individually and never offers MLX for EEG FFTs. MLX was also the slowest FFT backend measured.
- **MLX is removed from the macOS app; everything runs on Metal.** The app never shipped MLX's 147 MB Metal kernel library, so MLX could not run in any released build, and checking whether it could run crashed the daemon. Everything MLX was offered for (EEG encoders, text embeddings, speech recognition, LLMs including MLX-format model packs, EEG FFTs) already runs on rlx's Metal backend.
  - The daemon drops MLX from its macOS build: 16 MB smaller (228 → 212 MB).
  - A saved `mlx` choice (EXG inference device, text-embeddings device) now runs on Metal.
  - The MLX choices are removed from Settings → EXG and Settings → Embeddings.
  - MLX-format model files (mlx-community) are still supported; rlx loads them on Metal.
- The EXG inference device **GPU** used to fall back to CPU on a Mac (wgpu isn't built for macOS). It now uses Metal. The **Auto** description wrongly said "MLX on Apple Silicon"; it now says Metal, in all languages.
- The macOS daemon now links clang's runtime library itself. rlx-coreml needs it for its `@available` checks, and it used to arrive only through MLX.

## [0.1.0-rc.8] — 2026-10-29

### Features

- **Choose where EEG FFTs run.** New setting `eeg_fft_backend`, in Settings → EXG → Signal Processing → *FFT backend*, also at `GET`/`POST /v1/settings/eeg-fft-backend`. It applies live and at daemon start. The picker lists only the backends this machine has, shows which one is running, and explains a refusal. The pipeline summary now shows the active FFT backend instead of a fixed "GPU · ~125 ms". Translated into all 10 languages.
  Options:
  - `auto` (default) is Apple Accelerate (vDSP) on macOS and rustfft elsewhere.
  - `cpu` is rustfft; `accelerate` is Apple vDSP.
  - Any rlx device this build has: `metal`, `mlx`, `ane`/`coreml`, `cuda`, `rocm`, `xdna`, `gpu`, `vulkan`, `rlx-cpu`, ….
  - A backend is only used after a parity check against rustfft. One that's missing, panics, or disagrees is refused with a reason, and the current backend stays.
  - If a chosen backend later fails, FFTs fall back to CPU instead of failing the session.
  - Measured for 32 channels × 1024 samples: Accelerate ~70 µs, rustfft ~120 µs, rlx-cpu ~350 µs, ANE ~0.6–0.8 ms, Metal 0.4–3 ms, MLX 0.7–7 ms (`skill-eeg/tests/fft_backends.rs`).
  - `blas` is refused with a pointer to `accelerate`, because BLAS has no FFT routine.

### Bugfixes

- **Sessions no longer stall while another model is using the GPU.** The EEG filter and band analysis ran their FFTs on Metal through rlx's single shared Metal queue, so every FFT waited behind whatever else was queued. A session started during the text-to-speech warm-up after launch got one batch of samples, then nothing for 10–20 s, with a false "No EEG data has arrived" critical alert. An LLM reply or embedding batch slowed it the same way. The live DSP now runs its FFTs on the CPU by default. A separate Metal queue per graph was tried in rlx and does not help: the GPU finishes the running job first whichever queue the next one is on.
- The CPU FFT (rustfft) built a new planner on every call. Plans are now cached per thread: 480 µs → 120 µs for 32 channels × 1024 samples.
- **The daemon's background service is reinstalled after an upgrade again.** The app called `/service/install`, `/service/uninstall` and `/service/status` without the daemon's auth token, so they all answered 401: every upgrade logged `service reinstall_failed: http status: 401` and left the service `not_installed` (nothing restarted the daemon at login or after a crash), and the background-service setting could not read or change it. The token is now sent, and the tests require it.
- Eight `history.ts` locale files were reformatted to pass CI's Biome format check.

## [0.1.0-rc.7] — 2026-10-28

### Features

- **Device problems are always reported, and nothing stops because of them.** A device-health check (`skill-daemon-common::device_health`, every second) looks for a low or critical battery, electrodes with no signal or poor contact, electrodes that keep cutting out, electrodes faulty for minutes (normal on large caps), most electrodes failing together (points at the reference / ground), data that stopped arriving and device errors. Each problem comes with what to do about it, specific to the electrode and device (Muse ear vs forehead sensors, gel caps, reference electrode). It is served at `GET /v1/device/health`, pushed as a `DeviceHealth` event when it changes, and raised as a toast per new problem (not repeated within 10 minutes).
- **Chat answers the question and tells you about the device.** While the connected device has problems, the assistant gets them as context (answer fully, note if the EEG reading is less reliable), and every reply ends with a device notice: full advice the first time, a one-line reminder while the problems are unchanged. The `status` tool includes the same problems.
- **Bad electrodes no longer distort brain-state metrics or embeddings.** Electrodes reading no signal / poor contact are left out of every averaged metric (meditation, focus, drowsiness, ratios, spectral and complexity measures) while at least one good one remains, and ZUNA embeddings encode only usable electrodes (judged on each epoch, so live and re-embedded data agree). They are still recorded and still shown per channel (`excluded_channels` in the band snapshot).
- **The virtual EEG source can simulate the real world.** Brain states (`relaxed`, `focused`, `drowsy`, `sleep`, `cycle`), `artifacts` (blinks, jaw clenches), per-electrode faults (`flat`, `noisy`, `railed`, `line_noise`, `drift`, `intermittent`, `hum`, `emg`) by label or index, a draining battery, and up to 64 channels with 10-10 labels — all changeable mid-session via `POST /v1/lsl/virtual-source/config`. `npm run test:device-health` walks one session through every case (34 checks, optionally with chat; fetches the EEG encoder weights if missing).

### Bugfixes

- **The EEG Model settings page reports embedding status again.** `/v1/models/status` always said the encoder was not loaded and showed 0 embeddings today, even while a session was writing embeddings: nothing in the daemon updated those fields. The embed worker now keeps `encoder_loaded`, `embed_worker_active`, `encoder_describe`, `embeddings_today`, the last/average embed time, today's database paths and `latest_metrics` (the most recent epoch's band metrics, including metrics-only epochs) current, and clears the live flags when the session ends. A worker still finishing its queue after a newer session has started can't overwrite the new session's status.

- **Brain-state metrics are computed from filtered signal only.** On every sample where the notch/band-pass filter had no output yet — almost every sample with the default filter — the pipeline fed the raw sample to the band analyser, and the filtered copy of the same data followed a hop later. Mains hum and muscle noise reached every metric: a worn Muse read "high gamma dominant, SNR −5 dB". Regression test: 30 µV alpha under 100 µV of 60 Hz hum now reads as alpha.
- **Electrode quality catches noise at a normal amplitude.** Quality was amplitude-only, so a loose or off-skin sensor read "good" whenever its noise was a normal size. Mains is now notched out of the quality signal and the effective frequency of the rest (4-second median) is checked: noise-dominated (≥ 45 Hz) → poor, noisy (≥ 35 Hz) or ≥ 75 % mains hum → fair. Thresholds come from real Muse S recordings; replayed through the new code, a loose-ear-sensor session goes from "good" everywhere to mostly fair, a headset on the desk stays poor, and a worn session stays mostly good. Mostly-fair electrodes get a "contact could be better" hint and stay in the analysis.
- Embedding epochs reported the device's native sample rate for data already resampled to 256 Hz, so encoders were told the wrong rate on 250/500 Hz devices.
- **Devices with more than 32 channels no longer crash the session.** `EegFilter::drain` indexed a fixed 32-slot array without a bounds check, so a 64-electrode cap panicked on its first samples. Brain-state analysis still reads the first 32 channels; the device notice says so.
- Signal quality was published as `nosignal` while the monitor, the UI electrode map and the chat tool expected `no_signal`, so dead electrodes were never counted as bad.
- Spectral-edge, spectral-centroid and the time-domain complexity metrics averaged all 32 analyser slots, including channels the device doesn't have, into a 4-channel device's values.

### Refactor

- Embed-worker status reporting lives in `skill-daemon/src/embed/status.rs` (`StatusReporter`). The `EpochMetrics` → `LatestEpochMetrics` mapping is `EpochMetrics::to_latest` in `skill-exg`, which destructures every field, so a metric added later can't silently go missing from the status.

### LLM

- **The chat assistant can read your EEG status again.** Its `skill` tool (device, battery, signal quality, scores, embeddings) always answered "tool disabled in settings": the tool's port is runtime-only, and since the daemon took over the LLM nothing set it. Both LLM start paths and the settings hot-patch now point the tool at the daemon, and the tool sends the daemon's bearer token, which the command endpoint now requires. The token is shared by handle, so refreshing the default token reaches a running LLM, and it never appears in `Debug` output or saved settings.
- The `status` result the tool formats now carries what the formatter reads: `connected` / `streaming`, today's embedding count, whether the encoder is loaded, recording days and per-channel signal quality. Before, a streaming headset came out as "connected (not connected)" with no battery line.
- `/v1/llm/server/status` reports the context the model was actually compiled for (`n_ctx: 8192` for the default model) instead of the requested `ctx_size` (16384 from the auto ladder). A prompt that doesn't fit now says how long it is and what the limit is, and only suggests raising "Context size" when that can help. The hint texts no longer contain runs of spaces.
- **EEG questions no longer come back as an empty reply.** The default Qwen3.5-0.8B often drops the last `}` of a nested tool call (`[TOOL_CALL]{"name":"skill","arguments":{"command":"status","args":{"k":5}}[/TOOL_CALL]`). The parser rejected it, the model re-emitted the same call twice, and the chat ended blank; 3 of 4 EEG questions did this. A `[TOOL_CALL]` block that ends on a closing bracket but is short of closers is now completed and parsed (the end tag bounds it; a value cut off mid-way is still rejected). If a call still can't be parsed after the retries, the user gets a short "couldn't form a valid tool call" reply instead of nothing, and the log shows the offending fragment.

### Dependencies

- Tailwind CSS 4.2 → 4.3.3 (`tailwindcss`, `@tailwindcss/vite`). Older `@tailwindcss/node` called `module.register()`, which Node 26 deprecates (DEP0205), so `npm run check` and every Vite build printed a deprecation warning; 4.3.3 uses `module.registerHooks()`.

## [0.1.0-rc.6] — 2026-10-27

### Refactor

- updated rlx

## [0.1.0-rc.5] — 2026-10-27

### Build

- **The macOS release builds again.** 0.1.0-rc.4 failed to link `skill-daemon` on macOS with `ld: 64-bit mach-o member … not 8-byte aligned in libduckdb_static_extension_autoregister.a`. `libduckdb-sys` 1.20000 links that archive `+whole-archive`; rustc repacks it into the rlib, and Apple's linker rejects the repacked copy. A vendored `patches/libduckdb-sys-1.20000.0` adds `-bundle` to that one link line so the archive is used as built. The release setup no longer forces GNU `ar` (`gar`) on macOS, and `.envrc` drops it too, because GNU `ar` produces the same misaligned member. Verified with the exact CI command (`cargo build -p skill-daemon --features apple --release --locked --target aarch64-apple-darwin`).
- `scripts/bump.js` no longer crashes with `bullets is not defined` when it falls back to building release notes from commit subjects.

### Dependencies

- **zstd security advisories fixed** (RUSTSEC-2026-0391, RUSTSEC-2026-0398, RUSTSEC-2026-0403): every copy of `zstd` is now 0.14.3 with `zstd-safe` 8.2.0. That meant `parquet` and Arrow 58 → 60, `zstd` 0.14 in `skill-daemon` and `skill-iroh`, `rlsl` and `rlsl-iroh` 0.0.6, and rlx reading `.npz` files with `zip` 9 instead of `npyz`'s bundled `zip` 0.6. `cargo deny` and `cargo audit` are green.
- `deny.toml` allows `exg` (GPL-3.0-only), which `zuna-rs` 0.2.2 now depends on.

## [0.1.0-rc.4] — 2026-10-26

### Features

- **Export recordings as a BIDS-EEG dataset, over any time range.** History has an **Export BIDS** button on each day and on each session. It opens a dialog with a from/to range (presets: this session, this day, last 7 days, everything), subject and task labels, mains frequency, and toggles for labels, PPG and IMU. A live preview shows how many recordings and how much time the range covers before anything is written. Every recording that overlaps the range is clipped to it and becomes one BIDS run under `ses-<local day>`: BrainVision EEG (float32 µV), `_eeg.json`, `_channels.tsv`, and `_events.tsv` with your labels plus any signal gaps. PPG goes to `_physio.tsv.gz`, IMU to `motion/` (`tracksys-imu`), each session gets a `scans.tsv` with acquisition times, and the dataset gets `dataset_description.json`, `participants.tsv` and a README. The result is checked with bids-validate and the summary reports any issues. Output goes to `~/.skill/exports/bids/…` unless you choose a folder, and an existing non-empty folder is refused rather than overwritten.
- **Daemon:** `POST /v1/history/export/bids` (runs one export at a time and streams `bids-export-progress` events) and `POST /v1/history/export/bids/preview`. The logic lives in the new `skill-bids` crate, built on bids-rs (`bids-core`, `bids-io`, `bids-eeg`, `bids-validate`).
- **Bluetooth drops are kept, not hidden.** The EEG file is continuous, so a gap longer than 0.5 s is cut out and recorded as a `gap` event (value = seconds missing), and `RecordingType` becomes `discontinuous`. Labels after a gap are shifted onto file time to match.
- **Checked against independent tools:** MNE-BIDS reads the export with the right channels, sampling rate, measurement date and µV values (identical to the source CSV at float32 precision).

### Bugfixes

- **Auto-labels from VS Code, browser and terminal events were not being saved on most installs.** The inserts named `wall_start`/`wall_end`. On label databases created by `LabelStore`, where `label_start` is `NOT NULL` without a default, every insert failed silently (`.ok()`). The labels table now carries both column pairs with defaults, and the auto-label paths and the `label` CLI command write through the label store. The `label` e2e check no longer needs its "stale labels.sqlite" skip.
- Deleting a chat session now also deletes its tool calls. SQLite never enforced the `ON DELETE CASCADE` they relied on, because foreign keys were never enabled.

- **Inference now uses the GPU whenever there is one, unless the settings name a different backend.** 0.1.0-rc.3 shipped running the default model on **CPU** on Apple Silicon: `inference_device` read `"gpu"` and `llm.rlx_device` read `"metal"`, yet the daemon logged `[rlx] Qwen35 load device=Cpu`. The culprit was `llm.n_gpu_layers`, which is llama.cpp's *per-layer offload count* — RLX has no per-layer offload, it picks one device for the whole graph, so the only thing a layer count could ever do on that path was veto the device, and a stale `0` did exactly that. It no longer participates in RLX device selection; where inference runs is decided by the device setting alone. Measured on the shipped rc.3 binary, same prompt, same build: **21.0 s on CPU → 11.8 s on Metal**.
- **The CPU/GPU switch now speaks to both runtimes.** It used to express "run on CPU" only by zeroing `n_gpu_layers`, which is meaningless to RLX — so with the veto gone it would have stopped working there. It now also sets `llm.rlx_device`, saving the previous value in `llm_rlx_device_saved` the way `llm_gpu_layers_saved` has always worked, so a trip through CPU and back does not silently downgrade someone who had chosen `mlx` or `cuda`. A profile with nothing saved restores the per-platform default rather than an empty string, via the now-public `default_rlx_device_tag()` — one definition, not a second copy of the rule.
- **The notarization ticket is stapled to the `.app`, not only to the DMG.** `stapler validate` on the app *inside* the shipped rc.3 image reported "does not have a ticket stapled to it", because the app was stapled after `appdmg` had already copied it in. Gatekeeper still admitted it by looking the notarization up online — I verified the copied-out, quarantined app is `accepted` — so this only bit a first launch on a machine with no network. The script now notarizes and staples the `.app` before building the image and the DMG after, two submissions, one per artifact, each `stapler validate`d.
- **`skill-daemon --version` prints a version instead of starting a daemon.** It ignored the flag and booted the whole server — API listener, device scanner, file watchers and all — which is a surprising thing for a version check to do, and the obvious thing a release check or a support request reaches for. `--help` is new too, documenting `--uninstall`, `--iroh-logs`, the `tty` subcommand and the two environment variables that matter.

### Refactor

- **All local stores now use DuckDB instead of SQLite.** That covers labels, activity, screenshots, chat history, health, hooks audit log, validation (KSS/TLX/PVT), calibration profiles and the per-day EEG embedding stores. Files are now `*.duckdb`: `labels.duckdb`, `activity.duckdb`, `screenshots.duckdb`, `chats/chat_history.duckdb`, `health.duckdb`, `hooks.duckdb`, `validation.duckdb`, `calibrations.duckdb` and `YYYYMMDD/eeg.duckdb`.
- **Upgrading imports your data once and keeps the originals.** On first open, each store copies its old `.sqlite` file (or `calibrations.db`) into the new database. SQLite's loosely typed values are coerced to the declared column types, row counts are verified, the import is recorded, and only then is the old file renamed to `.sqlite.bak`. Nothing is deleted. A failed import rolls back, leaves the SQLite file in place and is retried next start. The importer reads SQLite through `rusqlite`, so it works offline; DuckDB extension autoloading is off.
- **New `skill-db` crate.** DuckDB locks a file per *instance*, so a second open of the same file fails even inside one process. `skill-db` therefore keeps one instance per file and hands out leased connections. Idle per-day instances beyond the 8 most recent are closed, while instances with live connections are never dropped, so a later open can't start a second instance on a locked file. Each instance is capped at 2 threads and 256 MB of buffer pool. The crate also owns the one-time importer and sequence re-seeding.
- **`skill_data::eeg_store`** is now the only way to open a day's EEG store: schema, import, the `unix_ms` backfill, and `metric()` for typed reads from `metrics_json`. All readers use it: history, search, label index, UMAP, analysis, reembed, BIDS export.
- Conversation and terminal-output search (previously SQLite FTS5) now matches when every query term appears (case-insensitive), newest first. FTS5 ranked by BM25. All `LIKE` searches are `ILIKE` to keep SQLite's case-insensitive matching.
- Queries that relied on SQLite picking a "bare" column from the `MAX()` row now say so explicitly with `arg_max(col, time)` (latest project/language for a file, latest category for a domain or binary).
- `scripts/verify_sqlite.sh` is replaced by `scripts/verify_day_store.sh` (DuckDB CLI). `scripts/health.mjs` counts `.duckdb` day stores.
- DuckDB allows one writing process per file: quit the app before opening a `.duckdb` file with another tool.

- **The Headache index is gone.** It is no longer computed (`BandSnapshot.headache_index`), shown on the dashboard's EEG indices card, returned by search neighbour metrics, or used by the `physical` hook gate. That gate now fires on drowsiness ≥ 55, migraine index ≥ 45, or out-of-range heart rate. The Migraine index is unchanged and keeps its citation (Bjørk et al. 2009). The dashboard label and tooltip strings are removed from all nine locales, the metric reference now names only the migraine index, and METRICS.md §11 is now "Migraine EEG Correlate". Skill protocols that keyed on `headache_index` now trigger on `migraine_index`, `bar` or `stillness`, or on the user saying they have a headache.
- Older rows keep `headache_index` inside their stored metrics JSON. Nothing reads it any more.

### Build

- **bids-rs comes from GitHub `main`** (0.0.4: DuckDB layout index, the BIDS-EEG writer, the headerless physio fix).
- `deny.toml` gains GPL-3.0-or-later exceptions for the nine bids-rs crates, and GPL-3.0-only for `skill-bids`. `cargo deny` and `cargo audit` are green.

### UI

- **The "GPU layers" control is hidden on the RLX runtime, where it does nothing.** It is a llama.cpp setting, and offering it alongside an RLX engine was worse than useless: picking "CPU" wrote the `n_gpu_layers: 0` that pinned the engine to CPU while every device setting still said Metal. That is reachable in one click and nothing ever put it back, which is how a developer machine ended up running the default model at half speed without noticing.

### Docs

- **Help → FAQ, in all nine languages:** a new "How do I export my recordings as BIDS?" entry, and "Why did my data files change from .sqlite to .duckdb?", which covers the one-time import, the `.sqlite.bak` backups, and quitting the app before opening a database with another tool. All other help text now says DuckDB/`.duckdb` instead of SQLite/`.sqlite`.

### Dependencies

- **`bbtree` replaces std's `BTreeMap` / `BTreeSet` at all 11 of our call sites.** `bbtree::unsync::BBTreeMap` and `BBTreeSet` are drop-in — same methods, same `Index`, `FromIterator` and `IntoIterator` impls — so the swap is mechanical and reversible: the distinct-set and shared-prefix sets in the retrieval eval, the device-name set in `/search/devices`, the day sets in the history cache and local-day listing, and the four safetensors / pickle metadata maps in the NeuTTS downloader. It is formally verified with Verus and carries miri, sanitizer, fuzzing and deterministic-simulation CI, and upstream measures 5× over std single-threaded with 30% lower memory.
- **Be clear-eyed about where the win lands, though: nowhere measurable yet.** Every one of those 11 sites is a cold, one-shot path — dedup sets built once per request or per eval run, and metadata maps built once per model download. None is in a hot loop, so this is a correctness-neutral swap that puts the faster structure in place rather than a speedup anyone will notice. The concurrent `BBTreeMap`, which is where the concurrency numbers live, is not used: our shared state is `Mutex<HashMap<…>>`, and unordered → ordered is a semantics change, not a drop-in.
- **It is not dependency-free, despite the README's claim.** The published crate requires `vstd` pinned exactly to `=0.0.0-2026-08-30-0159` — Verus's standard library, for the proofs it ships with — which brings `verus_builtin`, `verus_builtin_macros`, `verus_state_machines_macros`, `verus_syn`, `verus_prettyplease` and `convert_case`. Eight packages in total, all MIT or `MIT OR Apache-2.0`, so `cargo deny` and `cargo audit` both stay green. The `=` pins are the thing to watch: nothing else in the graph may ever want a different `vstd`, and these are dated `0.0.0` prereleases rather than semver releases. The rationale is recorded next to the dependency in the workspace root.

## Earlier releases

The 167 releases before this point are kept in full under [`changes/releases/`](changes/releases/), one file each.

- [0.1.0-rc.3](changes/releases/0.1.0-rc.3.md)
- [0.1.0-rc.2](changes/releases/0.1.0-rc.2.md)
- [0.1.0-rc.1](changes/releases/0.1.0-rc.1.md)
- [0.0.131-rc.35](changes/releases/0.0.131-rc.35.md)
- [0.0.131-rc.34](changes/releases/0.0.131-rc.34.md)
- [0.0.131-rc.33](changes/releases/0.0.131-rc.33.md)
- [0.0.131-rc.32](changes/releases/0.0.131-rc.32.md)
- [0.0.131-rc.31](changes/releases/0.0.131-rc.31.md)
- [0.0.131-rc.30](changes/releases/0.0.131-rc.30.md)
- [0.0.131-rc.29](changes/releases/0.0.131-rc.29.md)
- [0.0.131-rc.28](changes/releases/0.0.131-rc.28.md)
- [0.0.131-rc.27](changes/releases/0.0.131-rc.27.md)
- [0.0.131-rc.26](changes/releases/0.0.131-rc.26.md)
- [0.0.131-rc.25](changes/releases/0.0.131-rc.25.md)
- [0.0.131-rc.24](changes/releases/0.0.131-rc.24.md)
- [0.0.131-rc.23](changes/releases/0.0.131-rc.23.md)
- [0.0.131-rc.22](changes/releases/0.0.131-rc.22.md)
- [0.0.131-rc.21](changes/releases/0.0.131-rc.21.md)
- [0.0.131-rc.20](changes/releases/0.0.131-rc.20.md)
- [0.0.131-rc.19](changes/releases/0.0.131-rc.19.md)
- [0.0.131-rc.18](changes/releases/0.0.131-rc.18.md)
- [0.0.131-rc.17](changes/releases/0.0.131-rc.17.md)
- [0.0.131-rc.16](changes/releases/0.0.131-rc.16.md)
- [0.0.131-rc.15](changes/releases/0.0.131-rc.15.md)
- [0.0.131-rc.14](changes/releases/0.0.131-rc.14.md)
- [0.0.131-rc.13](changes/releases/0.0.131-rc.13.md)
- [0.0.131-rc.12](changes/releases/0.0.131-rc.12.md)
- [0.0.131-rc.11](changes/releases/0.0.131-rc.11.md)
- [0.0.131-rc.10](changes/releases/0.0.131-rc.10.md)
- [0.0.131-rc.9](changes/releases/0.0.131-rc.9.md)
- [0.0.131-rc.8](changes/releases/0.0.131-rc.8.md)
- [0.0.131-rc.7](changes/releases/0.0.131-rc.7.md)
- [0.0.131-rc.6](changes/releases/0.0.131-rc.6.md)
- [0.0.131-rc.5](changes/releases/0.0.131-rc.5.md)
- [0.0.131-rc.4](changes/releases/0.0.131-rc.4.md)
- [0.0.131-rc.3](changes/releases/0.0.131-rc.3.md)
- [0.0.131-rc.2](changes/releases/0.0.131-rc.2.md)
- [0.0.130-rc.31](changes/releases/0.0.130-rc.31.md)
- [0.0.130-rc.30](changes/releases/0.0.130-rc.30.md)
- [0.0.130-rc.29](changes/releases/0.0.130-rc.29.md)
- [0.0.130-rc.28](changes/releases/0.0.130-rc.28.md)
- [0.0.130-rc.27](changes/releases/0.0.130-rc.27.md)
- [0.0.130-rc.26](changes/releases/0.0.130-rc.26.md)
- [0.0.130-rc.25](changes/releases/0.0.130-rc.25.md)
- [0.0.130-rc.24](changes/releases/0.0.130-rc.24.md)
- [0.0.130-rc.23](changes/releases/0.0.130-rc.23.md)
- [0.0.130-rc.22](changes/releases/0.0.130-rc.22.md)
- [0.0.130-rc.21](changes/releases/0.0.130-rc.21.md)
- [0.0.130-rc.20](changes/releases/0.0.130-rc.20.md)
- [0.0.130-rc.19](changes/releases/0.0.130-rc.19.md)
- [0.0.130-rc.18](changes/releases/0.0.130-rc.18.md)
- [0.0.130-rc.17](changes/releases/0.0.130-rc.17.md)
- [0.0.130-rc.16](changes/releases/0.0.130-rc.16.md)
- [0.0.130-rc.15](changes/releases/0.0.130-rc.15.md)
- [0.0.130-rc.14](changes/releases/0.0.130-rc.14.md)
- [0.0.130-rc.13](changes/releases/0.0.130-rc.13.md)
- [0.0.130-rc.12](changes/releases/0.0.130-rc.12.md)
- [0.0.130-rc.11](changes/releases/0.0.130-rc.11.md)
- [0.0.130-rc.10](changes/releases/0.0.130-rc.10.md)
- [0.0.130-rc.9](changes/releases/0.0.130-rc.9.md)
- [0.0.130-rc.8](changes/releases/0.0.130-rc.8.md)
- [0.0.130-rc.7](changes/releases/0.0.130-rc.7.md)
- [0.0.130-rc.6](changes/releases/0.0.130-rc.6.md)
- [0.0.130-rc.5](changes/releases/0.0.130-rc.5.md)
- [0.0.130-rc.4](changes/releases/0.0.130-rc.4.md)
- [0.0.130-rc.3](changes/releases/0.0.130-rc.3.md)
- [0.0.130-rc.2](changes/releases/0.0.130-rc.2.md)
- [0.0.130-rc.1](changes/releases/0.0.130-rc.1.md)
- [0.0.129](changes/releases/0.0.129.md)
- [0.0.128](changes/releases/0.0.128.md)
- [0.0.127](changes/releases/0.0.127.md)
- [0.0.126](changes/releases/0.0.126.md)
- [0.0.125](changes/releases/0.0.125.md)
- [0.0.124](changes/releases/0.0.124.md)
- [0.0.123](changes/releases/0.0.123.md)
- [0.0.122](changes/releases/0.0.122.md)
- [0.0.121](changes/releases/0.0.121.md)
- [0.0.120](changes/releases/0.0.120.md)
- [0.0.119](changes/releases/0.0.119.md)
- [0.0.118](changes/releases/0.0.118.md)
- [0.0.117](changes/releases/0.0.117.md)
- [0.0.116](changes/releases/0.0.116.md)
- [0.0.115](changes/releases/0.0.115.md)
- [0.0.114](changes/releases/0.0.114.md)
- [0.0.113](changes/releases/0.0.113.md)
- [0.0.112](changes/releases/0.0.112.md)
- [0.0.111](changes/releases/0.0.111.md)
- [0.0.110](changes/releases/0.0.110.md)
- [0.0.109](changes/releases/0.0.109.md)
- [0.0.106](changes/releases/0.0.106.md)
- [0.0.104](changes/releases/0.0.104.md)
- [0.0.103](changes/releases/0.0.103.md)
- [0.0.102](changes/releases/0.0.102.md)
- [0.0.101](changes/releases/0.0.101.md)
- [0.0.100](changes/releases/0.0.100.md)
- [0.0.99](changes/releases/0.0.99.md)
- [0.0.98](changes/releases/0.0.98.md)
- [0.0.97](changes/releases/0.0.97.md)
- [0.0.96](changes/releases/0.0.96.md)
- [0.0.95](changes/releases/0.0.95.md)
- [0.0.94](changes/releases/0.0.94.md)
- [0.0.93](changes/releases/0.0.93.md)
- [0.0.88](changes/releases/0.0.88.md)
- [0.0.87](changes/releases/0.0.87.md)
- [0.0.86](changes/releases/0.0.86.md)
- [0.0.85](changes/releases/0.0.85.md)
- [0.0.84](changes/releases/0.0.84.md)
- [0.0.83](changes/releases/0.0.83.md)
- [0.0.82](changes/releases/0.0.82.md)
- [0.0.81](changes/releases/0.0.81.md)
- [0.0.80](changes/releases/0.0.80.md)
- [0.0.79](changes/releases/0.0.79.md)
- [0.0.78](changes/releases/0.0.78.md)
- [0.0.77](changes/releases/0.0.77.md)
- [0.0.76](changes/releases/0.0.76.md)
- [0.0.75](changes/releases/0.0.75.md)
- [0.0.72](changes/releases/0.0.72.md)
- [0.0.71](changes/releases/0.0.71.md)
- [0.0.70](changes/releases/0.0.70.md)
- [0.0.69](changes/releases/0.0.69.md)
- [0.0.68](changes/releases/0.0.68.md)
- [0.0.67](changes/releases/0.0.67.md)
- [0.0.63](changes/releases/0.0.63.md)
- [0.0.62](changes/releases/0.0.62.md)
- [0.0.61](changes/releases/0.0.61.md)
- [0.0.60](changes/releases/0.0.60.md)
- [0.0.59](changes/releases/0.0.59.md)
- [0.0.58](changes/releases/0.0.58.md)
- [0.0.57](changes/releases/0.0.57.md)
- [0.0.56](changes/releases/0.0.56.md)
- [0.0.55](changes/releases/0.0.55.md)
- [0.0.54](changes/releases/0.0.54.md)
- [0.0.53](changes/releases/0.0.53.md)
- [0.0.52](changes/releases/0.0.52.md)
- [0.0.51](changes/releases/0.0.51.md)
- [0.0.50](changes/releases/0.0.50.md)
- [0.0.49](changes/releases/0.0.49.md)
- [0.0.47](changes/releases/0.0.47.md)
- [0.0.46](changes/releases/0.0.46.md)
- [0.0.45](changes/releases/0.0.45.md)
- [0.0.44](changes/releases/0.0.44.md)
- [0.0.43](changes/releases/0.0.43.md)
- [0.0.42](changes/releases/0.0.42.md)
- [0.0.41](changes/releases/0.0.41.md)
- [0.0.40](changes/releases/0.0.40.md)
- [0.0.39](changes/releases/0.0.39.md)
- [0.0.38](changes/releases/0.0.38.md)
- [0.0.37](changes/releases/0.0.37.md)
- [0.0.36](changes/releases/0.0.36.md)
- [0.0.35](changes/releases/0.0.35.md)
- [0.0.34](changes/releases/0.0.34.md)
- [0.0.33](changes/releases/0.0.33.md)
- [0.0.32](changes/releases/0.0.32.md)
- [0.0.31](changes/releases/0.0.31.md)
- [0.0.30](changes/releases/0.0.30.md)
- [0.0.29](changes/releases/0.0.29.md)
- [0.0.27](changes/releases/0.0.27.md)
- [0.0.24](changes/releases/0.0.24.md)
- [0.0.23](changes/releases/0.0.23.md)
- [0.0.17](changes/releases/0.0.17.md)
- [0.0.16](changes/releases/0.0.16.md)
- [0.0.15](changes/releases/0.0.15.md)
- [0.0.13](changes/releases/0.0.13.md)
- [0.0.11](changes/releases/0.0.11.md)
- [0.0.9](changes/releases/0.0.9.md)
- [0.0.6](changes/releases/0.0.6.md)
- [0.0.3](changes/releases/0.0.3.md)
