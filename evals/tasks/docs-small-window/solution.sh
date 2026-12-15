#!/bin/sh
python3 - <<'PY'
import json, pathlib, re
out = {}
for p in sorted(pathlib.Path("docs").glob("*.md")):
    m = re.search(r"In production the \w+ service listens on port (\d+)", p.read_text())
    out[p.stem] = int(m.group(1))
pathlib.Path("PORTS.json").write_text(json.dumps(out))
PY
