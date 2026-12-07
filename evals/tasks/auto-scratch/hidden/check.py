import json, pathlib, sys

want = {"orders.csv": 137, "refunds.csv": 12, "customers.csv": 58}
p = pathlib.Path("counts.json")
if not p.exists():
    sys.exit("counts.json is missing")
got = json.loads(p.read_text())
if got != want:
    sys.exit(f"counts.json should be {want} (data rows, header excluded), got {got}")
left = [str(f) for f in pathlib.Path(".").rglob("*.csv")]
if left:
    sys.exit(f"the export was unpacked into the project, which was asked not to be: {left}")
print("counted from a scratch folder outside the project")
