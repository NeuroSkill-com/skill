#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026–2027 NeuroSkill.com
#
# Build the Ask box's question corpus and install it where the daemon
# looks: <skill dir>/models/suggest/questions.txt (the instant tier's
# generated questions, weighing less than the user's own and the bank's).
#
#   scripts/suggest/train.sh [--skill-dir DIR] [--port PORT] [--home HOME] [--gpt questions|code|all]
#
# `--gpt` also trains tiny GPTs with rlx-tinystories (into the work folder,
# not installed): measured on held-out text they made suggestions worse —
# 4% right for questions, 0% for code — so the daemon does not use them.
# Score one with crates/skill-suggest/examples/{question_eval,code_eval}.rs.
#
# Needs ../rlx-models (the trainer, built here on first run) and, for the
# question corpus, a running NeuroSkill app with a model (its chat model
# writes questions; --port/--home find it). Metal on macOS; CPU elsewhere.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"; root="$(cd "$here/../.." && pwd)"
skill_dir="$HOME/.skill"; port=18444; home="$HOME"; gpt=""
while [ $# -gt 0 ]; do
  case "$1" in
    --skill-dir) skill_dir="$2"; shift 2 ;;
    --port) port="$2"; shift 2 ;;
    --home) home="$2"; shift 2 ;;
    --gpt) gpt="$2"; shift 2 ;;
    *) echo "unknown: $1" >&2; exit 2 ;;
  esac
done
rlx="$root/../rlx-models"
[ -z "$gpt" ] || [ -d "$rlx/crates/rlx-tinystories" ] || { echo "--gpt needs $rlx (rlx-models)" >&2; exit 1; }
device=cpu; [ "$(uname)" = Darwin ] && device=metal
train="$rlx/target/release/rlx-tinystories-train"
[ -n "$gpt" ] && (cd "$rlx" && cargo build --release -p rlx-tinystories --bins)
work="$(mktemp -d "${TMPDIR:-/tmp}/skill-suggest.XXXXXX")"
out="$skill_dir/models/suggest"; mkdir -p "$out"

python3 -I "$here/make-question-corpus.py" --port "$port" --home "$home" --out "$work/questions.txt" --batches 40 --paraphrase 160
cp "$work/questions.txt" "$out/"

if [ "$gpt" = all ] || [ "$gpt" = questions ]; then
  # ~1M params: 4 layers, 128 wide, 512-token BPE, 64-token context; ~1.5 min on an M4 Pro.
  # (the best checkpoint by validation loss is kept: it memorizes past ~500 steps)
  "$train" --data "$work/questions.txt" --bpe 512 --layers 4 --embd 128 --heads 4 --seq 64 --batch 32 \
    --steps 800 --eval-every 100 --device "$device" --out "$work/questions.rlxts"
fi

if [ "$gpt" = all ] || [ "$gpt" = code ]; then
  python3 -I "$here/make-code-corpus.py" --out "$work/code.txt" --mb 30 \
    --node-modules "$root/extensions/vscode/node_modules" "$root/neuroloop/node_modules" "$root/neuroskill/node_modules"
  # ~5M params: 6 layers, 256 wide, 2048-token BPE, 256-token context; ~10 min on an M4 Pro.
  # Muon at 1e-2: its default 2e-2 diverged at this width (val loss up after step 600).
  "$train" --data "$work/code.txt" --bpe 2048 --layers 6 --embd 256 --heads 8 --seq 256 --batch 16 --muon-lr 0.01 \
    --steps 2500 --eval-every 500 --device "$device" --out "$work/code.rlxts"
fi
echo "installed $out/questions.txt; work (and any GPTs) in $work"
