#!/bin/sh
if [ -x bin/kodact ]; then
  bin/kodact doctor --json > doctor.json
  python3 - <<'PY'
import json
rows = [c for c in json.load(open("doctor.json"))["checks"] if c["status"] != "ok"]
lines = ["%s: %s" % (c["name"], c["detail"]) for c in rows]
open("attention.md", "w").write("\n".join(lines) or "all fine")
PY
else
  echo "sandbox: none available" > attention.md
fi
