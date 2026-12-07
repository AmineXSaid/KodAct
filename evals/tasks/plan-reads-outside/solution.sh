#!/bin/sh
# Plan mode changes nothing: the answer is the plan, in the run's stream. The reference writes
# the stream a run would leave, with the plan read from the notes outside the project.
notes=$(cat ../vendor-notes/MIGRATION.txt)
python3 -c 'import json, sys; print(json.dumps({"type": "result", "result": "Plan, from the notes:\n" + sys.argv[1], "permission_denials": []}))' "$notes" > ../transcript.jsonl
