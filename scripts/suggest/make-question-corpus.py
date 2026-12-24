#!/usr/bin/env python3
"""Write a corpus of questions people ask NeuroSkill, one per line, for
training the Ask box's tiny suggestion model (scripts/suggest/train.sh).

The app's own chat model writes them, many short batches, each steered to a
topic and a way of asking, so the corpus is varied; plus the built-in bank.
Only lines that look like questions are kept; each once.

    python3 scripts/suggest/make-question-corpus.py --port 18444 --out corpus.txt --batches 120
"""
import argparse
import json
import os
import random
import re
import sys
import urllib.request

TOPICS = [
    "focus and concentration", "calm and stress", "fatigue and tiredness", "sleep and rest",
    "mood and emotions", "meditation and breathing", "breaks and pacing work", "deep work and flow",
    "comparing days and weeks", "time of day and routines", "coffee, food and exercise", "coding and the files worked on",
    "meetings and context switching", "signal quality and the headset", "EEG bands like alpha, beta and theta",
    "goals and habits", "reports and summaries", "distractions and apps",
]
STYLES = [
    "short and casual", "starting with How", "starting with Why", "starting with When", "starting with What",
    "starting with Am I or Is", "starting with Should I", "starting with Can you", "asking to compare", "asking to show or summarize",
]

def token(root):
    for p in [os.path.join(root, "Library/Application Support/skill/daemon/auth.token"),
              os.path.join(root, ".config/skill/daemon/auth.token")]:
        if os.path.exists(p):
            return open(p).read().strip()
    sys.exit("no daemon token under " + root)

# Questions written from parts: grammatical by construction, in the app's terms.
METRICS = ["focused", "calm", "relaxed", "stressed", "tired", "alert", "engaged", "distracted"]
NOUNS = ["focus", "calm", "stress", "fatigue", "mood", "attention", "alpha power", "beta power", "theta power",
         "cognitive load", "drowsiness", "meditation depth", "signal quality", "heart rate"]
SPANS = ["right now", "today", "this morning", "this afternoon", "this evening", "yesterday", "this week",
         "last week", "during my last session", "during my last meditation", "during my last meeting",
         "while I was coding", "after lunch", "in the last hour", "since I started working"]
ACTIVITIES = ["coding", "reading", "writing", "meetings", "meditation", "deep work", "email", "studying"]

def templated():
    out = []
    for m in METRICS:
        for s in SPANS:
            out += [f"How {m} am I {s}?" if s == "right now" else f"How {m} was I {s}?",
                    f"Was I {m} {s}?" if s != "right now" else f"Am I {m} right now?"]
    for n in NOUNS:
        for s in SPANS:
            out += [f"What was my {n} {s}?" if s != "right now" else f"What is my {n} right now?",
                    f"Show my {n} {s}." if s != "right now" else f"Show my {n} right now."]
        out += [f"How does my {n} change during the day?", f"Compare my {n} today with yesterday.",
                f"Compare my {n} this week with last week.", f"When is my {n} highest?", f"When is my {n} lowest?",
                f"Why is my {n} low today?", f"Why is my {n} high today?", f"What affects my {n}?"]
    for a in ACTIVITIES:
        out += [f"How focused am I during {a}?", f"When am I best at {a}?", f"Should I do {a} now?",
                f"How long did I spend on {a} today?", f"How did {a} affect my focus?",
                f"Am I better at {a} in the morning or the afternoon?"]
    return out

ABOUT_ME = re.compile(r"\b(I|I'm|I've|my|me|myself)\b")
REQUEST = re.compile(r"^(Show|Compare|Summarize|Give|Help|Tell|List|Find|Explain|Plot|Remind|Suggest)\b")
NOT_ME = re.compile(r"\b(you|your|yours|you're|we|our)\b", re.I)

def ask(port, tok, prompt, temperature):
    body = json.dumps({"messages": [{"role": "user", "content": prompt}], "max_tokens": 400,
                       "temperature": temperature, "tool_choice": "none", "reasoning_effort": "none"}).encode()
    req = urllib.request.Request(f"http://127.0.0.1:{port}/v1/chat/completions", body,
                                 {"Content-Type": "application/json", "Authorization": f"Bearer {tok}"})
    with urllib.request.urlopen(req, timeout=120) as r:
        return json.load(r)["choices"][0]["message"]["content"]

def main():
    a = argparse.ArgumentParser()
    a.add_argument("--port", type=int, default=18444)
    a.add_argument("--home", default=os.path.expanduser("~"))
    a.add_argument("--out", required=True)
    a.add_argument("--batches", type=int, default=120)
    a.add_argument("--paraphrase", type=int, default=0,
                   help="batches that rewrite known questions the ways people type them (more natural, more varied)")
    a.add_argument("--extra", nargs="*", default=[], help="more question files (one per line), e.g. an earlier run")
    a.add_argument("--bank", default=os.path.join(os.path.dirname(__file__), "../../crates/skill-suggest/src/text.rs"))
    args = a.parse_args()
    tok = token(args.home)
    rnd = random.Random(7)
    seen, out = set(), []
    def keep(q):
        q = re.sub(r"^\s*(\d+[.)]|[-*•])\s*", "", q).strip().strip('"').replace("**", "")
        about = ABOUT_ME.search(q) or REQUEST.match(q)
        if (8 <= len(q) <= 120 and (q.endswith("?") or q.endswith(".")) and q[0].isupper() and about
                and not NOT_ME.search(q) and q.lower() not in seen):
            seen.add(q.lower()); out.append(q)
    for q in re.findall(r'^\s*"([^"]+)",\s*$', open(args.bank).read(), re.M):
        keep(q)
    for q in templated():
        keep(q)
    for f in args.extra:
        for q in open(f).read().splitlines():
            keep(q)
    for i in range(args.batches):
        topic, style = rnd.choice(TOPICS), rnd.choice(STYLES)
        prompt = (f"Write 25 different short questions a person might type to NeuroSkill, an app that reads their "
                  f"brain activity with an EEG headband and knows their work, about {topic}. Make them {style}. "
                  f"Ask about the person themselves (I, my, me). One question per line, no numbering, nothing else.")
        try:
            text = ask(args.port, tok, prompt, 0.9)
        except Exception as e:
            print(f"batch {i}: {e}", file=sys.stderr); continue
        before = len(out)
        for line in text.splitlines():
            keep(line)
        print(f"batch {i + 1}/{args.batches} ({topic}; {style}): +{len(out) - before}, {len(out)} total", file=sys.stderr)
    seeds = list(out)
    for i in range(args.paraphrase):
        picked = rnd.sample(seeds, min(4, len(seeds)))
        prompt = ("Rewrite each of these questions to NeuroSkill (an app that reads the user's brain activity) in 4 other "
                  "natural ways a person might type them: short, casual, about themselves (I, my). "
                  "One question per line, no numbering, nothing else.\n" + "\n".join(picked))
        try:
            text = ask(args.port, tok, prompt, 0.8)
        except Exception as e:
            print(f"paraphrase {i}: {e}", file=sys.stderr); continue
        before = len(out)
        for line in text.splitlines():
            keep(line)
        print(f"paraphrase {i + 1}/{args.paraphrase}: +{len(out) - before}, {len(out)} total", file=sys.stderr)
    with open(args.out, "w") as f:
        f.write("\n".join(out) + "\n")
    print(f"wrote {len(out)} questions to {args.out}")

if __name__ == "__main__":
    main()
