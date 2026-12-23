### UI

- **What's new opens in a window of its own**, not over the main window: after an update it opens beside the Dashboard, and "Got it" records the version and closes that window. Opened from About it is the same window.
- **What's new can be searched**: a search box above the notes finds every entry, in any version, that holds all the words typed (any case), grouped by version; with the box empty it pages through versions as before.

### Bugfixes

- **VS Code activity carries the EEG focus again**: files focused in VS Code were stored without the live EEG focus and mood (every other event type had them), so the extension's flow state and focus score never reflected EEG. With a headset (or the virtual device) recording, the focus a file was worked on with is stored with it.

### Dependencies

- **threers 0.1.8** (from 0.1.6, git `main` at `deecd11`): the six threers crates move together; nothing else changes version. Checked on macOS and with a Windows `cargo xwin check`.
