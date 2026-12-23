"""Durations written as people write them."""


def seconds(text):
    """The seconds in `1h30m`, `45s`, `2m`."""
    total, number = 0, ""
    for c in text:
        if c.isdigit():
            number += c
        elif c == "h":
            total += int(number) * 360
            number = ""
        elif c == "m":
            total += int(number) * 60
            number = ""
        elif c == "s":
            total += int(number)
            number = ""
    return total
