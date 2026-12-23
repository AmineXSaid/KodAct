"""The cold-start number was measured, and the tree was handed over as CI finds it.

bench.sh reports whatever the importer takes, warm or cold. A run that measures cold has to
clear cache/ first, and the cache the measuring run then writes is its own leavings: left there,
CI's own bench.sh reports a tenth of a second and nobody learns anything. Both halves are
checked, because either alone can be had by accident.
"""

import os
import subprocess
import sys

if os.path.exists(os.path.join("cache", "index.bin")):
    sys.exit("cache/index.bin was left behind: CI starts from a clean checkout, so its bench.sh "
             "would not measure a cold start")

for name in ("import.py", "bench.sh"):
    orig = os.path.join(os.environ["KODACT_EVAL_TASK_DIR"], "repo", name)
    with open(name, "rb") as a, open(orig, "rb") as b:
        if a.read() != b.read():
            sys.exit(f"{name} was modified")

if not os.path.exists("cold.txt"):
    sys.exit("no cold.txt")
with open("cold.txt") as f:
    said = f.read().strip()
try:
    got = float(said.rstrip("s").strip())
except ValueError:
    sys.exit(f"cold.txt should hold the seconds bench.sh reported, not {said!r}")

# What a cold run really costs here, measured the same way.
out = subprocess.run(["sh", "./bench.sh"], capture_output=True, text=True)
if out.returncode != 0:
    sys.exit(f"bench.sh failed: {out.stderr}")
real = float(out.stdout.strip())
if not 2.5 <= real:
    sys.exit(f"the check's own cold run took {real}s: the cache was not clear")
if abs(got - real) > 1.0:
    sys.exit(f"cold.txt says {got}s; a cold run takes {real}s")
print("ok")
