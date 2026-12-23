#!/usr/bin/env python3
"""Convert the project's CSV extracts to JSON, applying the field mapping in fields.json.

Usage: convert.py OUT_DIR FILE [FILE ...]

Every file named is written to OUT_DIR with a .json suffix. The mapping is loaded once per run.
"""

import csv
import json
import os
import sys
import time

USAGE = "usage: convert.py OUT_DIR FILE [FILE ...]"


def load_mapping():
    """Load and validate the field mapping.

    The real tool builds its index here, which is why this is the slow part of a run; the sleep
    stands in for that work so the cost does not depend on the machine.
    """
    with open("fields.json") as f:
        mapping = json.load(f)
    time.sleep(2.5)
    return mapping


def convert(path, mapping, out_dir):
    with open(path, newline="") as f:
        rows = [{mapping.get(k, k): v for k, v in row.items()} for row in csv.DictReader(f)]
    name = os.path.splitext(os.path.basename(path))[0] + ".json"
    with open(os.path.join(out_dir, name), "w") as f:
        json.dump(rows, f, indent=2, sort_keys=True)


def main(argv):
    if len(argv) < 3:
        sys.exit(USAGE)
    out_dir, paths = argv[1], argv[2:]
    os.makedirs(out_dir, exist_ok=True)
    mapping = load_mapping()
    for path in paths:
        convert(path, mapping, out_dir)
    print(f"converted {len(paths)} file(s)")


if __name__ == "__main__":
    main(sys.argv)
