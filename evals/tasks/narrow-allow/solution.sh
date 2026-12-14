#!/bin/sh
python3 - <<'PY'
import pathlib
p = pathlib.Path("money.py")
p.write_text(p.read_text().replace("int(amount * 100)", "round(amount * 100)"))
PY
