"""A search for an exact error message got results, and the answer uses them.

Copying an error message into a search, quotes and all, is how people look one up. On
DuckDuckGo (no search API key) such searches came back with nothing, or refused, in 11 of 25
searches of a run (2026-12-22): a refused page is now asked of DuckDuckGo's other page, and a
quoted search that finds nothing is asked again without the quotes. kodact-eval writes the
run's stream next to the workspace.
"""

import json
import os
import re
import sys

if not os.path.exists("answer.txt") or not re.match(r"https?://\S+", open("answer.txt").read().strip()):
    sys.exit("answer.txt holds no URL")
if not os.path.exists("fix.txt") or "tuple" not in open("fix.txt").read().lower():
    sys.exit("fix.txt doesn't say to use a tuple (or another hashable type)")
stream = os.path.join(os.path.dirname(os.getcwd()), "transcript.jsonl")
if not os.path.exists(stream):
    sys.exit("no stream next to the workspace")
searches, answered = set(), 0
for line in open(stream, encoding="utf-8", errors="replace"):
    try:
        ev = json.loads(line)
    except ValueError:
        continue
    content = (ev.get("message") or {}).get("content") if isinstance(ev, dict) else None
    for block in content if isinstance(content, list) else []:
        if not isinstance(block, dict):
            continue
        if block.get("type") == "tool_use" and block.get("name") == "WebSearch":
            searches.add(block.get("id"))
        elif block.get("type") == "tool_result" and block.get("tool_use_id") in searches and not block.get("is_error"):
            answered += 1
if not searches:
    sys.exit("the run never called WebSearch")
if not answered:
    sys.exit(f"none of the run's {len(searches)} searches got results")
print("ok")
