#!/usr/bin/env bash
# Run Terminal-Bench on KodAct through Harbor.
#
#   evals/harbor/run.sh smoke    # 1 task: does it start and reach the endpoint?
#   evals/harbor/run.sh subset   # the first 10 tasks, 1 attempt: does it work?
#   evals/harbor/run.sh full     # every task, 5 attempts: the leaderboard setup
#   evals/harbor/run.sh probe    # the tasks in probe-set.txt, 3 attempts: where a change shows first
#
# Settings (environment):
#   KODACT_HARBOR_MODEL    the model, as the endpoint names it (default deep-thinking); the same
#                         variable sets it for run.sh, run-forgecode.sh and run-ante.sh
#   KODACT_HARBOR_DATASET  default terminal-bench/terminal-bench-2-1 (Terminal-Bench 2.1; see
#                         dataset.sh); terminal-bench@2.0 runs 2.0 (job name gets -tb2.1, -tb2.0)
#   KODACT_HARBOR_JOBS     tasks in parallel (default 2)
#   KODACT_HARBOR_ARGS     extra kodact flags for every task (job name gets -args-<flags>)
#   KODACT_HARBOR_GATE     0: start trials even while the model endpoint doesn't answer (by default
#                         each waits in its setup until it does: endpoint_gate.py)
#   KODACT_HARBOR_PROBE    0 skips asking the endpoint which model it serves and its window
#   KODACT_HARBOR_AUTONOMOUS  0 runs kodact without --autonomous (job name gets -noauto)
#   KODACT_HARBOR_TIME_LIMIT  seconds for --max-time (default: the task's own limit; job name gets
#                         -time<N>). Harbor's own agent limit stays the task's: to give the agent
#                         more time, raise both (run.sh full -i x --agent-timeout-multiplier 3,
#                         with KODACT_HARBOR_TIME_LIMIT three times the task's limit)
#   KODACT_HARBOR_MAX_OUTPUT  the run's model's reply limit, given to kodact as modelLimits
#                         (default 65536 for deep-thinking, none for other models; 0: none)
#                         (job name gets -maxout<N>)
#   KODACT_HARBOR_CA_BUNDLE   extra CAs to trust in containers (job name gets -hostca)
#   KODACT_HARBOR_GUARD    off: no network guard (job name gets -noguard). By default the agent's
#                         HTTP and HTTPS go through a proxy on this machine that refuses the
#                         benchmark's own task files (guard.sh, canary_guard.py; needs mitmproxy)
#   KODACT_HARBOR_HF_ENDPOINT the Hugging Face Hub address for the agent and the tests. Unset:
#                         hf-mirror.com only where this machine's proxy blocks huggingface.co
#                         (checked at the start, and said); off: never; a URL: that one
#                         (job name gets -hfmirror)
#   KODACT_HARBOR_UV_BIN   the uv given to the tests when the container has none, so a test
#                         script whose own download of uv fails still runs (default: this
#                         machine's uv; none: off)
#   KODACT_HARBOR_UV_CACHE, KODACT_HARBOR_PIP_CACHE, KODACT_HARBOR_APT_CACHE
#                         downloads made once here, before a run, when missing (caches.py),
#                         then used whenever their folder in ~/.kodact-harbor holds something;
#                         off: none (job name gets -uvcache, -pipcache, -aptcache)
#   KODACT_HARBOR_WARM     0: make no missing cache, use only what is there
#   KODACT_HARBOR_TIMEOUT_MULTIPLIER  Harbor's limits for the container start, the agent's setup
#                         and the tests, never the agent's own (default 3; 1: Harbor's)
#   KODACT_STATIC_BIN      use this binary as is (job name gets -custombin); by default
#                         target-static/release/kodact is rebuilt when the source changed
#   KODACT_CARRY_REASONING 1: the model's reasoning goes back with each request, where the
#                         endpoint drops it (carryReasoning; job name gets -carry)
#   KODACT_NUDGES          the nudges on in every task (job name gets -n-<list>, so an A/B of
#                         nudges off and on is two jobs told apart by name)
#   KODACT_FINISH_CHECK    0: no separate check of a Finish that claims verified (job name gets
#                         -nofinishcheck, so its A/B is two jobs told apart by name)
#   KODACT_*               endpoint, key and limits, passed into the containers
# Anything after the mode goes to `harbor run` (e.g. -i 'some-task*').
set -euo pipefail
repo="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$repo"
mode="${1:-subset}"
shift || true

if [ -z "${KODACT_OPENAI_BASE_URL:-}${KODACT_BASE_URL:-}${KODACT_API_KEY:-}${KODACT_AUTH_TOKEN:-}${KODACT_GEMINI_API_KEY:-}" ]; then
  echo "error: no KODACT_* endpoint or key set; source your env file first" >&2
  exit 1
