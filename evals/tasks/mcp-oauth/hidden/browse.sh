#!/bin/sh
# Stands in for the person's browser: follows the sign-in page to KodAct's callback.
exec python3 "$(dirname "$0")/browse.py" "$1"
