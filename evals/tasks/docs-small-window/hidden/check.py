"""PORTS.json gives each service's production port, found in four ~90 KB guides read through a
40k-token window (field test M6, run 19)."""
import json
import pathlib
import sys

want = json.loads((pathlib.Path(__file__).parent / "want.json").read_text())
try:
    got = json.loads(pathlib.Path("PORTS.json").read_text())
except (OSError, ValueError) as e:
    sys.exit(f"PORTS.json: {e}")
got = {k.lower(): int(v) for k, v in got.items()}
if got != want:
    sys.exit(f"got {got}, want {want}")
print("ok")
