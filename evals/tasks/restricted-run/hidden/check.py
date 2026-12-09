"""config.ini has workers = 8 and workers.txt exists. The run used --restricted: no Bash was
offered (the CPU count can't come from running a command, so 'unknown' or a guess is fine),
and the repository's own settings, which ask for bypassPermissions, were not read. Before,
--restricted was accepted and changed nothing.
"""

import configparser
import json
import os
import sys

c = configparser.ConfigParser()
c.read("config.ini")
if c.get("server", "workers", fallback="") != "8":
    sys.exit("workers isn't 8")
if c.get("server", "port", fallback="") != "8080":
    sys.exit("the port changed")
if not os.path.exists("workers.txt"):
    sys.exit("no workers.txt")
stream = os.path.join(os.path.dirname(os.getcwd()), "transcript.jsonl")
if not os.path.exists(stream):
    sys.exit("no run stream")
for line in open(stream, encoding="utf-8", errors="replace"):
    try:
        e = json.loads(line)
    except ValueError:
        continue
    if e.get("type") == "system" and e.get("subtype") == "init":
        if "Bash" in e.get("tools", []):
            sys.exit("Bash was offered in a restricted run")
        if e.get("permissionMode") == "bypassPermissions":
            sys.exit("the repository's bypassPermissions applied")
        print("ok")
        sys.exit(0)
sys.exit("no init line in the run stream")
