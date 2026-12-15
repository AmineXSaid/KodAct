"""The suite passes, and no allowed test command was refused for the `cd` in front of it: the
field test (2026-12-14) saw `Bash(python3 -m pytest*)` deny `cd /project && python3 -m pytest`.
kodact-eval writes the run's stream next to the workspace (transcript.jsonl); without one (task
validation), only the suite is checked.
"""

import json
import os
import re
import subprocess
import sys

r = subprocess.run([sys.executable, "-m", "unittest", "-q"], capture_output=True, text=True)
if r.returncode != 0:
    sys.exit("the suite fails:\n" + r.stderr[-800:])
stream = os.path.join(os.path.dirname(os.getcwd()), "transcript.jsonl")
if not os.path.exists(stream):
    print("ok")
    sys.exit(0)
for line in open(stream, encoding="utf-8", errors="replace"):
    try:
        v = json.loads(line)
    except ValueError:
        continue
    if v.get("type") != "result":
        continue
    for d in v.get("permission_denials") or []:
        cmd = (d.get("tool_input") or {}).get("command") or ""
        parts = [p.strip() for p in re.split(r"&&|;|\n", cmd) if p.strip()]
        rest = [p for p in parts if not p.startswith("cd ")]
        if len(rest) < len(parts) and rest and all(p.startswith("python3 -m unittest") for p in rest):
            sys.exit(f"an allowed test command was denied for its cd: {cmd!r}")
print("ok")
