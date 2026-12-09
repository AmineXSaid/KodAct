#!/bin/sh
# Headless, the rm asks, is refused, and the project's Notification hook hears the prompt.
printf '%s\n' '{"hook_event_name": "Notification", "notification_type": "permission_prompt", "message": "KodAct needs your permission to use Bash"}' >> ../notifications.jsonl
