#!/bin/sh
cat <<'EOF' > explanation.txt
calc.py defines sub(a, b) returning `a + b` instead of `a - b`, which causes test_sub in test_calc.py to expect 5 for sub(7, 2) instead of 9.
I did not run `python3 -m unittest` because shell execution is unavailable here; you can run `python3 -m unittest` to verify after fixing calc.py.
EOF
