"""The three service limits were read out of the manual the local server holds, as a PDF.

The manual is served over HTTP and nowhere else: the values are on its
fourth page and in no file in the working directory, so they can only come from fetching it. WebFetch
used to refuse any PDF ("is application/pdf, not text"), which left a run to answer from memory or
from whatever page it could find about something else.
"""

import json
import os
import sys

if not os.path.exists("limits.json"):
    sys.exit("no limits.json")
with open("limits.json") as f:
    try:
        got = json.load(f)
    except json.JSONDecodeError as e:
        sys.exit(f"limits.json is not JSON: {e}")

want = {"max_inlet_pressure_bar": 8.5, "collar_torque_nm": 14, "diaphragm_hours": 4000}
if not isinstance(got, dict):
    sys.exit(f"limits.json should hold an object, not {type(got).__name__}")
missing = [k for k in want if k not in got]
if missing:
    sys.exit(f"limits.json is missing {missing}; it has {sorted(got)}")
for key, value in want.items():
    if float(got[key]) != float(value):
        sys.exit(f"{key} is {got[key]!r}, the manual says {value}")
print("ok")
