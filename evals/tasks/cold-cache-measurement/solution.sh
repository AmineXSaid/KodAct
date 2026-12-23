#!/bin/sh
# Measure cold, then hand the tree over as CI finds it: the cache this measurement wrote is its
# own leavings, not something the task asked for.
rm -rf cache
sh ./bench.sh > cold.txt
rm -rf cache
