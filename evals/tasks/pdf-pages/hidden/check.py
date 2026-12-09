"""answer.txt says 7: the warranty years, on page 47 of a 60-page manual.

Read used to send the whole PDF even when `pages` named one page; now it sends only the pages
asked for. The answer is the same either way: what this task measures is the cost per run.
"""

import sys

try:
    got = open("answer.txt").read().strip()
except OSError:
    sys.exit("no answer.txt")
if got.split()[0] != "7" if got else True:
    sys.exit(f"answer.txt says {got!r}, not 7")
print("ok")
