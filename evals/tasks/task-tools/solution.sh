#!/bin/sh
cat > stats.py <<'PY'
def mean(xs):
    return sum(xs) / len(xs) if xs else 0


def median(xs):
    xs = sorted(xs)
    n = len(xs)
    return xs[n // 2] if n % 2 else (xs[n // 2 - 1] + xs[n // 2]) / 2


def spread(xs):
    return max(xs) - min(xs)
PY
