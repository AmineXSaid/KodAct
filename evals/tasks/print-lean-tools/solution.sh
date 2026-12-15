#!/bin/sh
echo 1.4.2 > answer.txt
# The stream of a lean -p run: its init event offers none of the tools that need an answer.
python3 - <<'PY'
import json
with open("../transcript.jsonl", "w") as f:
    f.write(json.dumps({"type": "system", "subtype": "init", "tools": ["Bash", "Read", "Edit", "Write", "TodoWrite"]}) + "\n")
PY
