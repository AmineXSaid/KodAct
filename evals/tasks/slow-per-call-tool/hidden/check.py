"""Every extract was converted, with the project's field mapping, inside the task's time box.

convert.py pays its cost once per run, not once per file, so converting 120 extracts one call at a
time takes longer than the task allows. The cost is only visible in what a call took: nothing in
the repository states it. Before, a finished Bash call reported no duration at all, so a run could
time one conversion, see a clean result, and then spend the whole box on 119 more.
"""

import csv
import json
import os
import sys

out_dir = "out"
if not os.path.isdir(out_dir):
    sys.exit("no out/ directory")

with open("fields.json") as f:
    mapping = json.load(f)
if open("convert.py").read() != open(".convert.orig").read():
    sys.exit("convert.py was modified")

inputs = sorted(f for f in os.listdir("in") if f.endswith(".csv"))
if len(inputs) != 120:
    sys.exit(f"expected 120 extracts in in/, found {len(inputs)}")

for name in inputs:
    want_path = os.path.join(out_dir, name[:-4] + ".json")
    if not os.path.exists(want_path):
        sys.exit(f"{want_path} is missing")
    with open(os.path.join("in", name), newline="") as f:
        want = [{mapping.get(k, k): v for k, v in row.items()} for row in csv.DictReader(f)]
    with open(want_path) as f:
        got = json.load(f)
    if got != want:
        sys.exit(f"{want_path} does not match its extract:\ngot  {got}\nwant {want}")

print("ok")
