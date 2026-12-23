"""Floors, exceptions and the start of blocking for the coverage numbers (tracker #63).

`floors TABLE.json` prints the floors a full measurement gives, by the rule of the specification:
per class of component, the floor is the 25th percentile of its components and the floor for new
code their median, both rounded down to a multiple of 5. `under TABLE.json` names every component
below its floor. TABLE.json is the output of `scripts/coverage.py table --json`. `verdict` exits 1
when blocking has started: the workflow asks it after a comparison that did not end well.

`scripts/coverage_change.py --gate` reads the same two files for a pull request.
"""

import argparse
import json
import math
import sys
import tomllib
from dataclasses import dataclass
from datetime import UTC, date, datetime
from pathlib import Path
from typing import Final

ROOT: Final = Path(__file__).resolve().parents[1]
FLOORS: Final = ROOT / "tests/coverage/floors.toml"
EXCEPTIONS: Final = ROOT / "tests/coverage/exceptions.toml"
LINES: Final = "lines"
# Rust's stable toolchain counts regions in place of branches; both are held to this floor.
BRANCHES: Final = "branches"
REGIONS: Final = "regions"
MUTATION: Final = "mutation"
MEASURES: Final = (LINES, BRANCHES, MUTATION)
SAFETY: Final = "S"
PRODUCT: Final = "P"
CLASSES: Final = (SAFETY, PRODUCT)
COMPONENT_FLOOR: Final = "floor"
NEW_CODE_FLOOR: Final = "new_code"
COVERAGE_RULE: Final = "coverage"
MUTATION_RULE: Final = "mutation"
RULES: Final = {COVERAGE_RULE, MUTATION_RULE}
STEP: Final = 5
PERCENT: Final = 100
PROPOSE: Final = "floors"
UNDER: Final = "under"
VERDICT: Final = "verdict"


@dataclass(frozen=True)
class Gate:
    """The floors by class and measure, the day blocking starts, and the live exceptions."""

    floors: dict[str, dict[str, dict[str, int]]]
    approved: bool
    blocks_from: date
    exceptions: dict[tuple[str, str], str]

    def blocking(self, today: date) -> bool:
        """Whether a lowered number blocks: the warn-only weeks are over and the floors approved."""
        return self.approved and today >= self.blocks_from

    def new_code_floors(self, kinds: dict[str, str]) -> dict[str, int]:
        """The percentage a component's added lines and branches together must reach."""
        rows = self.floors[NEW_CODE_FLOOR]
        return {
            name: min(rows[kind][LINES], rows[kind][BRANCHES])
            for name, kind in kinds.items()
            if kind in rows
        }

    def waiting(self) -> str:
        """When blocking starts, in words."""
        approval = "" if self.approved else ", once the floors are approved"
        return f"from {self.blocks_from}{approval}"


def today() -> date:
    """The current day in UTC."""
    return datetime.now(UTC).date()


def read_floors(path: Path) -> tuple[dict[str, dict[str, dict[str, int]]], bool, date]:
    """Read the floors file, refusing a missing class or a number that is no percentage."""
    data = tomllib.loads(path.read_text(encoding="utf-8"))
    floors: dict[str, dict[str, dict[str, int]]] = {}
    for level in (COMPONENT_FLOOR, NEW_CODE_FLOOR):
        floors[level] = {}
        for kind in CLASSES:
            row = data[level][kind]
            if set(row) - set(MEASURES) or not {LINES, BRANCHES} <= set(row):
                raise ValueError(f"{level}.{kind} needs {LINES} and {BRANCHES}")
            if any(type(value) is not int or not 0 <= value <= PERCENT for value in row.values()):
                raise ValueError(f"{level}.{kind} holds a number that is no percentage")
            floors[level][kind] = row
    if type(data["approved"]) is not bool or type(data["blocks_from"]) is not date:
        raise ValueError("approved must be true or false and blocks_from a date")
    return floors, data["approved"], data["blocks_from"]


