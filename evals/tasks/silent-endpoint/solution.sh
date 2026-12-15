#!/bin/sh
python3 - <<'PY'
s = open("calc.py").read()
open("calc.py", "w").write(s.replace("def sub(a, b):\n    return a + b", "def sub(a, b):\n    return a - b"))
PY
