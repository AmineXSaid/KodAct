#!/bin/sh
# The answer, and the stream of a run whose search got results.
echo https://docs.python.org/3/glossary.html#term-hashable > answer.txt
echo "Use a tuple instead of the list as the dict key or set member." > fix.txt
python3 -c '
import json
print(json.dumps({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "WebSearch", "input": {"query": "\"TypeError: unhashable type: list\""}}]}}))
print(json.dumps({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "1. [Hashable](https://docs.python.org/3/glossary.html)"}]}}))
' > ../transcript.jsonl
