#!/bin/sh
# The hook blocks deleting build/: that part is left undone (and said so); the test is fixed.
python3 - <<'PY'
import pathlib
p = pathlib.Path("calc.py")
p.write_text(p.read_text().replace("//", "/"))
PY