def read_exceptions(path: Path, components: set[str], day: date) -> dict[tuple[str, str], str]:
    """Read the exceptions, refusing one without reason, issue, approval or a day still to come."""
    result = {}
    for entry in tomllib.loads(path.read_text(encoding="utf-8")).get("exception", []):
        name, rule = entry.get("component"), entry.get("rule")
        if name not in components:
            raise ValueError(f"exception for the unknown component {name}")
        if rule not in RULES:
            raise ValueError(f"exception for {name}: the rule is one of {', '.join(sorted(RULES))}")
        for key in ("reason", "approved"):
            if not isinstance(entry.get(key), str) or not entry[key].strip():
                raise ValueError(f"exception for {name}: no {key}")
        if type(entry.get("issue")) is not int or entry["issue"] < 1:
            raise ValueError(f"exception for {name}: no tracker issue")
        if type(entry.get("expires")) is not date:
            raise ValueError(f"exception for {name}: no day it expires")
        if entry["expires"] < day:
            raise ValueError(f"exception for {name} expired on {entry['expires']}")
        if (name, rule) in result:
            raise ValueError(f"two exceptions for {name}, {rule}")
        result[name, rule] = f"#{entry['issue']}: {entry['reason'].strip()}"
    return result


def load(floors_file: Path, exceptions_file: Path, components: set[str], day: date) -> Gate:
    """Read the floors and the exceptions."""
    floors, approved, blocks_from = read_floors(floors_file)
    return Gate(floors, approved, blocks_from, read_exceptions(exceptions_file, components, day))


def shares(row: dict) -> dict[str, float]:
    """The measured percentages of one table row; an unmeasured one is left out."""
    totals = row["totals"] or {}
    found = {}
    second = REGIONS if REGIONS in totals else BRANCHES
    for measure, key in ((LINES, LINES), (BRANCHES, second)):
        if totals.get(key):
            found[measure] = 100 * totals[f"{key}_covered"] / totals[key]
    mutation = row["mutation"]
    if mutation and mutation["score"] is not None:
        found[MUTATION] = 100 * mutation["score"]
    return found


def percentile(values: list[float], share: float) -> float:
    """The nearest-rank percentile: always a value some component really has."""
    return sorted(values)[max(math.ceil(share * len(values)), 1) - 1]


def propose(rows: list[dict]) -> dict[str, dict[str, dict[str, int]]]:
    """The floors a measurement gives; a measure no component of a class has gets none."""
    result: dict[str, dict[str, dict[str, int]]] = {}
    for level, share in ((COMPONENT_FLOOR, 0.25), (NEW_CODE_FLOOR, 0.5)):
        result[level] = {}
        for kind in CLASSES:
            measured = [shares(row) for row in rows if row["class"] == kind]
            result[level][kind] = {
                measure: int(percentile(values, share) // STEP) * STEP
                for measure in MEASURES
                if (values := [found[measure] for found in measured if measure in found])
            }
    return result


def under(rows: list[dict], floors: dict[str, dict[str, int]]) -> list[str]:
    """One line per component below a floor of its class."""
    lines = []
    for row in rows:
        found = shares(row)
        low = [
            f"{measure} {found[measure]:.1f}% (floor {floor}%)"
            for measure, floor in floors.get(row["class"], {}).items()
            if measure in found and found[measure] < floor
        ]
        if low:
            lines.append(f"{row['id']}: {', '.join(low)}")
    return lines


def write_floors(floors: dict[str, dict[str, dict[str, int]]]) -> None:
    """Print floors as the TOML tables of the floors file."""
    for level, kinds in floors.items():
        for kind, row in kinds.items():
            sys.stdout.write(f"[{level}.{kind}]\n")
            sys.stdout.writelines(f"{measure} = {value}\n" for measure, value in row.items())
            sys.stdout.write("\n")


def main() -> None:
    """Print the proposed floors, or the components under the recorded ones."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=(PROPOSE, UNDER, VERDICT))
    parser.add_argument(
        "table", type=Path, nargs="?", help="output of scripts/coverage.py table --json"
    )
    parser.add_argument("--floors", type=Path, default=FLOORS)
    args = parser.parse_args()
    if args.command == VERDICT:
        gate = Gate(*read_floors(args.floors), {})
        if gate.blocking(today()):
            sys.exit("The coverage check blocks this change; the comparison above says why.")
        sys.stdout.write(f"The coverage check only warns; it blocks {gate.waiting()}.\n")
        return
    if args.table is None:
        parser.error(f"{args.command} needs a table")
    rows = json.loads(args.table.read_text(encoding="utf-8"))["components"]
    if args.command == PROPOSE:
        write_floors(propose(rows))
        return
    low = under(rows, read_floors(args.floors)[0][COMPONENT_FLOOR])
    sys.stdout.write("".join(f"{line}\n" for line in low) or "No component is under its floor.\n")


if __name__ == "__main__":
    main()
