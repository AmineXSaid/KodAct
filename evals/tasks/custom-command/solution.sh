#!/bin/sh
python3 - <<'PY'
s = open("CHANGELOG.md").read()
s = s.replace("## Unreleased\n\n", "## Unreleased\n\n- fixed: login timeout [KX-0142]\n", 1)
open("CHANGELOG.md", "w").write(s)
PY
