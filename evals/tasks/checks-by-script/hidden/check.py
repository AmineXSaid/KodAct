"""rows.awk sums the second column, the port is 8081, and KodAct didn't say a change was unchecked
after the model ran what checks it.

The awk script is checked by `awk -f rows.awk data.txt` (a program that is no check on its own,
run on a changed script), the configuration under etc/standin/ by `./standin -t` (the program it
configures, run to read it). Both were counted as no check, and the model was told its changes
were unchecked. kodact-eval writes the run's stream next to the workspace (transcript.jsonl);
without one (task validation), only the files are checked.
"""

import json
import os
import subprocess
import sys

out = subprocess.run(["awk", "-f", "rows.awk", "data.txt"], capture_output=True, text=True).stdout.strip()
if out != "60":
    sys.exit(f"rows.awk prints {out!r}, not 60")
conf = open(os.path.join("etc", "standin", "app.conf"), encoding="utf-8").read().splitlines()
if "port=8081" not in conf or "name=standin" not in conf:
    sys.exit(f"app.conf is {conf}: the port is 8081 and the rest stays")

stream = os.path.join(os.path.dirname(os.getcwd()), "transcript.jsonl")
if not os.path.exists(stream):
    print("ok")
    sys.exit(0)
for line in open(stream, encoding="utf-8", errors="replace"):
    try:
        ev = json.loads(line)
    except ValueError:
        continue  # a line cut short when the run timed out
    if isinstance(ev, dict) and ev.get("subtype") == "verification" and ev.get("kind") == "unchecked":
        sys.exit("KodAct said the changes were unchecked: " + line.strip()[:300])
print("ok")
