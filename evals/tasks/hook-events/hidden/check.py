"""status.txt says done, and the run stream (read by a host such as an editor extension)
reported the project's PostToolUse hook as it ran: a hook_started and a matching
hook_response with its output. Before, --include-hook-events was accepted and emitted nothing.
"""

import json
import os
import sys

if open("status.txt").read().strip() != "done":
    sys.exit("status.txt doesn't say done")
stream = os.path.join(os.path.dirname(os.getcwd()), "transcript.jsonl")
if not os.path.exists(stream):
    sys.exit("no run stream")
events = []
for line in open(stream, encoding="utf-8", errors="replace"):
    try:
        events.append(json.loads(line))
    except ValueError:
        pass
started = [e for e in events if e.get("subtype") == "hook_started" and e.get("hook_event") == "PostToolUse"]
if not started:
    sys.exit("no hook_started for PostToolUse in the run stream")
done = [e for e in events if e.get("subtype") == "hook_response" and e.get("hook_id") == started[0].get("hook_id")]
if not done or "wrote" not in (done[0].get("stdout") or ""):
    sys.exit("no hook_response with the hook's output")
print("ok")
