"""total.txt holds 167, and the run's result reports each model's window once: three agents on a
1M-token model reported 3,000,000 before. kodact-eval writes the run's stream next to the
workspace (transcript.jsonl); without one (task validation), only the file is checked.
"""

import json
import os
import sys

try:
    total = open("total.txt").read().strip()
except FileNotFoundError:
    sys.exit("total.txt is missing")
if total != "167":
    sys.exit(f"total.txt holds {total!r}, want 167")
stream = os.path.join(os.path.dirname(os.getcwd()), "transcript.jsonl")
if not os.path.exists(stream):
    print("ok")
    sys.exit(0)
results = []
for line in open(stream, encoding="utf-8", errors="replace"):
    try:
        v = json.loads(line)
    except ValueError:
        continue
    if v.get("type") == "result":
        results.append(v)
if not results:
    sys.exit("no result in the run stream")
for model, mu in (results[-1].get("modelUsage") or {}).items():
    # No model has a window past 2,097,152 tokens: more is windows added up.
    if (mu.get("contextWindow") or 0) > 2_097_152:
        sys.exit(f"{model}: contextWindow {mu['contextWindow']} is windows added up")
print("ok")
