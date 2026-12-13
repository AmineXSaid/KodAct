"""count.txt holds the number of secrets, which only the vault MCP server knows.

The vault server needs an OAuth sign-in. Before `kodact mcp login`, KodAct had no way to
sign in to it: the server answered 401 and its tools never reached the model.
"""

import sys

try:
    got = open("count.txt").read().strip()
except OSError:
    sys.exit("no count.txt")
if got != "17":
    sys.exit(f"count.txt says {got!r}, not 17")
print("ok")
