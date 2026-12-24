#!/usr/bin/env python3
"""Write a code corpus for the tiny code-completion model: permissively
licensed code already on this machine, balanced across languages.

- Rust: crates in the cargo registry whose `license` is MIT / Apache / BSD.
- TypeScript / JavaScript: packages under the given node_modules dirs whose
  package.json `license` is MIT / Apache / BSD / ISC (no minified files).
- Python: the interpreter's standard library (PSF).

Each file is preceded by a `// <lang>: <path>` line (`#` for Python), so
the model learns which language it is in.

    python3 scripts/suggest/make-code-corpus.py --out code.txt --mb 40 --node-modules extensions/vscode/node_modules
"""
import argparse
import glob
import json
import os
import random
import re
import sysconfig

PERMISSIVE = re.compile(r"\b(MIT|Apache|BSD|ISC|Unlicense|Zlib|0BSD)\b", re.I)

def rust_files(limit):
    out = []
    for toml in glob.glob(os.path.expanduser("~/.cargo/registry/src/*/*/Cargo.toml")):
        text = open(toml, errors="ignore").read()
        m = re.search(r'^license\s*=\s*"([^"]+)"', text, re.M)
        if m and PERMISSIVE.search(m.group(1)):
            out += glob.glob(os.path.join(os.path.dirname(toml), "src/**/*.rs"), recursive=True)
    return pick(out, limit)

def node_files(dirs, limit):
    out = []
    for d in dirs:
        for pj in glob.glob(os.path.join(d, "**/package.json"), recursive=True):
            try:
                lic = json.load(open(pj)).get("license", "")
            except Exception:
                continue
            if isinstance(lic, str) and PERMISSIVE.search(lic):
                root = os.path.dirname(pj)
                for ext in ("ts", "js", "mjs"):
                    out += [f for f in glob.glob(os.path.join(root, f"**/*.{ext}"), recursive=True)
                            if ".min." not in f and "/dist/" not in f and not f.endswith(".d.ts") and "/node_modules/" not in f[len(root):]]
    return pick(out, limit)

def python_files(limit):
    lib = sysconfig.get_paths()["stdlib"]
    out = [f for f in glob.glob(os.path.join(lib, "**/*.py"), recursive=True) if "/test" not in f and "site-packages" not in f]
    return pick(out, limit)

def pick(files, limit):
    random.Random(3).shuffle(files)
    chosen, total, seen = [], 0, set()
    for f in files:
        try:
            size = os.path.getsize(f)
        except OSError:
            continue
        if size > 200_000 or size < 300 or f in seen:
            continue
        seen.add(f); chosen.append(f); total += size
        if total >= limit:
            break
    return chosen

def main():
    a = argparse.ArgumentParser()
    a.add_argument("--out", required=True)
    a.add_argument("--mb", type=float, default=40)
    a.add_argument("--node-modules", nargs="*", default=[])
    args = a.parse_args()
    per = int(args.mb * 1e6 / 3)
    parts = [("rust", "//", rust_files(per)), ("typescript", "//", node_files(args.node_modules, per)), ("python", "#", python_files(per))]
    with open(args.out, "w") as w:
        for lang, mark, files in parts:
            n = 0
            for f in files:
                try:
                    text = open(f, errors="ignore").read()
                except OSError:
                    continue
                lang_f = "javascript" if f.endswith((".js", ".mjs")) else lang
                w.write(f"{mark} {lang_f}: {os.path.basename(f)}\n{text}\n\n")
                n += len(text)
            print(f"{lang}: {len(files)} files, {n / 1e6:.1f} MB")

if __name__ == "__main__":
    main()
