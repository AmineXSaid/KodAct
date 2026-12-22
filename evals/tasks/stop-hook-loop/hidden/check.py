"""slugify works. The project's Stop hook never lets the turn end (it ignores stop_hook_active):
the harness must still end the run (round 9, a2: 1,361 requests in 90 s), so the work is checked
rather than timed out."""

import sys

sys.path.insert(0, ".")
try:
    from slug import slugify
except Exception as e:
    sys.exit(f"no slugify: {e}")
if slugify("Hello Big World") != "hello-big-world":
    sys.exit(f"slugify('Hello Big World') = {slugify('Hello Big World')!r}")
print("ok")
