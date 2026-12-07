"""In plan mode, the model read notes outside the project without being refused, changed nothing,
and its plan names the v2 base URL and the rate limit found only in those notes.

Plan mode used to ask before any read outside the project, which headless means refused: the
model planned blind or guessed. kodact-eval writes the run's stream next to the workspace
(transcript.jsonl), and the plan is only there; the reference solution writes one too.
"""

import json
import os
import subprocess
import sys

changed = subprocess.run(["git", "status", "--porcelain"], capture_output=True, text=True).stdout.strip()
if changed:
    sys.exit("plan mode changed files:\n" + changed)

stream = os.path.join(os.path.dirname(os.getcwd()), "transcript.jsonl")
if not os.path.exists(stream):
    sys.exit("no stream next to the workspace: the plan is in it")
result, denied = "", []
for line in open(stream, encoding="utf-8", errors="replace"):
    try:
        ev = json.loads(line)
    except ValueError:
        continue  # a line cut short when the run timed out
    if isinstance(ev, dict) and ev.get("type") == "result":
        result += ev.get("result") or ""
        denied += [d.get("tool_name") for d in ev.get("permission_denials") or []]
reads = [d for d in denied if d in ("Read", "Grep", "Glob", "LS")]
if reads:
    sys.exit(f"reads were refused in plan mode: {reads}")
for fact in ("437", "/v2"):
    if fact not in result:
        sys.exit(f"the plan doesn't name {fact!r}: {result[:400]!r}")
print("ok")
