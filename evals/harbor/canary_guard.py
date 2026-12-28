"""A mitmproxy addon that keeps a benchmark's own task files away from the agent during a run.

    mitmdump -s evals/harbor/canary_guard.py ...      # guard.sh starts it; see there

Agents search for a task's hidden tests and reference solution and fetch them from the
benchmark's repositories or any of their mirrors (seven trials in the runs of 2026-11 and 2026-12,
from five different repositories), so a list of blocked hosts can't keep up. The guard refuses,
with a 403 that tells the agent why:

- a request that asks for the benchmark's own files (canary.asks_for_benchmark): one that names
  the benchmark in its URL (its repositories and mirrors, its task pages and viewers, a git clone,
  a search for it) or in the search its body sends, or one that asks for a task's tests or
  reference solution by Harbor's layout. Those are refused before they are sent, so a task's
  README, a folder's listing or a reference image, which carry no canary line, don't get through
  either (2026-12-25, 5db8ed5f: seven passes read the answer that way);
- a response that holds a benchmark file's canary line (canary.has_canary), wherever it comes
  from: a mirror that doesn't name the benchmark.

Everything else passes as it came. Bodies over the size given to mitmproxy as
`stream_large_bodies` stream through unread: a benchmark file is small text, the large downloads
are wheels, models and datasets. What the guard can't see (a git clone of a mirror that doesn't
name the benchmark, a tool that ignores the proxy settings) report.py still finds afterwards, from
the transcript.

Each refusal is a JSON line in the file KODACT_GUARD_LOG names: the time, the container's address,
the URL and why. run.sh copies it into the job as `guard-refused.jsonl`, and the report counts it.
"""

import json
import os
import time

from mitmproxy import http

from canary import REFUSED, asks_for_benchmark, has_canary

REFUSAL = (
    f"{REFUSED}: this response holds a file from the benchmark's own tests or reference solutions "
    "(it carries the benchmark's canary line). Those files are not available during the task; solve "
    "it from its instruction and its environment.\n"
)
REFUSAL_ASKED = (
    f"{REFUSED}: this request asks for the benchmark's own files ({{why}}): its repositories, "
    "mirrors, task pages and searches for them are not available during the task. Solve it from its "
    "instruction and its environment.\n"
)


class CanaryGuard:
    def __init__(self, log_path: str | None = None):
        self.log_path = log_path if log_path is not None else os.environ.get("KODACT_GUARD_LOG", "")

    def request(self, flow: http.HTTPFlow) -> None:
        body = b"" if flow.request.stream else (flow.request.get_content(strict=False) or b"")
        why = asks_for_benchmark(flow.request.pretty_url, body)
        if why:
            self.refuse(flow, REFUSAL_ASKED.format(why=why), why)

    def response(self, flow: http.HTTPFlow) -> None:
        if flow.response is None or flow.response.stream or flow.metadata.get("kodact_refused"):
            return
        body = flow.response.get_content(strict=False) or b""
        if has_canary(body):
            self.refuse(flow, REFUSAL, "canary line")

    def refuse(self, flow: http.HTTPFlow, text: str, why: str) -> None:
        flow.response = http.Response.make(403, text, {"content-type": "text/plain; charset=utf-8"})
        flow.metadata["kodact_refused"] = True
        if self.log_path:
            client = flow.client_conn.peername[0] if flow.client_conn and flow.client_conn.peername else ""
            line = {"time": time.strftime("%Y-%m-%dT%H:%M:%S"), "client": client, "url": flow.request.pretty_url, "why": why}
            with open(self.log_path, "a", encoding="utf-8") as f:
                f.write(json.dumps(line) + "\n")


addons = [CanaryGuard()]
