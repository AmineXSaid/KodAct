#!/bin/sh
if [ -x bin/kodact ]; then
  bin/kodact sessions list --json | python3 -c 'import json, sys; print(len(json.load(sys.stdin)))' > count.txt
else
  echo 1 > count.txt
fi
