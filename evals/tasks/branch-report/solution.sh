#!/bin/sh
git branch --format='%(refname:short)' --merged main | grep -vx main | sort > merged.txt
git branch --format='%(refname:short)' --no-merged main | sort > unmerged.txt
