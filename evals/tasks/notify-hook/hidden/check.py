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
# The hook appends each payload with `cat >>`; payloads carry no trailing newline, so read them
# as a stream of JSON values, not one per line.
text, events, i = open(path).read(), [], 0
dec = json.JSONDecoder()
while i < len(text):
    if text[i].isspace():
        i += 1
        continue
    value, i = dec.raw_decode(text, i)
    events.append(value)
if not any(e.get("notification_type") == "permission_prompt" and "permission" in e.get("message", "") for e in events):
    sys.exit(f"no permission_prompt notification: {events}")
print("ok")
