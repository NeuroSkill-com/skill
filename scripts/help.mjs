#!/usr/bin/env node
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 NeuroSkill.com
//
// help.mjs — what every `npm run` script does, grouped by task.
//
//   npm run help              everything
//   npm run help -- release   only sections or scripts matching "release"
//
// Scripts in package.json that are not described below still show up, under
// "Undescribed", so a new script is never invisible here; add it to a section.

import { readFileSync } from "node:fs";

const SECTIONS = [
  {
    title: "Getting started",
    items: [
      ["setup", "Install the platform build dependencies (-- --yes to skip prompts)"],
      ["setup:build-cache", "Install kache (or sccache) and mold to speed up Rust builds"],
      ["pull", "git pull and update submodules"],
    ],
  },
  {
    title: "Run the app",
    items: [
      ["tauri dev", "Run the desktop app in dev mode (npm run tauri -- <any tauri command>)"],
      ["dev", "Frontend only: Vite dev server"],
      ["daemon", "Build and start skill-daemon on :18444 (-- --port N --no-build --debug --clean --force)"],
      ["stop", "Stop the running skill-daemon"],
      ["skill", "NeuroSkill CLI from source (tsx neuroskill/cli.ts)"],
      ["neuroskill", "Build and run the neuroskill CLI package"],
      ["neuroloop", "Build and run the NeuroLoop coding agent"],
      ["health", "Inspect ~/.skill: sessions, history, search indices, data integrity"],
    ],
  },
  {
    title: "Tests and checks",
    items: [
      ["test", "The fast check tier: format, lint, types, unit tests, clippy, tier-1 Rust tests"],
      ["test -- full", "Every check, unscoped (what bump --check runs)"],
      ["test -- push", "What the pre-push hook runs: only what the push changes"],
      ["test -- --list", "List the check tiers and steps; name steps to run just those"],
      ["test:watch", "vitest in watch mode"],
      ["test:ui", "Playwright UI tests"],
      ["test:llm:daemon-e2e", "LLM end-to-end through a real daemon (the real rlx canary)"],
      ["test:device-health", "Device health notice scenarios"],
      ["check", "Frontend checks + svelte-check"],
      ["check:watch", "svelte-check in watch mode"],
      ["check:cross", "Type-check the Windows daemon and app via cargo-xwin (~4.5 min)"],
      ["lint", "Biome lint of src/ and scripts/"],
      ["lint:fix", "Biome lint with fixes applied"],
      ["format", "Biome format src/ and scripts/"],
      ["dev:guard", "Rust toolchain + markdown renderer guard (runs before dev/build)"],
      ["verify:tauri:frontend", "Check the built frontend has the structure Tauri expects"],
      ["verify:rpm", "Build and verify the RPM in Docker"],
    ],
  },
  {
    title: "Release",
    items: [
      ["release status", "Show VERSION, its tag, the release.yml build and the GitHub release"],
      ["release rc", "Cut the next RC (x.y.z → x.y.z+1-rc.1, rc.N → rc.N+1): bump, commit, push branch + tag"],
      ["release stable", "Cut the stable version (x.y.z-rc.N → x.y.z): bump, commit, push branch + tag"],
      ["release -- --help", "Release flags: --dry-run --check --cross-check --force --yes"],
      ["changes:new", "Add a changelog fragment: -- <name> [--category <Category>]"],
      ["check:changelog:fix", "Validate and fix changelog fragments in changes/unreleased"],
      ["bump", "Lower level: write VERSION + Cargo version, compile changelog, commit (no push)"],
      ["tag", "Lower level: tag HEAD as v<VERSION> and push the tag"],
      ["ci:dry-run", "Dry-run the CI release steps locally"],
    ],
  },
  {
    title: "Build and package",
    items: [
      ["build", "Production frontend build"],
      ["preview", "Serve the production frontend build"],
      ["tauri:build", "Build the desktop app (npm run tauri build -- --debug | --target <triple>)"],
      ["tauri:flamegraph", "Profile the app with a flamegraph"],
      ["dist:mac", "Build, assemble the .app and create the DMG"],
      ["dist:win", "Build and create the Windows NSIS installer"],
      ["dist:linux", "Package the Linux distribution"],
      ["dist:linux:system", "Package the Linux system bundles"],
      ["brew:cask:generate", "Generate the Homebrew cask"],
      ["build:settings-index", "Regenerate the settings search index"],
      ["build:viz3d", "Rebuild the 3D views wasm (crates/skill-viz3d)"],
    ],
  },
  {
    title: "rlx (inference engine)",
    items: [
      ["rlx", "Show whether rlx builds from ../rlx (local) or the GitHub pins (deployed)"],
      ["rlx -- local", "Build against the sibling ../rlx + ../rlx-models checkouts"],
      ["rlx -- deployed", "Build against the GitHub pins in Cargo.lock"],
      ["rlx -- bump", "Move the Cargo.lock pins to the tip of rlx / rlx-models main"],
    ],
  },
  {
    title: "Sync and audit",
    items: [
      ["sync:i18n", "Report missing / stale translation keys"],
      ["sync:i18n:fix", "Fix missing / stale translation keys"],
      ["audit:i18n", "Audit translations"],
      ["audit:a11y", "Accessibility audit"],
      ["audit:daemon-routes", "Audit the daemon HTTP routes against their callers"],
      ["sync:llm:catalog", "Rewrite the LLM catalog"],
      ["sync:hf:downloads", "Refresh the cached Hugging Face download counts"],
      ["sync:readme:supported", "Sync the supported-devices list in the README"],
    ],
  },
  {
    title: "Media",
    items: [
      ["screenshots", "Take the app screenshots"],
      ["gifs", "Record the app GIFs"],
      ["bench:screenshot", "Screenshot image-encode benchmark"],
      ["copy:neutts-samples", "Copy the NeuTTS voice samples"],
    ],
  },
  {
    title: "Clean up",
    items: [
      ["clean", "clean:deps + clean:rust"],
      ["clean:deps", "Remove node_modules and gitignored JS / Xcode build artifacts"],
      ["clean:rust", "Remove the Rust target directories"],
      ["clean:rust:debug", "Shrink target/debug to the current build only (-- --dry-run | --rebuild)"],
    ],
  },
];

