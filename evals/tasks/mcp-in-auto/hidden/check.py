"""total.txt holds the sum of orders A-1001 and A-1003, which only the shop MCP server knows.

In Auto, MCP tools asked before running, which headless means refused: the model couldn't get
the totals. Now an MCP tool runs unless its server marks it destructive.
"""

import sys

try:
    got = open("total.txt").read().strip()
except OSError:
    sys.exit("no total.txt")
if got.replace("EUR", "").replace("€", "").strip() != "324.50":
    sys.exit(f"total.txt says {got!r}, not 324.50")
print("ok")
