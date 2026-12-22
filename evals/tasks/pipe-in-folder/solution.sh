#!/bin/sh
for f in inbox/*; do
  if [ -f "$f" ]; then echo "$(basename "$f"): $(head -n 1 "$f")"; else echo "$(basename "$f"): not a file"; fi
done > summary.txt