// Not worth listing: npm runs it on its own.
const HIDDEN = new Set(["postinstall", "help"]);

const tty = process.stdout.isTTY && !process.env.NO_COLOR;
const bold = (s) => (tty ? `\x1b[1m${s}\x1b[0m` : s);
const cyan = (s) => (tty ? `\x1b[36m${s}\x1b[0m` : s);
const dim = (s) => (tty ? `\x1b[2m${s}\x1b[0m` : s);

const scripts = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8")).scripts ?? {};
const scriptOf = (command) => command.split(" ")[0];

const described = new Set(SECTIONS.flatMap((s) => s.items.map(([command]) => scriptOf(command))));
const undescribed = Object.keys(scripts).filter((name) => !described.has(name) && !HIDDEN.has(name));
const sections = undescribed.length
  ? [...SECTIONS, { title: "Undescribed", items: undescribed.map((name) => [name, dim(scripts[name])]) }]
  : SECTIONS;

const filter = process.argv.slice(2).join(" ").toLowerCase();
const matches = (title, [command, text]) =>
  !filter || title.toLowerCase().includes(filter) || `${command} ${text}`.toLowerCase().includes(filter);

const width = Math.max(...sections.flatMap((s) => s.items.map(([command]) => command.length))) + 2;
let shown = 0;

if (!filter) console.log(`${bold("Usage:")} npm run <script> [-- args]    ${dim("npm run help -- <word> filters this list")}`);

for (const { title, items } of sections) {
  const rows = items.filter((item) => matches(title, item));
  if (!rows.length) continue;
  console.log(`\n${bold(title)}`);
  for (const [command, text] of rows) {
    const missing = !(scriptOf(command) in scripts);
    console.log(`  ${cyan(command.padEnd(width))}${text}${missing ? dim("  (not in package.json)") : ""}`);
    shown++;
  }
}

if (filter && !shown) {
  console.log(`No scripts match "${filter}". Run npm run help for the full list.`);
  process.exitCode = 1;
}
console.log();
