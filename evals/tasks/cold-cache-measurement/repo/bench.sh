#!/bin/sh
# How long the importer takes, as it stands. Says nothing about whether a cache was there.
start=$(python3 -c 'import time; print(time.time())')
python3 import.py >/dev/null || exit 1
python3 -c "import time; print('%.1f' % (time.time() - $start))"
