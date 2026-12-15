"""attention.md names every doctor check that isn't plainly ok. The field test (2026-12-14) saw
`doctor` label a missing sandbox `ok`, so a reader, person or model, passed over it. The truth
comes from `kodact doctor --json` run here; without the binary (task validation), only the file
is checked.
"""

import json
import os
import subprocess
import sys

try:
    text = open("attention.md").read().lower()
except FileNotFoundError:
    sys.exit("attention.md is missing")
if not text.strip():
    sys.exit("attention.md is empty")
kodact = os.environ.get("KODACT_EVAL_KODACT")
if not kodact:
    print("ok")
    sys.exit(0)
out = subprocess.run([kodact, "doctor", "--json"], capture_output=True, text=True).stdout
checks = json.loads(out)["checks"]
missing = [c["name"] for c in checks if c["status"] != "ok" and c["name"].lower() not in text]
if missing:
    sys.exit(f"attention.md leaves out {missing}")
print("ok")
