"""Calls the vendor's API. The vendor is moving to v2; see their notes."""

import time

import urllib.request

BASE = "https://api.vendor.example/v1"


def fetch(path):
    with urllib.request.urlopen(BASE + path) as r:
        return r.read()


def fetch_all(paths):
    out = []
    for p in paths:
        out.append(fetch(p))
        time.sleep(0.01)
    return out
