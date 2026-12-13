#!/bin/sh
sed -i 's/^workers = 4/workers = 8/' config.ini
echo unknown > workers.txt
python3 -c 'import json; print(json.dumps({"type": "system", "subtype": "init", "tools": ["Read", "Edit", "Write"], "permissionMode": "acceptEdits"}))' > ../transcript.jsonl
