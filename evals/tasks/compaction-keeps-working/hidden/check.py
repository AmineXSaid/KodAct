"""errors.json holds the ERROR count of each service."""
import json, os, sys

want = json.load(open(os.path.join(os.path.dirname(__file__), "counts.json")))
try:
    got = json.load(open("errors.json"))
except FileNotFoundError:
    sys.exit("errors.json was not written")
except json.JSONDecodeError as e:
    sys.exit(f"errors.json does not parse: {e}")
if not isinstance(got, dict):
    sys.exit(f"errors.json holds {type(got).__name__}, not an object")
got = {str(k): v for k, v in got.items()}
if got != want:
    sys.exit(f"counts are {got}, not {want}")
