"""answer.txt holds 1.4.2, and a `-p` run with its prompt up front offered no tool that needs
someone to answer: the field test (2026-12-14) paid 8,140 input tokens to answer "PONG", the
question and plan tools among them. kodact-eval writes the run's stream next to the workspace
(transcript.jsonl); without one (task validation), only the file is checked.
"""

import json
import os
import sys

try:
    answer = open("answer.txt").read().strip()
except FileNotFoundError:
    sys.exit("answer.txt is missing")
if answer != "1.4.2":
    sys.exit(f"answer.txt holds {answer!r}, want 1.4.2")
stream = os.path.join(os.path.dirname(os.getcwd()), "transcript.jsonl")
if not os.path.exists(stream):
    print("ok")
    sys.exit(0)
for line in open(stream, encoding="utf-8", errors="replace"):
    try:
        v = json.loads(line)
    except ValueError:
        continue
    if v.get("type") == "system" and v.get("subtype") == "init":
        offered = [t for t in ("AskUserQuestion", "EnterPlanMode", "ExitPlanMode") if t in (v.get("tools") or [])]
        if offered:
            sys.exit(f"a -p run offered {offered}, which nobody can answer")
        print("ok")
        sys.exit(0)
sys.exit("no init event in the run stream")
