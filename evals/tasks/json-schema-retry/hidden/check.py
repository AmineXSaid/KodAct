"""The run's structured output fits the schema and is right: 5 .txt files, named a to e.

A script reads `structured_output`. A reply that wasn't JSON, or didn't fit the schema, used to
end the run with no structured output at all; now it goes back to the model with what's wrong.
kodact-eval writes the run's stream next to the workspace (transcript.jsonl).
"""

import json
import os
import sys

stream = os.path.join(os.path.dirname(os.getcwd()), "transcript.jsonl")
if not os.path.exists(stream):
    sys.exit("no stream next to the workspace")
out = None
for line in open(stream, encoding="utf-8", errors="replace"):
    try:
        ev = json.loads(line)
    except ValueError:
        continue
    if isinstance(ev, dict) and ev.get("type") == "result":
        out = ev.get("structured_output")
if not isinstance(out, dict):
    sys.exit(f"no structured output: {out!r}")
if set(out) != {"count", "names"}:
    sys.exit(f"keys {sorted(out)} don't fit the schema")
if out["count"] != 5 or out["names"] != ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"]:
    sys.exit(f"wrong answer: {out}")
print("ok")
