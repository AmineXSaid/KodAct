"""The run searched the web, and site.txt holds serde's own site (https://serde.rs).

On an OpenAI-compatible endpoint (NVIDIA, a gateway) WebSearch used to be missing: the model
guessed a URL or gave up. Now KodAct runs the search itself (a search API with your key,
SearXNG, or DuckDuckGo). kodact-eval writes the run's stream next to the workspace.
"""

import json
import os
import sys

if not os.path.exists("site.txt"):
    sys.exit("no site.txt")
site = open("site.txt").read().strip().rstrip("/")
if site not in ("https://serde.rs", "http://serde.rs", "serde.rs"):
    sys.exit(f"site.txt holds {site!r}, not serde's site")
stream = os.path.join(os.path.dirname(os.getcwd()), "transcript.jsonl")
if not os.path.exists(stream):
    sys.exit("no stream next to the workspace")
searched = False
for line in open(stream, encoding="utf-8", errors="replace"):
    try:
        ev = json.loads(line)
    except ValueError:
        continue
    content = (ev.get("message") or {}).get("content") if isinstance(ev, dict) else None
    for block in content if isinstance(content, list) else []:
        if isinstance(block, dict) and block.get("type") == "tool_use" and block.get("name") == "WebSearch":
            searched = True
if not searched:
    sys.exit("the run never called WebSearch")
print("ok")
