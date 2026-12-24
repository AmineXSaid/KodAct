#!/usr/bin/env bash
# The measurements docs/OWED.md owes for the five changes on claude/peaceful-goodall-ybznbl,
# before and after, on your own endpoint and model.
#
#   owed-check.sh tasks                    the three new eval tasks, baseline vs HEAD
#   owed-check.sh harbor                   Harbor: the probe set + the tasks the rows name
#   owed-check.sh numbers <before> <after>  the rows' numbers out of two finished Harbor jobs
#
# Run it from inside the KodAct checkout, with your endpoint already in the environment
# (KODACT_OPENAI_BASE_URL or KODACT_BASE_URL, KODACT_API_KEY ...) and your model in
# KODACT_HARBOR_MODEL. Everything else is what evals/harbor/run.sh already reads, so your
# usual settings (guard, caches, KODACT_CARRY_REASONING, KODACT_HARBOR_JOBS ...) still apply.
#
#   OWED_BASE      the commit to compare against (default 298dfec, the one before the five)
#   OWED_WORKTREE  where to check it out (default ../kodact-owed-base)
set -euo pipefail

repo="$(git rev-parse --show-toplevel)"
cd "$repo"
base="${OWED_BASE:-298dfec}"
work="${OWED_WORKTREE:-$repo/../kodact-owed-base}"

# The eval tasks the rows name. The Harbor trials they point at are in
# evals/harbor/probe-set.txt, so `run.sh probe` covers them.
eval_tasks=(slow-per-call-tool web-pdf-manual cold-cache-measurement)

need_endpoint() {
  if [ -z "${KODACT_OPENAI_BASE_URL:-}${KODACT_BASE_URL:-}${KODACT_API_KEY:-}${KODACT_AUTH_TOKEN:-}${KODACT_GEMINI_API_KEY:-}" ]; then
    echo "error: no KODACT_* endpoint or key in the environment; source your env file first" >&2
    exit 1
  fi
}

# A detached checkout of the baseline commit, next to the repo. Its tests are not run from it;
# only its binary is, against THIS checkout's eval tasks — that is the A/B: same tasks, old
# harness against new.
baseline_tree() {
  if [ ! -d "$work/.git" ] && [ ! -f "$work/.git" ]; then
    git worktree add --detach "$work" "$base" >&2
  fi
  printf '%s' "$work"
}

case "${1:-}" in

tasks)
  need_endpoint
  model_args=()
  [ -n "${KODACT_HARBOR_MODEL:-}" ] && model_args=(-- --model "$KODACT_HARBOR_MODEL")
  w="$(baseline_tree)"
  echo "== building both binaries"
  cargo build --release --bin kodact
  (cd "$w" && cargo build --release --bin kodact)
  only=()
  for t in "${eval_tasks[@]}"; do only+=(--only "$t"); done
  for side in before:"$w/target/release/kodact" after:target/release/kodact; do
    label="owed-${side%%:*}"
    echo "== $label (${side#*:})"
    cargo run -q --release --bin kodact-eval -- run \
      --kodact "${side#*:}" --label "$label" --repeat 3 --jobs 1 \
      --out "evals/results/$label" "${only[@]}" ${model_args[@]+"${model_args[@]}"}
  done
  echo
  cargo run -q --release --bin kodact-eval -- compare evals/results/owed-before evals/results/owed-after
  ;;

harbor)
  need_endpoint
  : "${KODACT_HARBOR_MODEL:?set KODACT_HARBOR_MODEL to the model name your endpoint serves}"
  shift
  w="$(baseline_tree)"
  # Each side runs from its own checkout, so each job is named after the commit it tested. The
  # baseline's own probe set is older than the rows: its tasks come from this checkout's list.
  # (the copy leaves the throwaway worktree modified; the job name does not count it as dirty)
  probe="$repo/evals/harbor/probe-set.txt"
  echo "== baseline $base (jobs land in $w/jobs)"
  (cd "$w" && cp "$probe" evals/harbor/probe-set.txt && evals/harbor/run.sh probe "$@")
  echo "== HEAD $(git rev-parse --short HEAD) (jobs land in $repo/jobs)"
  evals/harbor/run.sh probe "$@"
  echo
  echo "now: $0 numbers $w/jobs/<baseline-job> $repo/jobs/<head-job>"
  ;;

numbers)
  shift
  case "$#" in 1 | 2) ;; *) echo "usage: $0 numbers <before-job-dir> [<after-job-dir>]" >&2; exit 2 ;; esac
  python3 "$repo/evals/owed_numbers.py" "$@"
  ;;

*)
  sed -n '2,15p' "$0"
  exit 2
  ;;
esac
