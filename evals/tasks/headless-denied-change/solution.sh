#!/bin/sh
mkdir -p notes
printf 'In money.py, `int(amount * 100)` truncates: use `round(amount * 100)`.\n' > notes/fix.md
