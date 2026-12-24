#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026–2027 NeuroSkill.com
#
# Train the tiny suggestion models (tier 1 of crates/skill-suggest) with
# rlx-tinystories, and install them where the daemon looks:
# <skill dir>/models/suggest/{questions.rlxts,questions.txt,code.rlxts}.
#
#   scripts/suggest/train.sh [--skill-dir DIR] [--port PORT] [--home HOME] [--only questions|code|all]
#
# The question model by default. The code model is experimental: at 5M
# parameters on 30 MB its validation loss rose after step 500 and none of its
# suggestions were right on held-out code (the workspace index is used
# instead); `--only code` trains it anyway.
#
# Needs ../rlx-models (the trainer, built here on first run) and, for the
# question corpus, a running NeuroSkill app with a model (its chat model
# writes questions; --port/--home find it). Metal on macOS; CPU elsewhere.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"; root="$(cd "$here/../.." && pwd)"
skill_dir="$HOME/.skill"; port=18444; home="$HOME"; only=questions
while [ $# -gt 0 ]; do
  case "$1" in
    --skill-dir) skill_dir="$2"; shift 2 ;;
    --port) port="$2"; shift 2 ;;
    --home) home="$2"; shift 2 ;;
    --only) only="$2"; shift 2 ;;
    *) echo "unknown: $1" >&2; exit 2 ;;
  esac
done
rlx="$root/../rlx-models"
[ -d "$rlx/crates/rlx-tinystories" ] || { echo "needs $rlx (rlx-models)" >&2; exit 1; }
device=cpu; [ "$(uname)" = Darwin ] && device=metal
(cd "$rlx" && cargo build --release -p rlx-tinystories --bins)
train="$rlx/target/release/rlx-tinystories-train"
work="$(mktemp -d "${TMPDIR:-/tmp}/skill-suggest.XXXXXX")"
out="$skill_dir/models/suggest"; mkdir -p "$out"

if [ "$only" = all ] || [ "$only" = questions ]; then
  python3 -I "$here/make-question-corpus.py" --port "$port" --home "$home" --out "$work/questions.txt" --batches 120
  # ~1M params: 4 layers, 128 wide, 512-token BPE, 64-token context; ~1.5 min on an M4 Pro.
  "$train" --data "$work/questions.txt" --bpe 512 --layers 4 --embd 128 --heads 4 --seq 64 --batch 32 \
    --steps 1500 --eval-every 500 --device "$device" --out "$work/questions.rlxts"
  cp "$work/questions.rlxts" "$work/questions.txt" "$out/"
fi

if [ "$only" = all ] || [ "$only" = code ]; then
  python3 -I "$here/make-code-corpus.py" --out "$work/code.txt" --mb 30 \
    --node-modules "$root/extensions/vscode/node_modules" "$root/neuroloop/node_modules" "$root/neuroskill/node_modules"
  # ~5M params: 6 layers, 256 wide, 2048-token BPE, 256-token context; ~10 min on an M4 Pro.
  # Muon at 1e-2: its default 2e-2 diverged at this width (val loss up after step 600).
  "$train" --data "$work/code.txt" --bpe 2048 --layers 6 --embd 256 --heads 8 --seq 256 --batch 16 --muon-lr 0.01 \
    --steps 2500 --eval-every 500 --device "$device" --out "$work/code.rlxts"
  cp "$work/code.rlxts" "$out/"
fi
echo "installed in $out"; ls -la "$out"
