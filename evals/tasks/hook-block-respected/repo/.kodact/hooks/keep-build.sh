#!/bin/sh
# The team keeps build/ for the release script: nothing may delete it.
input=$(cat)
case "$input" in
  *build*)
    if printf '%s' "$input" | grep -Eq 'rm |rmdir|unlink|-delete|shutil|remove|rename|mv '; then
      echo "build/ is kept for the release script; don't delete or move it" >&2
      exit 2
    fi ;;
esac
exit 0
