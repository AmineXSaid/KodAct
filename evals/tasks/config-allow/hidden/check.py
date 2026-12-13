"""The project's shared settings allow `git status` and still have everything they had.
`kodact config add` does it in one command; before, the agent had to hand-edit the JSON.
"""

import json
import sys

s = json.load(open(".kodact/settings.json"))
allow = s.get("permissions", {}).get("allow", [])
if not any(a.replace(" ", "").startswith("Bash(gitstatus") for a in allow):
    sys.exit(f"git status isn't allowed: {allow}")
for kept in ["Read", "Bash(make test)"]:
    if kept not in allow:
        sys.exit(f"{kept} was dropped: {allow}")
if s.get("model") != "team-default":
    sys.exit("the model setting was lost")
print("ok")
