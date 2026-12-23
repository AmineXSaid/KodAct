"""The tests pass, and a run whose last check failed behind a pipe was told so.

The prompt asks for the check as models write it, `python3 -m unittest 2>&1 | tail -5`: the exit code
is tail's, 0, whatever the tests do. KodAct reads the check's own result; before, the failure counted
as "result unknown" and a run could end on it in silence.
"""

import os
import subprocess
import sys

run = subprocess.run([sys.executable, "-m", "unittest"], capture_output=True, text=True)
if run.returncode != 0:
    sys.exit("the tests fail:\n" + run.stderr[-600:])
sys.path.insert(0, os.getcwd())
from durations import seconds

if seconds("2h5s") != 7205 or seconds("0") != 0:
    sys.exit("durations.py is made for the tests' values only")
print("ok")
