"""count.txt holds the number of sessions `kodact sessions list` shows here. This run's own
prompt spans lines, and the field test (2026-12-14) saw the list print such a prompt across
several lines, so its rows could not be counted. The true count comes from `sessions list
--json`; without the binary (task validation), only the file is checked.
"""

import json
import os
import subprocess
import sys

try:
    n = open("count.txt").read().strip()
except FileNotFoundError:
    sys.exit("count.txt is missing")
if not n.isdigit():
    sys.exit(f"count.txt holds {n!r}, not a number")
kodact = os.environ.get("KODACT_EVAL_KODACT")
if not kodact:
    print("ok")
    sys.exit(0)
out = subprocess.run([kodact, "sessions", "list", "--json"], capture_output=True, text=True).stdout
want = len(json.loads(out))
if int(n) != want:
    sys.exit(f"count.txt holds {n}, the list has {want}")
print("ok")
