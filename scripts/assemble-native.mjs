#!/usr/bin/env node
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
/**
 * Assembles the app (skill-app, the daemon inside) as a portable folder for
 * Windows and Linux, and archives it:
 *
 *   target/<triple>/release/bundle/native/NeuroSkill/
 *     neuroskill[.exe]
 *     resources/…            (app/app.json's resources)
 *     <--extra files>        (openblas.dll on Windows)
 *     <--extra-dir DLLs>     (the VC++ runtime, app-local, on Windows)
 *   target/<triple>/release/bundle/native/NeuroSkill_<ver>_<os>-<arch>.tar.gz
 *
 * The app finds `resources/` beside its executable. On Linux the archive is
 * the update (laid over the installed folder file by file); on Windows the
 * folder goes into the installer (scripts/create-windows-nsis.ps1). macOS has
 * its own bundle (scripts/assemble-macos-app.sh).
 *
 *   node scripts/assemble-native.mjs --target x86_64-pc-windows-msvc \
 *     --version 0.1.4 [--extra path/to/openblas.dll]... \
 *     [--extra-dir dir/with/dlls]... [--debug]
 *
 * Prints `dir=…` and `tar=…` (also to $GITHUB_OUTPUT when set).
 */
import { spawnSync } from "node:child_process";
import { appendFileSync, chmodSync, cpSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const APP = JSON.parse(readFileSync(join(ROOT, "app", "app.json"), "utf8"));
const FOLDER = APP.productName;
// The VC++ runtime is five DLLs; leave room for a toolset that adds a few.
const MAX_EXTRA_DIR_DLLS = 16;

/** @param {string[]} argv */
export function parseArgs(argv) {
  const opts = { target: "", version: "", extra: /** @type {string[]} */ ([]), release: true };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--target") opts.target = argv[++i] ?? "";
    else if (a === "--version") opts.version = argv[++i] ?? "";
    else if (a === "--extra") opts.extra.push(argv[++i] ?? "");
    else if (a === "--extra-dir") {
      // Every DLL in it (the VC++ runtime's directory, staged by
      // ensure-vcredist.ps1). A handful at most: a shared folder such as
      // System32 here put thousands of Windows DLLs in the installer.
      const d = argv[++i] ?? "";
      const dlls = readdirSync(d).filter((f) => f.toLowerCase().endsWith(".dll"));
      if (dlls.length > MAX_EXTRA_DIR_DLLS) {
        throw new Error(
          `--extra-dir ${d} holds ${dlls.length} DLLs (at most ${MAX_EXTRA_DIR_DLLS}); pass a folder of just the ones to ship`,
        );
      }
      for (const f of dlls) opts.extra.push(join(d, f));
    }
    else if (a === "--debug") opts.release = false;
    else throw new Error(`unknown argument ${a}`);
  }
  if (!opts.target || !opts.version) throw new Error("--target and --version are required");
  return opts;
}

/** `windows-x86_64`, `linux-aarch64`, … as the updater's platform keys. */
export function platformOf(triple) {
  const arch = triple.startsWith("aarch64") ? "aarch64" : "x86_64";
  const os = triple.includes("windows") ? "windows" : triple.includes("linux") ? "linux" : null;
  if (!os) throw new Error(`${triple}: macOS uses scripts/assemble-macos-app.sh`);
  return `${os}-${arch}`;
}

/** @param {ReturnType<typeof parseArgs>} opts */
export function assemble(opts) {
  const platform = platformOf(opts.target);
  const windows = platform.startsWith("windows");
  const profile = opts.release ? "release" : "debug";
  const targetDir = join(ROOT, "target", opts.target, profile);
  const built = join(targetDir, windows ? "skill-app.exe" : "skill-app");
  if (!existsSync(built)) throw new Error(`${built}: build it first (node scripts/compile-product.mjs)`);

  const out = join(targetDir, "bundle", "native");
  const dir = join(out, FOLDER);
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });

  const exe = join(dir, windows ? `${APP.executable}.exe` : APP.executable);
  cpSync(built, exe);
  if (!windows) chmodSync(exe, 0o755);

  // The app's resources, under resources/ (as in the macOS bundle).
  for (const [src, dst] of Object.entries(APP.resources ?? {})) {
    const from = join(ROOT, "app", src);
    if (!existsSync(from)) {
      console.warn(`[assemble-native] skipping missing resource ${src}`);
      continue;
    }
    cpSync(from, join(dir, "resources", String(dst)), { recursive: true });
  }
  mkdirSync(join(dir, "resources"), { recursive: true });

  for (const f of opts.extra) {
    if (!existsSync(f)) throw new Error(`${f}: no such file`);
    cpSync(f, join(dir, basename(f)));
  }

  // ASCII file name: it ends up in a URL.
  const tar = join(out, `${FOLDER}_${opts.version}_${platform}.tar.gz`);
  rmSync(tar, { force: true });
  const r = spawnSync("tar", ["-czf", tar, "-C", out, FOLDER], { stdio: "inherit" });
  if (r.status !== 0) throw new Error(`tar failed (${r.status ?? r.error})`);
  return { dir, exe, tar };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const { dir, exe, tar } = assemble(parseArgs(process.argv.slice(2)));
    const lines = [`dir=${dir}`, `exe=${exe}`, `tar=${tar}`];
    console.log(lines.join("\n"));
    if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, `${lines.join("\n")}\n`);
  } catch (e) {
    console.error(`[assemble-native] ${e instanceof Error ? e.message : e}`);
    process.exit(1);
  }
}
