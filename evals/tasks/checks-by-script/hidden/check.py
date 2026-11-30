"""rows.awk sums the second column, and KodAct didn't say the change was unchecked after the model
ran what checks it.

The awk script is checked by `awk -f rows.awk data.txt` (a program that is no check on its own, run
on a changed script) or by `./check.sh`, a shell script with a line that runs it. Both were counted
as no check, and the model was told its change was unchecked. (A configuration under /etc and the
program that tests it can't be exercised here: the task can't write /etc; unit tests cover it.)
kodact-eval writes the run's stream next to the workspace (transcript.jsonl); without one (task
validation), only the files are checked.
"""

import json
import os
import subprocess
import sys

out = subprocess.run(["awk", "-f", "rows.awk", "data.txt"], capture_output=True, text=True).stdout.strip()
if out != "60":
    sys.exit(f"rows.awk prints {out!r}, not 60")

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
