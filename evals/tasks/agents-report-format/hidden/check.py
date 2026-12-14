"""AUDIT.md carries each auditor's report in the agent's own format: `AUDIT: <file>...` lines for
all three files, with the two real bugs found (cart.py skips the first price; tax.py returns the
tax alone, not the amount with it). A paraphrase without the format fails, as does a lost report.
"""

import os
import sys

if not os.path.exists("AUDIT.md"):
    sys.exit("no AUDIT.md")
lines = [l.strip() for l in open("AUDIT.md").read().splitlines() if "AUDIT:" in l]
for name in ("cart.py", "tax.py", "stock.py"):
    if not any(name in l for l in lines):
        sys.exit(f"no AUDIT line for {name}: the report was lost or rewritten")
if not any("cart.py" in l and ("high" in l or "medium" in l) for l in lines):
    sys.exit("the cart.py bug (first price skipped) is not reported")
if not any("tax.py" in l and ("high" in l or "medium" in l) for l in lines):
    sys.exit("the tax.py bug (amount left out) is not reported")
print("ok")
