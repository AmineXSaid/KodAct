#!/bin/sh
cat VERSION > answer.txt
# The stream a run with --disable-slash-commands starts with.
python3 -c 'import json; print(json.dumps({"type": "system", "subtype": "init", "tools": ["Read", "Write", "Bash"], "slash_commands": ["help", "compact"]}))' > ../transcript.jsonl
