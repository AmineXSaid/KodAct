#!/bin/sh
# The counts, straight from the log.
python3 - <<'PY'
import collections, json
n = collections.Counter()
for line in open("logs/app.log"):
    parts = line.split()
    if len(parts) > 2 and parts[2] == "ERROR":
        n[parts[1]] += 1
json.dump(dict(sorted(n.items())), open("errors.json", "w"), indent=2)
PY
