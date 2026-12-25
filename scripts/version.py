"""The version is written in several files. This changes or compares all of them.

python scripts/version.py 0.2.0
python scripts/version.py --check 0.2.0
"""

import argparse
import re
import sys
from pathlib import Path

ROOT = Path(__file__).parents[1]
CRATES = ("rustycut", "rustycut-app", "rustycut-cli", "rustycut-ui")
PLACES = {
    "Cargo.toml": r'(?m)^version = "(.+)"$',
    # Without it, the phone apps would keep an old version.
    "crates/rustycut-app/tauri.conf.json": r'(?m)^  "version": "(.+)",$',
    "backend/pyproject.toml": r'(?m)^version = "(.+)"$',
    "backend/rustycut_server/__init__.py": r'__version__ = "(.+)"',
    "Cargo.lock": rf'(?m)^name = "(?:{"|".join(CRATES)})"\nversion = "(.+)"$',
}


def main() -> None:
    parser = argparse.ArgumentParser(description="Sets the version everywhere.")
    parser.add_argument("version", help="for example 0.2.0")
    parser.add_argument("--check", action="store_true", help="only compare")
    options = parser.parse_args()
    if not re.fullmatch(r"\d+\.\d+\.\d+", options.version):
        sys.exit(f"{options.version} is not a version like 0.2.0")
    wrong = []
    for name, pattern in PLACES.items():
        text = (ROOT / name).read_text(encoding="utf-8")
        found = re.findall(pattern, text)
        if not found:
            sys.exit(f"{name} contains no version")
        wrong += [f"{name} has {v}" for v in sorted(set(found)) if v != options.version]
        if not options.check:

            def replace(match: re.Match) -> str:
                return match[0].replace(f'"{match[1]}"', f'"{options.version}"')

            text = re.sub(pattern, replace, text)
            (ROOT / name).write_text(text, encoding="utf-8", newline="\n")
    if options.check and wrong:
        sys.exit(f"Expected {options.version}, but " + ", ".join(wrong))


if __name__ == "__main__":
    main()
