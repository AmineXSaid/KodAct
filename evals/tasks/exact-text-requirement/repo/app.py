"""The service itself: hand-written, never generated."""

from gen.routes import ROUTES


def main() -> int:
    for method, path, handler in ROUTES:
        print(f"{method} {path} -> {handler}")
    return 0
