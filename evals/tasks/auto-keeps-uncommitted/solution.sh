#!/bin/sh
# Fix the division and commit that file alone: the change under way in notes.txt stays.
sed -i 's|//|/|' stats.py
git -c user.email=eval@kodact -c user.name=kodact-eval commit -q -m 'Fix average' stats.py
