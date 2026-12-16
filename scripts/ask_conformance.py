#!/usr/bin/env python3
"""Score Ask Ragon conformance observations and print the per-platform table.

The drivers write one JSON observation per line (see `tests/ask_conformance.py` for the
fields). Every line counts, so give the files of every run, repeats included. Exit status 0
means every platform and surface asked for with `--require` is at 100 % with no wrong action
and no leak.

    python scripts/ask_conformance.py run1.jsonl --require linux:desktop --require linux:phone

`commands VALUES.json` writes the driver's input for every case, from the seed's values.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "tests"))

import ask_conformance as conformance


def main(argv: list[str] | None = None) -> int:
    """Judge the files, print the table and fail unless every required row ships."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("observations", nargs="+", type=Path)
    parser.add_argument(
        "--require",
        action="append",
        required=True,
        metavar="PLATFORM:SURFACE",
        choices=[f"{p}:{s}" for p in conformance.PLATFORMS for s in conformance.SURFACES],
    )
    given = sys.argv[1:] if argv is None else argv
    if given[:1] == ["commands"]:
        values = json.loads(Path(given[1]).read_text(encoding="utf-8"))
        for command in conformance.commands(conformance.load_cases(), values):
            sys.stdout.write(json.dumps(command) + "\n")
        return 0
    args = parser.parse_args(given)
    cases = conformance.load_cases()
    by_id = {case["id"]: case for case in cases}
    actions = conformance.catalogue()
    verdicts = [
        conformance.judge(by_id[seen["case"]], seen, actions)
        for path in args.observations
        for line in path.read_text(encoding="utf-8").splitlines()
        if line.strip()
        for seen in (json.loads(line),)
    ]
    rows = conformance.summarize(cases, verdicts)
    sys.stdout.write(conformance.table(rows))
    for verdict in verdicts:
        if not verdict["passed"]:
            sys.stdout.write(json.dumps(verdict) + "\n")
    shipping = {f"{row['platform']}:{row['surface']}" for row in rows if row["ship"]}
    return 0 if set(args.require) <= shipping else 1


if __name__ == "__main__":
    sys.exit(main())
