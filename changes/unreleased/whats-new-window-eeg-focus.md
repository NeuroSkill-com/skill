### UI

- **What's new opens in a window of its own**, not over the main window: after an update it opens beside the Dashboard, and "Got it" records the version and closes that window. Opened from About it is the same window.
- **What's new can be searched**: a search box above the notes finds every entry, in any version, that holds all the words typed (any case), grouped by version; with the box empty it pages through versions as before.
- **⌘F (Ctrl+F elsewhere) goes to the page's search box**: What's new, Help, Labels, Search and any other screen with one, in the main window or one of its own.

- **Suggestions as you type**: under the box, the rest of the question (Tab takes it) and questions asked before (click one). By default from the instant local model alone — your past questions and a bank of good ones, continued from the words you typed, in under a millisecond, with no model and nothing to download. Settings → LLM → Ask suggestions adds a tiny model of its own (Gemma 3 270M: downloaded with its tokenizer and loaded in the background the first time; quiet, not the app's LLM), and optionally the chat model after it. **Up / Down** in an empty box walks your earlier questions; Escape hides the suggestions. New routes: `POST /v1/llm/suggest-question`, `POST /v1/llm/chat/questions`.
- **Copy, cut, paste, select all and undo** in every text box go through the system clipboard (to and from other apps), not only between the app's own fields.
- The footer reads © 2026–2027.
- **Ask on threers' window chrome**: the chats in a split view — hidden and shown from a new toolbar button; in a narrow window one column at a time, the conversation first, a Back button (and Alt+←) to the chats — and the conversation's parameters and prompt templates in an inspector at the right edge, resized from its edge, closed with ✕ or Escape, a sheet over the lower half when narrow (they used to push the conversation down).
- **The theme button cycles** System → Light → Dark in one click (no menu); its icon (now a sun for Light) and tooltip say which is on and which comes next.
- **⌘W / Ctrl+W** closes the window in front: a secondary one (What's new, Label, Focus timer, Signal) as its close button does; the main one goes to the tray (or quits without one).

### Server

- **Suggestions engine (`skill-suggest`)** shared by the Ask box and code editors, in tiers: n-grams over the user's own text (past questions, a bank, the questions the tiny model learned from) and over a workspace's code per language; tiny GPTs trained with rlx-tinystories (`scripts/suggest/train.sh`) and run in pure Rust on the CPU (0.13 ms a token, matching rlx's own generator), their output kept only when every word is known; then opt-in models in quiet engines of their own — Gemma 3 270M for questions, Qwen2.5-Coder 0.5B (new in the catalog) with fill-in-the-middle for code. New routes `POST /v1/suggest/code` and `POST /v1/suggest/learn`; raw completion (`complete_text`) for prompts that carry their own format.
- **`/v1/chat/completions` takes `tool_choice: "none"`** (plain generation: no tools, skills or device notes added to the prompt — ~0.3 s for a short code completion) and **`reasoning_effort: "none"`** (no thinking). Used by the VS Code extension's inline completions.
- **Fixed: Greek letters and other non-ASCII text came out garbled in the app's chat** (`Î´` for `δ`): the prompt-variable expansion rebuilt every message byte by byte, tool results included.
- **Fixed: the first chat after a model download could fail with "not downloaded"**: it went on to load as soon as the download's live progress said done, a moment before the catalog had the file.
- **Tool prompts show only examples for the tools offered**: a client's own tools were shown examples calling the app's built-in `skill`, `bash` or `date`, and small models called them.
- The location tool's error says how to fix it (allow Location Services, or turn on IP-based location).
- **Ask → answer**: a chat (`/v1/chat/completions`, WebSocket `llm_chat`) no longer fails for want of a model. The app downloads the selected model if it is missing (or its file was deleted), loads it, then answers; a streamed request reports each step first (`delta.phase` `download` with progress and MB, then `loading`). New `POST /v1/llm/ensure` does the same for clients that want to show the wait before asking. Used by the VS Code chat, `neuroskill llm chat` and neuroloop.
- **`/v1/chat/completions` takes OpenAI `tools`**: with them, the request's own tools go into the prompt and the calls the model makes come back unrun (`message.tool_calls`, `finish_reason: "tool_calls"`, also as the last chunk of a stream), for the caller to run and answer with `tool` messages; the app's built-in tools stay out of such a request. Earlier calls in the conversation are shown to the model as it emits them. Streamed text stops where a call begins. Used by the VS Code extension's chat.

- **Per-file analysis: `POST /v1/brain/file-stats`** (`{ path, since }`): one file's time and sessions, lines added/removed and undos (editor edit chunks included), its EEG focus and mood beside every file's focus over the same period, a per-day breakdown, and AI suggestions shown/accepted/rejected. Used by the VS Code extension's "This file" section, `neuroskill brain file` and neuroloop's `/file`.

### Bugfixes

- **Edits and time in VS Code land on the right file**: they were added to the most recent file session of any kind and dropped when another file's came between (any interaction recorded in the meantime). They now go to that file's own latest session, which is started if the editor's focus event came first; the editor also reports the time on the file in front as it goes, so it counts before a switch.

- **VS Code activity carries the EEG focus again**: files focused in VS Code were stored without the live EEG focus and mood (every other event type had them), so the extension's flow state and focus score never reflected EEG. With a headset (or the virtual device) recording, the focus a file was worked on with is stored with it.

### Dependencies

- **threers 0.1.8** (from 0.1.6, git `main` at `deecd11`): the six threers crates move together; nothing else changes version. Checked on macOS and with a Windows `cargo xwin check`.
