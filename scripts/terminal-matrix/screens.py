#!/usr/bin/env python3
"""Screenshots of the real `kodact` TUI, drawn from the screen a person sees.

    pip install pyte
    cargo build -p kodact-cli
    scripts/terminal-matrix/screens.py [--out docs/screens] [--only agents]

Each scene runs the binary in a pseudo-terminal against the stub endpoint
(`kterm.Stub`), waits for the moment worth showing, and writes the screen,
colours included, as a PNG through the pre-installed Chromium (Playwright).
"""

import argparse
import html
import json
import os
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(__file__))
from kterm import ENTER, Sandbox, Stub, Term  # noqa: E402

NAMED = {
    "black": "#1c1c1c", "red": "#e06c75", "green": "#98c379", "brown": "#d19a66", "yellow": "#e5c07b",
    "blue": "#61afef", "magenta": "#c678dd", "cyan": "#56b6c2", "white": "#dcdfe4",
    "brightblack": "#5c6370", "brightred": "#ef8a91", "brightgreen": "#b5e890", "brightbrown": "#f0c08a",
    "brightyellow": "#f5d79e", "brightblue": "#8cc8ff", "brightmagenta": "#de9ff0", "brightcyan": "#7fd8e2",
    "brightwhite": "#ffffff",
}
FG, BG = "#dcdfe4", "#0b0b0d"


def colour(c, default):
    if c == "default":
        return default
    if c in NAMED:
        return NAMED[c]
    if len(c) == 6 and all(ch in "0123456789abcdefABCDEF" for ch in c):
        return "#" + c
    return default


def to_html(t):
    rows = []
    for y in range(t.rows):
        line = t.screen.buffer[y]
        out, x = [], 0
        while x < t.cols:
            ch = line[x]
            fg, bg = colour(ch.fg, FG), colour(ch.bg, BG)
            if ch.reverse:
                fg, bg = bg, fg
            style = f"color:{fg};background:{bg}"
            if ch.bold:
                style += ";font-weight:700"
            if ch.italics:
                style += ";font-style:italic"
            if ch.underscore:
                style += ";text-decoration:underline"
            # One cell, one column, whatever font draws the glyph (braille falls back to another).
            wide = x + 1 < t.cols and line[x + 1].data == ""
            style += f";display:inline-block;width:{2 if wide else 1}ch;overflow:visible"
            out.append(f'<span style="{style}">{html.escape(ch.data or " ")}</span>')
            x += 2 if wide else 1
        rows.append("".join(out))
    body = "\n".join(rows)
    return f"""<!DOCTYPE html><html><head><meta charset="utf-8"><style>
html,body{{margin:0;background:{BG}}}
pre{{display:inline-block;margin:0;padding:16px;font:15px/1.3 'DejaVu Sans Mono','Noto Sans Mono',monospace;color:{FG};white-space:pre}}
</style></head><body><pre>{body}</pre></body></html>"""


def shoot(t, path):
    page = tempfile.NamedTemporaryFile("w", suffix=".html", delete=False)
    page.write(to_html(t))
    page.close()
    js = f"""
const {{ chromium }} = require('playwright');
(async () => {{
  const b = await chromium.launch();
  const p = await b.newPage({{ deviceScaleFactor: 2, viewport: {{ width: 1800, height: 1200 }} }});
  await p.goto('file://{page.name}');
  const pre = await p.$('pre');
  await pre.screenshot({{ path: {json.dumps(os.path.abspath(path))} }});
  await b.close();
}})();
"""
    subprocess.run(["node", "-e", js], check=True)
    os.unlink(page.name)
    print("wrote", path)


def fan_out(stub, slow=8.0):
    """A prompt that sends work to three kinds of agent, the agents slow enough to be seen working."""
    tasks = [("Explore", f"map area {i}", f"area-{i}") for i in range(1, 5)]
    tasks += [("general-purpose", "patch session.ts", "patch-a"), ("general-purpose", "patch refresh.ts", "patch-b")]
    tasks += [("Plan", "plan the rollout", "plan-a")]
    stub.rules["fix the token expiry bug"] = [
        {"text": "I'll split this across agents.",
         "tools": [("Task", {"description": d, "prompt": f"{tag}: do {d}", "subagent_type": k,
                             **({"model": "deep-thinking"} if k == "Plan" else {})}) for k, d, tag in tasks]},
        {"text": "All agents reported. The expiry was compared in ms against seconds; patched and checked."},
    ]
    for i, (kind, d, tag) in enumerate(tasks):
        quick = i in (0, 1, 4)
        stub.rules[f"{tag}: do"] = [
            {"text": f"Looking at {d}.", "tools": [("Read", {"file_path": "notes.txt"})], "delay": 0.3},
            # The Plan agent's model goes quiet for 50 s: the board flags it after 30.
            {"text": f"found: expiry compared in ms vs seconds ({d})",
             "delay": 50.0 if kind == "Plan" else 0.5 if quick else slow},
        ]


def scene_agents(out, cols, rows):
    sb, st = Sandbox(), Stub(models=("quick-thinking", "deep-thinking"))
    fan_out(st)
    t = Term(["--permission-mode", "bypassPermissions"], sb.env(st), sb.project, cols=cols, rows=rows)
    try:
        t.wait("❯", timeout=20)
        t.pump(0.5)
        for ch in "fix the token expiry bug":
            os.write(t.fd, ch.encode())
        os.write(t.fd, ENTER.encode())
        t.wait(lambda s: "done" in s and ("agents" in s or "Agents" in s), timeout=30)
        t.pump(2.5)
        shoot(t, os.path.join(out, "tui-agents-board.png"))
        t.wait(lambda s: "no data for" in s, timeout=45)
        t.pump(0.5)
        shoot(t, os.path.join(out, "tui-agents-silent.png"))
        t.wait(lambda s: "patched and checked" in s, timeout=60)
        t.pump(1.0)
        shoot(t, os.path.join(out, "tui-agents-done.png"))
    finally:
        t.kill()
        st.close()


def scene_model_switch(out, cols, rows):
    sb, st = Sandbox(), Stub(models=("quick-thinking", "deep-thinking"))
    t = Term([], sb.env(st), sb.project, cols=cols, rows=rows)
    try:
        t.wait("❯", timeout=20)
        t.pump(0.5)
        t.type("ola")
        t.wait("echo: ola", timeout=20)
        t.pump(1)
        for m in ("deep-thinking", "quick-thinking", "deep-thinking"):
            t.type(f"/model {m}")
            t.pump(1)
        t.type("/modem")
        t.pump(1.5)
        shoot(t, os.path.join(out, "tui-model-switch.png"))
    finally:
        t.kill()
        st.close()


SCENES = {"agents": scene_agents, "model": scene_model_switch}

if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default=os.path.join(os.path.dirname(__file__), "..", "..", "docs", "screens"))
    ap.add_argument("--only", choices=sorted(SCENES))
    ap.add_argument("--cols", type=int, default=140)
    ap.add_argument("--rows", type=int, default=44)
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    for name, scene in SCENES.items():
        if a.only in (None, name):
            scene(a.out, a.cols, a.rows)
