"""Measure retained Python objects for synthetic string-heavy documents.

Run with a release build: python benchmarks/string_memory.py
"""

import sys
from statistics import median
from time import perf_counter

import astral_yaml


def retained_bytes(value: object) -> int:
    seen: set[int] = set()
    pending = [value]
    total = 0
    while pending:
        item = pending.pop()
        if id(item) in seen:
            continue
        seen.add(id(item))
        total += sys.getsizeof(item)
        if isinstance(item, dict):
            pending.extend(item.keys())
            pending.extend(item.values())
        elif isinstance(item, list):
            pending.extend(item)
    return total


def document(unique: bool, count: int = 10_000) -> str:
    return "\n".join(
        f"- {{record-name{'-' + str(i) if unique else ''}: "
        f"record-value{'-' + str(i) if unique else ''}}}"
        for i in range(count)
    )


def main() -> None:
    for unique in (False, True):
        source = document(unique)
        timings = []
        value = None
        for _ in range(11):
            del value
            start = perf_counter()
            value = astral_yaml.loads(source)
            timings.append(perf_counter() - start)
        print(
            f"{'unique' if unique else 'repeated'}: "
            f"{median(timings) * 1000:.3f} ms, "
            f"{retained_bytes(value):,} retained bytes"
        )


if __name__ == "__main__":
    main()
