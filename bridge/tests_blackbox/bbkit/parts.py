"""The suite cut in parts for separate machines (`BB_PART=2/4`: the second of four; .github/workflows/tests.yml).
Every part collects the whole suite and keeps its files: each file is in exactly one part, whatever it is."""
from __future__ import annotations

from typing import Dict, Iterable, Set


def files_of(part: str, files: Iterable[str], seconds: Dict[str, float]) -> Set[str]:
    """The files of `part` ("2/4"): the longest first, each to the part with the least so far. A file without a
    duration counts as an average one."""
    number, _, count = part.partition("/")
    k, n = int(number), int(count)
    if not 1 <= k <= n:
        raise ValueError(f"BB_PART={part}: <part>/<parts>, from 1")
    average = sum(seconds.values()) / len(seconds) if seconds else 1.0
    load = [0.0] * n
    mine = set()
    for file in sorted(set(files), key=lambda f: (-seconds.get(f, average), f)):
        lightest = load.index(min(load))
        load[lightest] += seconds.get(file, average)
        if lightest == k - 1:
            mine.add(file)
    return mine