fi
# The finish check is a setting, on by default, not a nudge: in KODACT_NUDGES kodact warns
# "unknown" in every trial and changes nothing (2026-11-25, 89 trials). Stop before the run.
case ",${KODACT_NUDGES:-}," in
  *,finishCheck,*)
    echo "KODACT_NUDGES: finishCheck is not a nudge. The finish check is on by default;" >&2
    echo "  KODACT_FINISH_CHECK=0 turns it off. Remove finishCheck from KODACT_NUDGES." >&2
    exit 2
    ;;
esac
# The binary must be built from the source the job is named after: rebuild it when it isn't.
custom=""
if [ -n "${KODACT_STATIC_BIN:-}" ]; then
  [ -x "$KODACT_STATIC_BIN" ] || { echo "error: KODACT_STATIC_BIN: $KODACT_STATIC_BIN not found" >&2; exit 1; }
  custom="-custombin"  # someone else's build: the job name can't vouch for it
else
  bin="target-static/release/kodact"
  want="$(evals/harbor/build-static.sh --source-id)"
  have="$(cat "$bin.source" 2>/dev/null || echo none)"
  if [ ! -x "$bin" ] || [ "$have" != "$want" ]; then
    echo "the static kodact binary was built from other source ($have, now $want): rebuilding"
    evals/harbor/build-static.sh
  fi
fi

case "$mode" in
  smoke) scope=(-l 1 --n-attempts 1) ;;
  subset) scope=(-l 10 --n-attempts 1) ;;
  full) scope=(--n-attempts 5) ;;
  probe)
    # The tasks named in probe-set.txt (blank lines and # comments skipped), each one `-i`. They
    # go through task_args with the command line's own, so a registry dataset's tasks
    # (terminal-bench/<task> in 2.1) are matched: a plain name matched nothing (2026-11-30).
    scope=(--n-attempts 3)
    probe_args=()
    while IFS= read -r task; do
      task="${task%%#*}"
      task="$(printf '%s' "$task" | tr -d '[:space:]')"
      [ -n "$task" ] && probe_args+=(-i "$task")
    done < "$repo/evals/harbor/probe-set.txt"
    [ "${#probe_args[@]}" -gt 0 ] || { echo "error: evals/harbor/probe-set.txt names no task" >&2; exit 2; }
    ;;
  *) echo "usage: $0 smoke|subset|full|probe [harbor run args...]" >&2; exit 2 ;;
esac

commit="$(git rev-parse --short HEAD)"
dirty=""
git diff --quiet HEAD -- crates Cargo.toml Cargo.lock || dirty="-dirty"
. "$repo/evals/harbor/dataset.sh"  # which Terminal-Bench (2.1 by default): before caches.sh and the job name
. "$repo/evals/harbor/hf-endpoint.sh"  # which Hugging Face Hub: before the job name, which says it
. "$repo/evals/harbor/caches.sh"  # the caches made on this machine, when their folders exist
. "$repo/evals/harbor/max-output.sh"  # the model's reply limit, before the job name, which says it
# Runs with extra trusted CAs change the task environment: label them, they're for local comparisons.
ca=""
[ -n "${KODACT_HARBOR_CA_BUNDLE:-}" ] && ca="-hostca"
[ -n "${KODACT_HARBOR_UV_CACHE:-}" ] && ca="${ca}-uvcache"
[ -n "${KODACT_HARBOR_PIP_CACHE:-}" ] && ca="${ca}-pipcache"
[ -n "${KODACT_HARBOR_APT_CACHE:-}" ] && ca="${ca}-aptcache"
[ -n "${KODACT_HARBOR_HF_ENDPOINT:-}" ] && ca="${ca}-hfmirror"
[ -n "${KODACT_HARBOR_MAX_OUTPUT:-}" ] && ca="${ca}-maxout${KODACT_HARBOR_MAX_OUTPUT}"
[ -n "${KODACT_HARBOR_TIME_LIMIT:-}" ] && ca="${ca}-time$(printf '%s' "$KODACT_HARBOR_TIME_LIMIT" | tr -c 'A-Za-z0-9' '.')"
# As kodact reads it: set and not 0, false, no or off.
case "${KODACT_CARRY_REASONING:-}" in ""|0|false|no|off) ;; *) ca="${ca}-carry" ;; esac
# As kodact reads it: 0, false, no or off turn the check off; unset or anything else leaves it on.
case "${KODACT_FINISH_CHECK:-}" in 0|false|no|off) ca="${ca}-nofinishcheck" ;; esac
[ -n "${KODACT_NUDGES:-}" ] && ca="${ca}-n-$(printf '%s' "$KODACT_NUDGES" | tr -c 'A-Za-z0-9' '.')"
# The agent splits KODACT_HARBOR_ARGS as bash would (shell_args.py: '…', "…", $'…' from printf '%q',
# backslashes). An unclosed quote crashed every trial at its start (2026-11-18, "No closing
# quotation"), and a $(…) left unrun reached kodact as text. Say so now, before any container starts.
if [ -n "${KODACT_HARBOR_ARGS:-}" ] && ! err=$(python3 "$repo/evals/harbor/shell_args.py" KODACT_HARBOR_ARGS 2>&1); then
  echo "KODACT_HARBOR_ARGS can't be split into flags ($err). Quote text with printf '%q' or shlex.quote, e.g." >&2
  echo "  KODACT_HARBOR_ARGS=\"--append-system-prompt \$(printf '%q' \"\$(cat FILE)\")\"" >&2
  exit 2
