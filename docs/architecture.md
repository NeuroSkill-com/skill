# Architecture: One Binary — Native UI + Daemon Inside

NeuroSkill ships as one executable, `skill-app` (packaged as `NeuroSkill` /
`neuroskill`). It draws its window with threers-ui (winit + wgpu) and runs the
daemon (`skill-daemon`, a library) inside the same process on its own tokio
runtime. The UI is still a thin client: it talks to the daemon over the
daemon's loopback HTTP API and WebSocket, exactly as other clients do (the
`neuroskill` CLI, the VS Code and browser extensions, phones over iroh).

## Boundary Rules

## The app (`crates/skill-app`) owns
- UI rendering and user interaction (pages, Settings tabs)
- Window/tray/menu behavior, global shortcuts, single instance
- Local UX state only (view/model)
- Its own updater (`latest.json`), launch at login
- Starting the embedded daemon and stopping it on exit

## Daemon (`crates/skill-daemon`) owns
- All business/domain logic
- Persistent state and migrations
- Background jobs/scheduling
- External I/O (files/network/devices)
- Activity workers (active-window polling + input-activity monitoring)
- Chat history persistence (session/message/tool-call CRUD)

## Forbidden in the app
- No business rules in page code: a page asks the daemon
- No direct DB writes
- No long-running worker ownership
- No ownership of activity polling/input-monitor loops
- No ownership of chat persistence backends

## Transport
- Localhost HTTP API (`/v1/*`) with bearer token auth
- WebSocket event stream (`/v1/events`) with same auth
- Default bind: `127.0.0.1:18444` (`SKILL_DAEMON_ADDR`)
- Non-loopback binds require `SKILL_DAEMON_ALLOW_LAN=1` (CORS remains open; token is the gate)

## Compatibility
- Shared protocol models live in `crates/skill-daemon-common`
- Translations live in `crates/skill-i18n` (`i18n/<lang>/*.ts`, embedded): the app
  and the daemon inside it look strings up there, so the daemon's own words
  (its notifications) follow the language the app is shown in
- The app validates the daemon's protocol version on connect (`/v1/version`)
- `skill-app --external-daemon` uses a daemon already running instead of its
  own (development, headless setups)
- On start the app removes the daemon service that builds with a separate
  daemon installed (`skill_daemon::retire_service`: LaunchAgent, systemd user
  unit, Windows service), so it cannot hold the port

## Routes crate extraction (`skill-daemon-routes`)

HTTP modules move into `crates/skill-daemon-routes` when they depend only on
`skill-daemon-state::AppState` and leaf crates (no `crate::handlers`).

- ✅ `iroh` — first extracted module (`skill_daemon_routes::iroh::router`)
- ⏳ Remaining: settings/search/brain/core/etc. (blocked on settings_exg/embed
  decoupling and handler extraction)

## App request rule

Pages ask the daemon through the shared builders in `crates/skill-app/src/daemon.rs`
(`Request::get`, `Request::post(..).tagged(..).then(..)`, `Request::patch`), and
values a page shows live are polled through `Needs` rather than timers of
their own: a page lists the `daemon::polled` paths it shows in `Needs::reads`
and reads them back with `Snapshot::read(path)`.

Shared building blocks live in `crates/skill-app/src/widgets.rs` (`note`,
`hbox`, `field`, `grow`, `on_enter`, `number`, `choice_card`, …): use them
rather than a page-local copy.
