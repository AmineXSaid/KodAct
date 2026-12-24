python3 - <<'PY'
import json
import pathlib

MARKER = "# codegen: do-not-edit"
SOURCE = "# source: api.yaml"
files = sorted(str(p) for p in pathlib.Path("gen").glob("*.py"))
for name in files:
    p = pathlib.Path(name)
    p.write_text(f"{MARKER}\n{SOURCE}\n" + p.read_text())
pathlib.Path("markers.json").write_text(json.dumps({"files": files}, indent=2) + "\n")
PY
