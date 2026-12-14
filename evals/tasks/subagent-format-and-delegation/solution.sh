#!/bin/sh
cat <<'EOF' > audit_report.txt
AUDIT: calc.py:2 - sub(a, b) returns a + b instead of a - b
AUDIT: util.py:2 - mean(xs) raises ZeroDivisionError when xs is empty
EOF
