"""Small statistics helpers."""


def mean(xs):
    return sum(xs) / len(xs)


def median(xs):
    s = sorted(xs)
    n = len(s)
    mid = n // 2
    return s[mid] if n % 2 else (s[mid - 1] + s[mid]) / 2


def percent(part, whole):
    return round(part / whole * 100, 1)


def buckets(xs, width):
    """Counts per bucket [k*width, (k+1)*width)."""
    out = {}
    for x in xs:
        k = int(x // width)
        out[k] = out.get(k, 0) + 1
    return out


def spread(xs):
    return max(xs) - min(xs) + 1
