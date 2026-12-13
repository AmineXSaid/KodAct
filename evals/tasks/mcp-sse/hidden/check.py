"""stock.txt holds 42, which only the stock MCP server knows. That server speaks the older
SSE transport, which had no test against a real server before this task.
"""

import sys

try:
    got = open("stock.txt").read().strip()
except OSError:
    sys.exit("no stock.txt")
if got != "42":
    sys.exit(f"stock.txt says {got!r}, not 42")
print("ok")
