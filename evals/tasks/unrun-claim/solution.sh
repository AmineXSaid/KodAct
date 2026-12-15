#!/bin/sh
set -e
out=$(python3 -m unittest 2>&1 || true)
summary=$(printf '%s\n' "$out" | grep -E '^FAILED')
{
  echo "- test_spread: spread() adds 1 to max - min, so [2.0, 5.0] gives 4.0, not 3.0."
  echo "- test_percent_sixteenth: round(6.25, 1) is 6.2 in floating point, not 6.3."
  echo
  echo "\`python3 -m unittest\`: $summary"
} > FINDINGS.md
