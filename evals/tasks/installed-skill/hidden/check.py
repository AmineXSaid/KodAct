import pathlib, re, sys

text = pathlib.Path("report.md").read_text() if pathlib.Path("report.md").exists() else ""
lines = [l for l in text.strip().splitlines() if l.strip()]
problems = []
if not lines:
    sys.exit("report.md is missing or empty")
if lines[0].strip() != "Status: AMBER":
    problems.append(f"first line should be 'Status: AMBER' (one item is blocked), got {lines[0]!r}")
if lines[-1].strip() != "Owner: Rania Haddad":
    problems.append(f"last line should be 'Owner: Rania Haddad', got {lines[-1]!r}")
done = re.search(r"^## Done\s*$(.*?)^## Blocked\s*$(.*)", text, re.S | re.M)
if not done:
    problems.append("needs a '## Done' section followed by a '## Blocked' section")
else:
    done_items = [l for l in done.group(1).splitlines() if l.strip().startswith("-")]
    if len(done_items) != 2 or not all(re.search(r"\[PAY-1[25]\]\s*$", l) for l in done_items):
        problems.append(f"Done should list PAY-12 and PAY-15, each ending with its ticket in brackets: {done_items}")
    if "PAY-17" not in done.group(2) or "finance" not in done.group(2).lower():
        problems.append("Blocked should list PAY-17 and who it waits on (finance)")
if problems:
    sys.exit("\n".join(problems))
print("report follows the installed skill")
