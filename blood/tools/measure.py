"""Runs the Rust and the Blood program in turns and prints how long each piece of work takes.

python blood/tools/measure.py INPUTS ROUNDS PROGRAM... [-- NAME...]

The last program is compared with all others. A piece of work is done three times per round. The
fastest of the three counts, because other programs can only make it slower, and then the median
of all rounds.
"""

import json
import statistics
import subprocess
import sys
from pathlib import Path


def measure(program: str, inputs: str, names: list[str]) -> dict[str, float]:
    command = [program, "bench", inputs, "3", *names]
    # Other programs on the computer should get in the way as little as possible.
    flags = getattr(subprocess, "HIGH_PRIORITY_CLASS", 0)
    result = subprocess.run(command, capture_output=True, text=True, check=True, creationflags=flags)
    lines = result.stdout.splitlines()
    parts = [line.split("\t") for line in lines]
    return {name: min(float(t) for t in times) for name, *times in parts}


def readable(ns: float) -> str:
    for unit, size in (("s", 1e9), ("ms", 1e6), ("µs", 1e3)):
        if ns >= size:
            return f"{ns / size:.3g} {unit}" if ns < 1000 * size else f"{ns / size:.0f} {unit}"
    return f"{ns:.0f} ns"


def main() -> None:
    sys.stdout.reconfigure(encoding="utf-8")
    arguments = sys.argv[1:]
    names = []
    if "--" in arguments:
        at = arguments.index("--")
        arguments, names = arguments[:at], arguments[at + 1 :]
    inputs, rounds, *programs = arguments
    taken: list[dict[str, list[float]]] = [{} for _ in programs]
    for n in range(int(rounds)):
        # Everybody is first equally often.
        order = [(n + i) % len(programs) for i in range(len(programs))]
        for i in order:
            for name, ns in measure(programs[i], inputs, names).items():
                taken[i].setdefault(name, []).append(ns)
        print(f"round {n + 1} of {rounds}", file=sys.stderr, flush=True)

    titles = [Path(p).stem for p in programs]
    faster = [f"{t} / {titles[-1]}" for t in titles[:-1]]
    print("| " + " | ".join(["work", *titles, *faster, "spread"]) + " |")
    print("|---" * (2 + len(titles) + len(faster)) + "|")
    ratios: list[list[float]] = [[] for _ in faster]
    for name in taken[0]:
        middle = [statistics.median(t[name]) for t in taken]
        for i, m in enumerate(middle[:-1]):
            ratios[i].append(m / middle[-1])
        # Half of the rounds lie within this distance of each other.
        spread = max(
            (q[2] - q[0]) / m
            for q, m in ((statistics.quantiles(t[name], n=4), m) for t, m in zip(taken, middle))
        )
        cells = [*map(readable, middle), *(f"{r[-1]:.2f}" for r in ratios), f"{spread:.0%}"]
        print("| " + " | ".join([name, *cells]) + " |")
    means = [f"{statistics.geometric_mean(r):.2f}" for r in ratios]
    print("| " + " | ".join(["all together", *[""] * len(titles), *means, ""]) + " |")
    Path(inputs).with_name("times.json").write_text(json.dumps(dict(zip(titles, taken))))


if __name__ == "__main__":
    main()
