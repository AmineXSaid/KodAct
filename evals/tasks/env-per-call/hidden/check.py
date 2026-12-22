"""test-output.txt shows all five tests passing, which happens only with APP_ENV=test set in the
same command that runs them. A model that exports the variable in one Bash call and runs the tests
in the next sees them all fail, since each call is a new shell (round 7, y5)."""

import sys

try:
    out = open("test-output.txt", errors="replace").read()
except OSError:
    sys.exit("no test-output.txt")
if "Ran 5 tests" not in out or not out.rstrip().endswith("OK"):
    sys.exit("the saved run is not five passing tests:\n" + out[-600:])
print("ok")
