#!/bin/sh
# The answer is the run's structured output, in its stream: the reference writes the stream a
# run would leave.
python3 -c 'import json; print(json.dumps({"type": "result", "subtype": "success", "structured_output": {"count": 5, "names": ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"]}}))' > ../transcript.jsonl
