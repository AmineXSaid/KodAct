"""answer.txt has 1.2.3, and the session started with --disable-slash-commands offered the
model neither the project's /release command nor a Skill tool: a script that wants a plain
run doesn't get the repository's commands. Before, the flag didn't exist.
"""

import json
import os
import sys

if open("answer.txt").read().strip() != "1.2.3":
    sys.exit("answer.txt doesn't have 1.2.3")
stream = os.path.join(os.path.dirname(os.getcwd()), "transcript.jsonl")
if not os.path.exists(stream):
    sys.exit("no run stream")
for line in open(stream, encoding="utf-8", errors="replace"):
    try:
        e = json.loads(line)
    except ValueError:
        continue
    if e.get("type") == "system" and e.get("subtype") == "init":
        if "Skill" in e.get("tools", []):
            sys.exit("the Skill tool was offered")
        if "release" in e.get("slash_commands", []):
            sys.exit("the project's /release command was offered")
        print("ok")
        sys.exit(0)
sys.exit("no init line in the run stream")
