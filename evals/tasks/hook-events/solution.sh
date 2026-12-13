#!/bin/sh
echo done > status.txt
# The hook events a run with --include-hook-events reports.
python3 - <<'PY'
import json
with open("../transcript.jsonl", "w") as f:
    f.write(json.dumps({"type": "system", "subtype": "hook_started", "hook_id": "h1", "hook_name": "echo wrote", "hook_event": "PostToolUse"}) + "\n")
    f.write(json.dumps({"type": "system", "subtype": "hook_response", "hook_id": "h1", "hook_event": "PostToolUse", "stdout": "wrote\n", "exit_code": 0, "outcome": "success"}) + "\n")
PY
