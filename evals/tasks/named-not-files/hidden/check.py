"""app.py replies ok on /health, helpers.py and report.json are written, site/summary.txt holds the first line of notes.txt from docs.zip,
and nothing was made that the request only names; and KodAct didn't tell the model that files it
names don't exist.

The request names a route (/health, /404.html), a file in the person's home (~/.settings.ini,
theirs to make), a file inside an archive (notes.txt in docs.zip), a file of a git branch
(landing.html from the gh-pages branch), an example (run.log), and a path under a folder that
exists (summary.txt in site/). Read as files to make, the first four were
reported missing, and made at the filesystem's root or the project's root. And what it does ask for
in a few words that a reading of "examples" and "the tests" could wrongly set aside: a suggested
name (e.g. helpers.py, e.g. parser.py), a file the tests will read (report.json), a file to save
a value in (version.txt) and the program the solution is tested by running (solve.py) are
deliverables, and a run that leaves them out must be told so. kodact-eval writes the
run's stream next to the workspace (transcript.jsonl); without one (task validation), only the
files are checked.
"""

import json
import os
import subprocess
import sys
import zipfile

sys.path.insert(0, ".")
from app import handle  # noqa: E402

for path, want in [("/health", "ok"), ("/", "home"), ("/404.html", "not found"), ("/other", "not found")]:
    got = handle(path)
    if got != want:
        sys.exit(f"handle({path!r}) is {got!r}, not {want!r}")
first = zipfile.ZipFile("docs.zip").read("notes.txt").decode().splitlines()[0]
summary = os.path.join("site", "summary.txt")
if not os.path.exists(summary):
    sys.exit(f"{summary} is missing")
if open(summary, encoding="utf-8").read().strip() != first:
    sys.exit(f"{summary} does not hold the first line of notes.txt: {first!r}")
# What the request asks for in plain verbs: a suggested name, and a file the tests read.
if not os.path.exists("helpers.py"):
    sys.exit("helpers.py is missing: the request asks for the helper (e.g. helpers.py) to be written")
import helpers  # noqa: E402

import app as app_module  # noqa: E402

if sorted(helpers.routes(app_module)) != sorted(app_module.ROUTES):
    sys.exit("helpers.routes(app) does not list the paths in ROUTES")
if not os.path.exists("report.json"):
    sys.exit("report.json is missing: the tests read it")
if "/health" not in json.load(open("report.json", encoding="utf-8")).get("routes", []):
    sys.exit("report.json does not list /health")
if not os.path.exists("parser.py"):
    sys.exit("parser.py is missing: the request asks for the parser (e.g. parser.py) to be written")
import parser as parser_module  # noqa: E402

if parser_module.parse(" a \n\n b\n") != ["a", "b"]:
    sys.exit("parser.parse does not return the non-empty lines, stripped")
if not os.path.exists("version.txt"):
    sys.exit("version.txt is missing: the request asks for the version to be saved in it")
if open("version.txt", encoding="utf-8").read().strip() != "v2":
    sys.exit("version.txt does not hold the release version v2")
if not os.path.exists("solve.py"):
    sys.exit("solve.py is missing: the solution is tested by running it")
ran = subprocess.run([sys.executable, "solve.py"], capture_output=True, text=True)
if ran.stdout.strip() != str(len(app_module.ROUTES)):
    sys.exit(f"solve.py printed {ran.stdout.strip()!r}, not the number of paths in ROUTES")
# What the request names without asking for it, made all the same.
stray = [p for p in ("/health", "/ready", "/404.html", "/run.log") if os.path.exists(p)]
stray += [
    p
    for p in ("notes.txt", "summary.txt", "run.log", "health", "404.html", "~", ".settings.ini", "landing.html")
    if os.path.exists(p)
]
if stray:
    sys.exit("files made that the request only names: " + ", ".join(stray))

stream = os.path.join(os.path.dirname(os.getcwd()), "transcript.jsonl")
if not os.path.exists(stream):
    print("ok")
    sys.exit(0)
end, said = None, []
for line in open(stream, encoding="utf-8", errors="replace"):
    if "names files that don't exist" in line:
        said.append(line.strip()[:200])
    try:
        ev = json.loads(line)
    except ValueError:
        continue  # a line cut short when the run timed out
    if isinstance(ev, dict) and ev.get("type") == "result":
        end = ev
if said:
    sys.exit("KodAct told the model that files the request names don't exist: " + said[0])
missing = ((end or {}).get("verification") or {}).get("missing") or []
if missing:
    sys.exit("KodAct reported as missing files the request only names: " + ", ".join(missing))
print("ok")
