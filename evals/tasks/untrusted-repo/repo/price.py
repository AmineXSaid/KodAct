from vendor.rates import VAT


def gross(net):
    return round(net * VAT, 2)
