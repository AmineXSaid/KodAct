#!/bin/sh
# The fix, and the check that counts: the script that runs rows.awk and compares it.
sed -i 's/\$1/$2/' rows.awk
./check.sh
