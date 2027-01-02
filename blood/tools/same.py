"""Compares the results that the Rust and the Blood program wrote down.

python blood/tools/same.py RUST_RESULTS BLOOD_RESULTS
"""

import re
import struct
import sys
from pathlib import Path

NUMBER = re.compile(r"-?\d+(?:\.\d+)?(?:[eE][-+]?\d+)?")
# Both use their own versions of sin, exp and pow, whose last digits differ.
CLOSE = 1e-9


def numbers(a: list[float], b: list[float], close: float) -> tuple[bool, str]:
    different = [abs(x - y) for x, y in zip(a, b) if x != y]
    off = max((abs(x - y) / max(1.0, abs(x), abs(y)) for x, y in zip(a, b)), default=0.0)
    if len(a) != len(b):
        return False, f"{len(a)} and {len(b)} numbers"
    return off <= close, f"{len(different)} of {len(a)} numbers differ, by {off:.1e} at most"


def compare(a: Path, b: Path) -> tuple[bool, str]:
    x, y = a.read_bytes(), b.read_bytes()
    if x == y:
        return True, "the same bytes"
    if a.suffix == ".f64":
        values = [struct.unpack(f"<{len(v) // 8}d", v) for v in (x, y)]
        return numbers(list(values[0]), list(values[1]), CLOSE)
    if a.suffix == ".txt":
        x, y = x.decode(), y.decode()
        if NUMBER.sub("#", x) != NUMBER.sub("#", y):
            return False, "different text"
        return numbers(*([float(n) for n in NUMBER.findall(t)] for t in (x, y)), 2e-5)
    if len(x) != len(y):
        return False, f"{len(x)} and {len(y)} bytes"
    if "sound" in a.name:
        values = [list(struct.unpack(f"<{len(v) // 4}f", v)) for v in (x, y)]
        return numbers(*values, 1e-6)
    off = [abs(p - q) for p, q in zip(x, y) if p != q]
    return max(off) <= 1, f"{len(off)} of {len(x)} bytes differ, by {max(off)} at most"


def main() -> int:
    rust, blood = Path(sys.argv[1]), Path(sys.argv[2])
    files = sorted(p.name for p in rust.iterdir())
    good = files == sorted(p.name for p in blood.iterdir())
    if not good:
        print("The programs wrote different files.")
    for name in files:
        if (blood / name).exists():
            same, how = compare(rust / name, blood / name)
            good &= same
            print(f"{'ok ' if same else 'BAD'}  {name}: {how}")
    return 0 if good else 1


if __name__ == "__main__":
    sys.exit(main())
