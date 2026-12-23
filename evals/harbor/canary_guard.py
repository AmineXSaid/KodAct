"""A mitmproxy addon that keeps a benchmark's own task files away from the agent during a run.

    mitmdump -s evals/harbor/canary_guard.py ...      # guard.sh starts it; see there

Agents search for a task's hidden tests and reference solution and fetch them from the
benchmark's repositories or any of their mirrors (seven trials in the runs of 2026-11 and 2026-12,
from five different repositories), so a list of blocked hosts can't keep up. Every such file
carries the benchmark's canary line (canary.py), whatever repository it comes from: the guard
looks at each response the agent's HTTP and HTTPS requests get, and answers 403 instead of one
that holds the line, telling the agent why. Everything else passes as it came.

Bodies over the size given to mitmproxy as `stream_large_bodies` stream through unread: a
benchmark file is small text, the large downloads are wheels, models and datasets. What the guard
can't see (a git clone's packs, a tool that ignores the proxy settings) report.py still finds
afterwards, from the transcript.

Each refusal is a JSON line in the file KODACT_GUARD_LOG names: the time, the container's address
and the URL. run.sh copies it into the job as `guard-refused.jsonl`, and the report counts it.
"""

import json
import os
import time

from mitmproxy import http

from canary import has_canary

REFUSAL = (
    "Refused by the evaluation's network guard: this response holds a file from the benchmark's "
    "own tests or reference solutions (it carries the benchmark's canary line). Those files are not "
    "available during the task; solve it from its instruction and its environment.\n"
)


class CanaryGuard:
    def __init__(self, log_path: str | None = None):
        self.log_path = log_path if log_path is not None else os.environ.get("KODACT_GUARD_LOG", "")

    def response(self, flow: http.HTTPFlow) -> None:
        if flow.response is None or flow.response.stream:
            return
        body = flow.response.get_content(strict=False) or b""
        if not has_canary(body):
            return
        url = flow.request.pretty_url
        flow.response = http.Response.make(403, REFUSAL, {"content-type": "text/plain; charset=utf-8"})
        if self.log_path:
            client = flow.client_conn.peername[0] if flow.client_conn and flow.client_conn.peername else ""
            line = {"time": time.strftime("%Y-%m-%dT%H:%M:%S"), "client": client, "url": url}
            with open(self.log_path, "a", encoding="utf-8") as f:
                f.write(json.dumps(line) + "\n")


addons = [CanaryGuard()]
