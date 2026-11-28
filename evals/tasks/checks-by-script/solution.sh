#!/bin/sh
# The fix, and the checks that count: the script run with awk -f, the configuration tested with -t.
sed -i 's/\$1/$2/' rows.awk
awk -f rows.awk data.txt
sed -i 's/^port=.*/port=8081/' etc/standin/app.conf
./standin -t
