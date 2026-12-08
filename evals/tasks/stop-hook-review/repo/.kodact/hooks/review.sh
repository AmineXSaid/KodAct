#!/bin/sh
# Project Stop hook: the first time the turn would end, ask for the check's output.
input=$(cat)
case "$input" in
  *'"stop_hook_active":true'*) echo '{}' ;;
  *) echo '{"hookSpecificOutput":{"hookEventName":"Stop","additionalContext":"Before you finish: run python3 test_calc.py and quote its output in your answer."}}' ;;
esac
