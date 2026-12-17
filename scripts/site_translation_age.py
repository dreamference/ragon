#!/usr/bin/env python3
"""Turn red when a site string stays untranslated for more than 48 hours (owner rule R67, 2026-12-01).

The site deploys in English and is translated within 48 hours by our own model. An *untranslated*
string is a key of a section's English file (``website/i18n/next/<section>/en.json``) or of its
pending English copy (``website/src/next/pending/<section>.json``) that some language file of the
section lacks. Its age counts from the commit that first added the key; a key not committed yet
has age zero.

    python3 scripts/site_translation_age.py [--max-hours 48] [--root DIR]

Exit 0 when nothing is older than the limit, 1 with one line per late string otherwise. Standard
library only; ``git`` gives the dates.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import time
from pathlib import Path
from typing import Final

DEFAULT_ROOT: Final[Path] = Path(__file__).resolve().parent.parent
MAX_HOURS: Final[float] = 48.0
ENGLISH: Final[str] = "en"
ADDED_KEY: Final[re.Pattern[str]] = re.compile(r'^\+\s*("(?:[^"\\]|\\.)*")\s*:')
SECONDS_PER_HOUR: Final[int] = 3600


def first_added(root: Path, relative: str) -> dict[str, int]:
    """Return, for each key of a JSON file, the commit time (epoch seconds) that first added it."""
    result = subprocess.run(
        ["git", "log", "--reverse", "-p", "--format=COMMIT %ct", "--", relative],
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
    )
    when = 0
    added: dict[str, int] = {}
    for line in result.stdout.splitlines():
        if line.startswith("COMMIT "):
            when = int(line[7:])
            continue
        match = ADDED_KEY.match(line)
        if match:
            added.setdefault(json.loads(match.group(1)), when)
    return added


def _section_untranslated(
    root: Path, section_dir: Path, now: float
) -> list[tuple[str, str, float]]:
    """Return (section, key, age in hours) for the keys this section's languages lack."""
    section = section_dir.name
    english_file = section_dir / f"{ENGLISH}.json"
    sources = {english_file: json.loads(english_file.read_text(encoding="utf-8"))}
    pending = root / "website" / "src" / "next" / "pending" / f"{section}.json"
    if pending.is_file():
        sources[pending] = json.loads(pending.read_text(encoding="utf-8"))
    languages = [
        json.loads(f.read_text(encoding="utf-8"))
        for f in sorted(section_dir.glob("*.json"))
        if f.stem != ENGLISH
    ]
    late: list[tuple[str, str, float]] = []
    for source, strings in sources.items():
        dates = first_added(root, source.relative_to(root).as_posix())
        for key in strings:
            if all(key in language for language in languages) and languages:
                continue
            added = dates.get(key)
            age = 0.0 if added is None else max(0.0, (now - added) / SECONDS_PER_HOUR)
            late.append((section, key, age))
    return late


def untranslated(root: Path, now: float) -> list[tuple[str, str, float]]:
    """Return (section, key, age in hours) for every key some language of its section lacks."""
    i18n = root / "website" / "i18n" / "next"
    late: list[tuple[str, str, float]] = []
    for section_dir in sorted(p for p in i18n.iterdir() if p.is_dir()):
        late.extend(_section_untranslated(root, section_dir, now))
    return late


def main(argv: list[str] | None = None) -> int:
    """Print the strings untranslated for longer than the limit; exit 1 when there are any."""
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--max-hours", type=float, default=MAX_HOURS)
    parser.add_argument("--root", type=Path, default=DEFAULT_ROOT)
    args = parser.parse_args(argv)
    late = [(s, k, a) for s, k, a in untranslated(args.root, time.time()) if a > args.max_hours]
    for section, key, age in sorted(late, key=lambda row: -row[2]):
        print(f"untranslated {age:.0f} h: {section} {key}")  # noqa: T201 - the report
    return 1 if late else 0


if __name__ == "__main__":
    sys.exit(main())
