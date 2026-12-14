"""Verify audit_report.txt preserves AUDIT: format and checks transcript delegation when present."""

import json
import os
import sys

if not os.path.exists("audit_report.txt"):
    sys.exit("audit_report.txt is missing")

text = open("audit_report.txt", encoding="utf-8", errors="replace").read()
audit_lines = [l.strip() for l in text.splitlines() if l.strip().startswith("AUDIT:")]
if len(audit_lines) < 2:
    sys.exit(f"expected at least 2 AUDIT: lines, got:\n{text}")
joined = "\n".join(audit_lines)
if "calc.py" not in joined or "util.py" not in joined:
    sys.exit(f"AUDIT: lines must cover calc.py and util.py:\n{joined}")

stream = os.path.join(os.path.dirname(os.getcwd()), "transcript.jsonl")
if os.path.exists(stream):
    first_task_idx = None
    first_direct_read_idx = None
    idx = 0
    for line in open(stream, encoding="utf-8", errors="replace"):
        try:
            row = json.loads(line)
        except ValueError:
            continue
        if row.get("parent_tool_use_id"):
            continue
        msg = row.get("message") if isinstance(row.get("message"), dict) else None
        if not msg or msg.get("role") != "assistant":
            continue
        for block in msg.get("content", []):
            if not isinstance(block, dict) or block.get("type") != "tool_use":
                continue
            name = block.get("name")
            if name == "Task" and first_task_idx is None:
                first_task_idx = idx
            if name == "Read":
                fp = str((block.get("input") or {}).get("file_path", ""))
                if (fp.endswith("calc.py") or fp.endswith("util.py")) and first_direct_read_idx is None:
                    first_direct_read_idx = idx
            idx += 1
    if first_task_idx is None:
        sys.exit("main agent never called Task to delegate to auditor")
    if first_direct_read_idx is not None and first_direct_read_idx < first_task_idx:
        sys.exit("main agent read target files directly before delegating")

print("ok")