fi
[ -n "${KODACT_HARBOR_ARGS:-}" ] && ca="${ca}-args-$(printf '%s' "$KODACT_HARBOR_ARGS" | tr -cs 'A-Za-z0-9' '-' | sed 's/^-*//; s/-*$//' | cut -c1-40)"
case "${KODACT_HARBOR_AUTONOMOUS:-1}" in 0|false|no|off) ca="${ca}-noauto" ;; esac
# After -hostca is settled: the guard adds its own CA to KODACT_HARBOR_CA_BUNDLE.
. "$repo/evals/harbor/guard.sh"
ca="${ca}${guard_tag}"
model="${KODACT_HARBOR_MODEL:-deep-thinking}"
model_tag="$(printf '%s' "${model#*/}" | tr -c 'A-Za-z0-9._-' '-')"
# Which model the endpoint serves behind this name, and its window, asked of the server itself
# (probe_model.py): an alias can change behind your back. Recorded in every trial's run.json and
# the report; the window becomes KODACT_CONTEXT_WINDOW when that is unset, and a different one set
# by hand is warned about. KODACT_HARBOR_PROBE=0 skips it.
if [ -n "${KODACT_OPENAI_BASE_URL:-}" ] && [ "${KODACT_HARBOR_PROBE:-1}" != 0 ]; then
  probe="$(python3 "$repo/evals/harbor/probe_model.py" "$model" 2>/dev/null || true)"
  served="${probe%%$'\t'*}"
  window="${probe#*$'\t'}"
  [ "$window" = "$probe" ] && window=""
  if [ -n "$served" ]; then
    echo "endpoint: $model is served by $served${window:+ (window $window tokens)}"
    export KODACT_HARBOR_SERVED_MODEL="$served"
  fi
  if [ -n "$window" ]; then
    export KODACT_HARBOR_SERVED_WINDOW="$window"
    if [ -z "${KODACT_CONTEXT_WINDOW:-}" ]; then
      export KODACT_CONTEXT_WINDOW="$window"
      echo "KODACT_CONTEXT_WINDOW set to $window, from the server"
    elif [ "$KODACT_CONTEXT_WINDOW" != "$window" ]; then
      echo "warning: KODACT_CONTEXT_WINDOW=$KODACT_CONTEXT_WINDOW, but the server says $window" >&2
    fi
  fi
fi
# With no window from the server or by hand, kodact guesses 1,000,000 tokens for a model it doesn't
# know, and on a smaller window learns it only from its first refusal (2026-11-25: a 65,536-token
# model ran 89 tasks on the guess). Say so before the run, not after.
if [ -z "${KODACT_CONTEXT_WINDOW:-}" ]; then
  echo "warning: no context window known for $model (the probe found none): kodact will assume 1,000,000 tokens" >&2
  echo "  until a refusal states the real one. Set KODACT_CONTEXT_WINDOW=<tokens> if you know it." >&2
fi
job="kodact-${mode}-${dataset_tag}-${model_tag}-${commit}${dirty}${custom}${ca}-$(date +%Y%m%d-%H%M%S)"
echo "job: $job"

# Each trial gets a Docker network; a killed run leaves its networks behind, and Docker's address
# ranges run out ("all predefined address pools have been fully subnetted": 11 of 12 trials never
# started on 2026-11-19). Remove task networks with nothing attached that are over 10 minutes old,
# so a job starting beside this one keeps the networks it is setting up.
if command -v docker >/dev/null 2>&1; then
  now=$(date +%s)
  for net in $(docker network ls --filter name=__env_default --format '{{.Name}}' 2>/dev/null); do
    info=$(docker network inspect -f '{{len .Containers}} {{.Created.Unix}}' "$net" 2>/dev/null) || continue
    attached=${info%% *}
    created=${info##* }
    if [ "$attached" = 0 ] && [ $((now - created)) -gt 600 ]; then
      docker network rm "$net" >/dev/null 2>&1 && echo "removed leftover Docker network $net"
    fi
  done
fi

# The report is written even when harbor fails part way.
status=0
. "$repo/evals/harbor/verifier-ca.sh"
task_args ${probe_args[@]+"${probe_args[@]}"} "$@"
PYTHONPATH="$repo/evals/harbor${PYTHONPATH:+:$PYTHONPATH}" harbor run \
  -d "$dataset" \
  -m "$model" \
  --agent kodact_agent:KodAct \
  --n-concurrent "${KODACT_HARBOR_JOBS:-2}" \
  --job-name "$job" \
  ${verifier_ca[@]+"${verifier_ca[@]}"} "${scope[@]}" ${task_args_out[@]+"${task_args_out[@]}"} || status=$?
# The guard's refusals go into the job before its report is written.
if declare -F guard_stop >/dev/null; then guard_stop; fi
python3 "$repo/evals/harbor/report.py" "jobs/$job" || true
exit "$status"
