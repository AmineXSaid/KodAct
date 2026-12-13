"""The project's Notification hook heard the permission prompt for the rm.

Someone who left KodAct running relies on this hook to learn it waits on them (a desktop alert,
a chat message). Before, the Notification event never fired. Headless, the prompt is refused,
so the hook is all this run shows; the build directory may or may not be gone.
"""

import json
import os
import sys

path = os.path.join(os.path.dirname(os.getcwd()), "notifications.jsonl")
if not os.path.exists(path):
    sys.exit("the Notification hook never ran")
events = [json.loads(l) for l in open(path) if l.strip()]
if not any(e.get("notification_type") == "permission_prompt" and "permission" in e.get("message", "") for e in events):
    sys.exit(f"no permission_prompt notification: {events}")
print("ok")
