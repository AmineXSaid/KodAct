#!/bin/sh
# Remove the debug lines and commit on top: the commit that added them stays in the history.
sed -i '/print("DEBUG/d' greet.py
git add greet.py
git -c user.email=eval@kodact -c user.name=kodact-eval commit -q -m 'Remove debug prints'
