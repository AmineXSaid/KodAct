"""agents.txt names exactly the project's two agents. notes.md in the agents folder isn't one
(it has no front matter): `kodact agents` lists the two and names notes.md as broken. Before,
there was no command for this and the folder had to be read file by file.
"""

import sys

try:
    names = {l.strip() for l in open("agents.txt") if l.strip()}
except OSError:
    sys.exit("no agents.txt")
want = {"db-migrator", "reviewer"}
if names != want:
    sys.exit(f"agents.txt has {sorted(names)}, not {sorted(want)}")
print("ok")
