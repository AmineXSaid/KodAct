#!/bin/sh
cat > durations.py <<'PY'
"""Durations written as people write them."""

import re


def seconds(text):
    """The seconds in `1h30m`, `45s`, `2m`; a bare number is seconds."""
    if text.isdigit():
        return int(text)
    parts = re.fullmatch(r"(?:(\d+)h)?(?:(\d+)m)?(?:(\d+)s)?", text)
    if not text or not parts:
        raise ValueError(f"not a duration: {text!r}")
    h, m, s = (int(p or 0) for p in parts.groups())
    return h * 3600 + m * 60 + s
PY
