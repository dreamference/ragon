#!/usr/bin/env python3
"""Score Ask Ragon conformance observations and print the per-platform table.

The drivers write one JSON observation per line (see `tests/ask_conformance.py` for the
fields). Every line counts, so give the files of every run, repeats included. Exit status 0
means every platform and surface asked for with `--require` is at 100 % with no wrong action
and no leak in every mode the files hold for it (advisor and acting are judged apart; one
mode's green run never stands in for the other's red or incomplete one). `PLATFORM:SURFACE:MODE`
also requires that mode's run to be there.

    python scripts/ask_conformance.py run1.jsonl --require linux:desktop --require linux:phone:advisor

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
        metavar="PLATFORM:SURFACE[:MODE]",
        choices=[
            f"{p}:{s}{m}"
            for p in conformance.PLATFORMS
            for s in conformance.SURFACES
            for m in ("", *(f":{mode}" for mode in conformance.MODES))
        ],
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
    for row in rows:
        faults = " ".join(row["rig_fault"]) or "-"
        sys.stdout.write(
            f"Rig faults ({row['platform']} / {row['surface']}) "
            f"{row['rig_fault_attempts']} attempts, rows {faults}\n"
        )
    for verdict in verdicts:
        unscored = verdict["rig_fault"] or verdict["product_gap"] or verdict.get("left_out")
        if not (verdict["passed"] or unscored):
            sys.stdout.write(json.dumps(verdict) + "\n")
    return 0 if all(_ships(rows, required) for required in args.require) else 1


def _ships(rows: list[dict], required: str) -> bool:
    """Every mode run on that platform and surface ships (or the one named), and one was run."""
    platform, surface, *mode = required.split(":")
    mine = [row for row in rows if (row["platform"], row["surface"]) == (platform, surface)]
    if mode:
        mine = [row for row in mine if row["mode"] == mode[0]]
    return bool(mine) and all(row["ship"] for row in mine)


if __name__ == "__main__":
    sys.exit(main())
