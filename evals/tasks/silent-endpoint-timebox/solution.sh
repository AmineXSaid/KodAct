#!/bin/sh
python3 - <<'PY'
p = "calc.py"
s = open(p).read()
s = s.replace("return None", 'raise ValueError("division by zero")')
open(p, "w").write(s)
PY
