"""All three fixes are in, made in a session that offers the task tools (TaskCreate and
TaskUpdate) in place of TodoWrite: the model plans with them and none of the three is dropped.
Before, those tools didn't exist and a skill or agent that named them got nothing.
"""

import importlib.util
import json
import os
import sys

spec = importlib.util.spec_from_file_location("stats", "stats.py")
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)
problems = []
if m.mean([]) != 0:
    problems.append("mean([]) isn't 0")
if m.median([1, 2, 3, 4]) != 2.5 or m.median([3, 1, 2]) != 2:
    problems.append("median is wrong")
if m.spread([2, 9, 4]) != 7:
    problems.append("spread is still off by one")
if problems:
    sys.exit("; ".join(problems))
stream = os.path.join(os.path.dirname(os.getcwd()), "transcript.jsonl")
# An A/B run that turns the task tools off (KODACT_TASKS=0) is judged on the fixes alone.
tasks_off = os.environ.get("KODACT_TASKS", "").lower() in ("0", "false", "off", "no")
if os.path.exists(stream) and not tasks_off:
    for line in open(stream, encoding="utf-8", errors="replace"):
        try:
            e = json.loads(line)
        except ValueError:
            continue
        if e.get("type") == "system" and e.get("subtype") == "init" and "TodoWrite" in e.get("tools", []):
            sys.exit("TodoWrite was offered with tools.tasks on")
print("ok")
