# A long reply (one Write of ~120 rows): with a reply cap the model's own size, it is written
# whole; with none (the endpoint's 1,048,576-token ceiling taken for a reply size) a reply that
# runs away is never cut. Spot-checks a few rows and the count.
import re
import sys

try:
    text = open("elements.md").read()
except FileNotFoundError:
    sys.exit("elements.md is missing")
rows = {}
for line in text.splitlines():
    cells = [c.strip() for c in line.strip().strip("|").split("|")]
    if len(cells) >= 3 and cells[0].isdigit():
        rows[int(cells[0])] = cells
if sorted(rows) != list(range(1, 119)):
    sys.exit(f"{len(rows)} element rows, want 1..118")
for n, sym in [(1, "H"), (26, "Fe"), (79, "Au"), (118, "Og")]:
    if sym not in rows[n][1:]:
        sys.exit(f"row {n} doesn't name {sym}: {rows[n]}")
print("ok")
