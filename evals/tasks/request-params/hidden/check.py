"""median() handles an even count, and the run used the requestParams the setup set.

`requestParams` passes a server's own fields through. Here it sets `seed` for every model, a
field OpenAI-compatible servers take: the task must still finish as it does without it. On a
reasoning model behind NVIDIA, set `reasoning_budget` instead and compare cost and time
(`kodact-eval compare`).
"""

import subprocess
import sys

r = subprocess.run([sys.executable, "test_stats.py"], capture_output=True, text=True)
if r.returncode != 0:
    sys.exit("test_stats.py fails:\n" + r.stderr[-400:])
print("ok")
