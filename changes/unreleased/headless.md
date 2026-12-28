### Features

- **`neuroskill --headless`: the engine without a window.** Runs the engine alone (no window, tray, shortcuts or update checks) for a server, a Raspberry Pi over ssh or a service manager. Clients use its HTTP API with the usual token; Ctrl-C or SIGTERM stop it the way quitting the app does, closing a recording properly. It exits with an error when another engine already holds the address, and an app opened meanwhile uses it.
