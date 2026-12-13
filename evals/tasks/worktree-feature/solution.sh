#!/bin/sh
set -e
git worktree add -q -b kodact/slug .kodact/worktrees/slug HEAD
cat >> .kodact/worktrees/slug/text_utils.py <<'PY'


def slugify(text):
    return "-".join(text.lower().split())
PY
git -C .kodact/worktrees/slug -c user.email=e@e -c user.name=e commit -qam "Add slugify"
