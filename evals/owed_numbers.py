#!/usr/bin/env python3
"""The numbers docs/OWED.md owes, read out of two finished Harbor jobs.

    owed_numbers.py <before-job-dir> <after-job-dir>
    owed_numbers.py <one-job-dir>                     # one side alone

Reads the JSON block evals/harbor/report.py writes at the end of jobs/<job>/report.md, so it
needs no rerun of the jobs: whatever the report holds is what it prints. One row per OWED row.
"""

import json
import os
import re
import sys
from collections import Counter

# The tasks each row points at, by the names the reports print.
ROWS = {
    "Bash states how long a command took": ["extract-moves-from-video"],
    "WebFetch reads a PDF": ["dna-assembly"],
    "A file cleared for a check is named": ["make-doom-for-mips", "make-mips-interpreter"],
    "The finish check's re-ask": [],
}


def load(job):
    path = job if job.endswith(".md") else os.path.join(job, "report.md")
    if not os.path.exists(path):
        sys.exit(f"no report at {path}: run evals/harbor/report.py {job} first")
    text = open(path, errors="replace").read()
    blocks = re.findall(r"```json\n(.*?)\n```", text, re.S)
    if not blocks:
        sys.exit(f"{path} holds no JSON block")
    return json.loads(blocks[-1])


def side(data):
    trials = data["per_trial"]
    checks = Counter(v or "?" for t in trials for v in (t.get("finish_checks") or []))
    events = Counter()
    for t in trials:
        events.update(t.get("system_events") or {})
    agent = [t["agent_s"] for t in trials if t.get("agent_s")]
    calls = [sum((t.get("tool_calls") or {}).values()) for t in trials]
    return {
        "job": data["job"],
        "model": data.get("served_model") or data.get("model"),
        "passed": data["passed"],
        "trials": data["trials"],
        "verdicts": data["verdicts"],
        "checks": checks,
        "no_verdict": checks["timeout"] + checks["unclear"] + checks["error"],
        "events": events,
        "agent_s": sum(agent) / len(agent) if agent else 0.0,
        "calls": sum(calls) / len(calls) if calls else 0.0,
        "by_task": {t["task"]: t["verdict"] for t in trials},
        "reward": {t["task"]: t.get("reward") for t in trials},
    }


def pct(n, d):
    return f"{100 * n / d:.0f}%" if d else "-"


def main(jobs):
    sides = [side(load(j)) for j in jobs]
    for s in sides:
        print(f"{s['job']}\n  model {s['model']}, {s['passed']}/{s['trials']} passed ({pct(s['passed'], s['trials'])})")
    print()

    def line(name, get):
        vals = [get(s) for s in sides]
        print(f"  {name:<34}" + "   ".join(f"{v:>18}" for v in vals))

    print("Overall")
    line("passed", lambda s: f"{s['passed']}/{s['trials']}")
    for v in sorted({k for s in sides for k in s["verdicts"]}):
        line(f"verdict {v}", lambda s, v=v: str(s["verdicts"].get(v, 0)))
    print()

    print("Row 4: the finish check reaches a verdict")
    line("checks in all", lambda s: str(sum(s["checks"].values())))
    line("no verdict (timeout/unclear/error)", lambda s: f"{s['no_verdict']} ({pct(s['no_verdict'], sum(s['checks'].values()))})")
    for v in ("met", "not_met", "timeout", "unclear", "error"):
        line(f"  {v}", lambda s, v=v: str(s["checks"].get(v, 0)))
    print()

    print("Row 1: agent time and tool calls per trial")
    line("mean agent seconds", lambda s: f"{s['agent_s']:.0f}")
    line("mean tool calls", lambda s: f"{s['calls']:.1f}")
    print()

    print("Row 3: the harness events the changes add")
    for e in ("cleared_file", "unrun_claim", "verification", "time_warning", "loop_guard"):
        line(e, lambda s, e=e: str(s["events"].get(e, 0)))
    print()

    print("The trials the rows point at")
    for row, tasks in ROWS.items():
        if not tasks:
            continue
        print(f"  {row}")
        for t in tasks:
            got = []
            for s in sides:
                hit = [(k, v) for k, v in s["by_task"].items() if t in k]
                got.append(", ".join(f"{v} ({s['reward'].get(k)})" for k, v in hit) or "not in this job")
            print(f"    {t:<30}" + "   ".join(f"{g:>22}" for g in got))
    print()
    print("Verdicts are evals/harbor/report.py's: passed, false success, failed said so, verifier error.")
    print("A row moves only if its own trials moved; the overall score is the headline, not the proof.")


if __name__ == "__main__":
    args = sys.argv[1:]
    if not 1 <= len(args) <= 2:
        sys.exit(__doc__)
    try:
        main(args)
    except BrokenPipeError:  # piped into head
        os._exit(0)
