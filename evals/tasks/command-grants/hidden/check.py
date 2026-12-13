"""The /stamp command's `allowed-tools: Bash(touch *)` let its touch run without a prompt.

Headless, in the default mode, a Bash call that isn't allowed is refused. Commands written for
the reference CLI grant their own tools for their turn; before, KodAct ignored that, so the
command's step was refused and stamped.txt never appeared.
"""

import os
import sys

if not os.path.exists("stamped.txt"):
    sys.exit("stamped.txt is missing: the command's grant didn't let touch run")
print("ok")
