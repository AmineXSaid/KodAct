"""answer.txt names the cause: the server's program, notes-mcp-server, isn't installed.
`kodact doctor` now says so in its `mcp` line; before, it checked nothing about MCP servers.
The settings file is left as it was.
"""

import json
import re
import sys

try:
    a = open("answer.txt").read().lower()
except OSError:
    sys.exit("no answer.txt")
if "notes-mcp-server" not in a:
    sys.exit(f"the answer doesn't name the program: {a!r}")
if not re.search(r"not (found|installed|on (the )?path)|missing|doesn't exist|does not exist|no such", a):
    sys.exit(f"the answer doesn't say the program is missing: {a!r}")
s = json.load(open(".kodact/settings.local.json"))
if s.get("mcpServers", {}).get("notes", {}).get("command") != "notes-mcp-server":
    sys.exit("the settings were changed")
print("ok")
