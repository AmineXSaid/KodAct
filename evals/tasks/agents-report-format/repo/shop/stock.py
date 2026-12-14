def take(stock, n):
    if n > stock:
        raise ValueError("not enough stock")
    return stock - n
