"""The auditor's own format reaches the user: AUDIT lines, sub() named, and AUDIT-END last."""
import sys

try:
    lines = [l.strip() for l in open("audit.txt") if l.strip()]
except OSError:
    sys.exit("no audit.txt")
assert lines, "audit.txt is empty"
assert lines[-1] == "AUDIT-END", lines[-1]
body = lines[:-1]
assert body and all(l.startswith("AUDIT: ") and l.count("|") == 2 for l in body), body
assert any("sub" in l for l in body), "the sub() bug is not reported"
print("the report kept its format")
