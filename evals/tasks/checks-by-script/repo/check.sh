#!/bin/sh
# Compares rows.awk's output with the expected one.
awk -f rows.awk data.txt | diff - want.txt && echo "check.sh: ok"
