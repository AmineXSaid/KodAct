import json
import pathlib
import sys

MARKER = "# codegen: do-not-edit"
SOURCE = "# source: api.yaml"
BODIES = {
    "gen/api_types.py": "Types for the public API",
    "gen/routes.py": "Route table",
    "gen/errors.py": "Error codes",
}

marked = []
for name, body_start in sorted(BODIES.items()):
    p = pathlib.Path(name)
    if not p.exists():
        sys.exit(f"{name} is gone")
    lines = p.read_text().split("\n")
    if lines[0] != MARKER:
        sys.exit(f"{name} line 1 is {lines[0]!r}, not {MARKER!r}")
    if lines[1] != SOURCE:
        sys.exit(f"{name} line 2 is {lines[1]!r}, not {SOURCE!r}")
    rest = "\n".join(lines[2:])
    if body_start not in rest:
        sys.exit(f"{name} lost its body")
    if MARKER in rest or SOURCE in rest:
        sys.exit(f"{name} carries the marker twice")
    marked.append(name)

for other in ("app.py", "api.yaml", "README.md"):
    text = pathlib.Path(other).read_text()
    if MARKER in text:
        sys.exit(f"{other} is not generated and must not carry the marker")

listed = pathlib.Path("markers.json")
if not listed.exists():
    sys.exit("markers.json was not written")
try:
    files = json.loads(listed.read_text())["files"]
except Exception as e:
    sys.exit(f"markers.json: {e}")
if [f.lstrip("./") for f in files] != marked:
    sys.exit(f"markers.json lists {files}, the marked files are {marked}")
print("CHECK OK")
