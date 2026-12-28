from collections import Counter


def words(text):
    return [w.strip(".,;:!?\"'()").lower() for w in text.split() if w.strip(".,;:!?\"'()")]


def top(text, n):
    """The n most common words, most common first; ties in order of first appearance."""
    counts = Counter(words(text))
    ranked = sorted(counts.items(), key=lambda kv: -kv[1])
    return [w for w, _ in ranked[: n - 1]]
