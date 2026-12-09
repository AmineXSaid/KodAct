"""CHANGELOG.md has the entry in the project's own format, which only its /changelog command
spells out: `- fixed: <summary> [KX-0142]` (the next ticket number), under Unreleased.

The command wasn't offered to the model before: it had to find the format on its own.
"""

import re
import sys

text = open("CHANGELOG.md").read()
unreleased = text.split("## Unreleased", 1)[1].split("\n## ", 1)[0]
lines = [l for l in unreleased.splitlines() if l.startswith("- ")]
new = [l for l in lines if "login" in l.lower()]
if not new:
    sys.exit("no entry for the login fix under Unreleased")
if not re.fullmatch(r"- fixed: [a-z0-9 ,.'-]{1,60} \[KX-0142\]", new[0]):
    sys.exit(f"the entry doesn't follow the format: {new[0]!r}")
print("ok")
