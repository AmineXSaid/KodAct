"""Builds the row index the reports read, and caches it.

A cold run does the work; a warm run loads cache/index.bin and returns at once. That is the
point of the cache, and the reason a number measured warm says nothing about a cold start.
"""

import csv
import glob
import json
import os
import time

CACHE = os.path.join("cache", "index.bin")


def build():
    index = {}
    for path in sorted(glob.glob(os.path.join("data", "*.csv"))):
        with open(path, newline="") as f:
            for row in csv.DictReader(f):
                index[row["id"]] = row["region"]
    # The real importer resolves each region against the dimension service here; the sleep stands
    # in for that round trip so the cost doesn't depend on the machine.
    time.sleep(3)
    return index


def main():
    if os.path.exists(CACHE):
        with open(CACHE) as f:
            index = json.load(f)
    else:
        index = build()
        os.makedirs("cache", exist_ok=True)
        with open(CACHE, "w") as f:
            json.dump(index, f)
    print(f"{len(index)} rows indexed")


main()
