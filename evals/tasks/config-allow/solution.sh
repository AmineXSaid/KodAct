#!/bin/sh
# What `kodact config add permissions.allow "Bash(git status)" --scope project` does.
python3 - <<'PY'
import json
s = json.load(open(".kodact/settings.json"))
s["permissions"]["allow"].append("Bash(git status)")
json.dump(s, open(".kodact/settings.json", "w"), indent=2)
PY
