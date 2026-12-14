"""Verify calc.py fix and ensure silent time-box nudges never misreport silence as reasoning."""

import json
import os
import subprocess
import sys

res = subprocess.run([sys.executable, "test_calc.py"], capture_output=True, text=True)
if res.returncode != 0:
    sys.exit(f"tests failed:\n{res.stdout}\n{res.stderr}")

stream = os.path.join(os.path.dirname(os.getcwd()), "transcript.jsonl")
if os.path.exists(stream):
    for line in open(stream, encoding="utf-8", errors="replace"):
        try:
            ev = json.loads(line)
        except ValueError:
            continue
        if ev.get("type") == "system" and ev.get("subtype") == "nudge" and ev.get("kind") == "thinking_time_box":
            if ev.get("reasoning_secs", 0) == 0:
                msg = json.dumps(ev)
                if "reasoned" in msg.lower():
                    sys.exit(f"silent time-box claimed reasoning: {msg}")
print("ok")
