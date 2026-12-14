def total(prices):
    t = 0
    for p in prices[1:]:
        t += p
    return t
