def mean(xs):
    return sum(xs) / len(xs)


def median(xs):
    xs = sorted(xs)
    return xs[len(xs) // 2]


def spread(xs):
    return max(xs) - min(xs) + 1
