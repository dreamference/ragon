"""The coverage floors: how a measurement sets them, who is below them, and what may be excepted."""

import json
import re
import subprocess
import sys
import tomllib
from datetime import date
from pathlib import Path

import pytest

from scripts import coverage_gate as gate

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/coverage_gate.py"
ENTRY = {
    "component": '"py:accounts"',
    "rule": '"coverage"',
    "reason": '"runs weekly"',
    "approved": '"release-lead"',
    "issue": "63",
    "expires": "2027-02-01",
}
DAY = date(2027, 1, 20)


def row(name, kind, lines, second, score=None, metric="branches"):
    """One row of the table's JSON, in percent."""
    totals = {"lines": 100, "lines_covered": lines, metric: 100, f"{metric}_covered": second}
    mutation = None if score is None else {"score": score / 100}
    return {"id": name, "class": kind, "totals": totals, "mutation": mutation}


ROWS = [
    row("a", "S", 91, 80, 96),
    row("b", "S", 84, 71, 38, metric="regions"),
    row("c", "S", 79, 66),
    row("d", "S", 62, 40),
    row("e", "P", 59, 33),
    row("f", "T", 5, 5),
    {"id": "g", "class": "P", "totals": None, "mutation": None},
]


def test_floors_are_the_quartile_and_the_median_of_a_class_rounded_down():
    floors = gate.propose(ROWS)
    assert floors["floor"]["S"] == {"lines": 60, "branches": 40, "mutation": 35}
    assert floors["new_code"]["S"] == {"lines": 75, "branches": 65, "mutation": 35}
    assert floors["floor"]["P"] == {"lines": 55, "branches": 30}
    assert "T" not in floors["floor"]


def test_only_a_measured_component_with_a_floor_is_named_below_it():
    floors = {"S": {"lines": 80, "branches": 70, "mutation": 50}, "P": {"lines": 50}}
    assert gate.under(ROWS, floors) == [
        "b: mutation 38.0% (floor 50%)",
        "c: lines 79.0% (floor 80%), branches 66.0% (floor 70%)",
        "d: lines 62.0% (floor 80%), branches 40.0% (floor 70%)",
    ]


@pytest.mark.parametrize(
    ("approved", "day", "blocks"),
    [(True, 6, True), (True, 5, False), (False, 6, False)],
)
def test_blocking_needs_the_day_and_the_approval(approved, day, blocks):
    rules = gate.Gate({}, approved, date(2027, 1, 6), {})
    assert rules.blocking(date(2027, 1, day)) is blocks


def exception(tmp_path, **changes):
    """An exceptions file with one entry; None drops a field."""
    fields = {key: value for key, value in (ENTRY | changes).items() if value is not None}
    path = tmp_path / "exceptions.toml"
    lines = "".join(f"{key} = {value}\n" for key, value in fields.items())
    path.write_text(f"[[exception]]\n{lines}", encoding="utf-8")
    return path


def test_a_complete_exception_counts_until_its_last_day(tmp_path):
    read = gate.read_exceptions(exception(tmp_path), {"py:accounts"}, date(2027, 2, 1))
    assert read == {("py:accounts", "coverage"): "#63: runs weekly"}


@pytest.mark.parametrize(
    ("changes", "message"),
    [
        ({"reason": None}, "no reason"),
        ({"reason": '" "'}, "no reason"),
        ({"approved": None}, "no approved"),
        ({"issue": None}, "no tracker issue"),
        ({"issue": '"63"'}, "no tracker issue"),
        ({"expires": None}, "no day it expires"),
        ({"expires": "2027-01-19"}, "expired on 2027-01-19"),
        ({"component": '"py:nothing"'}, "unknown component"),
        ({"rule": '"all"'}, "the rule is one of"),
    ],
)
def test_an_incomplete_or_expired_exception_is_refused(tmp_path, changes, message):
    with pytest.raises(ValueError, match=message):
        gate.read_exceptions(exception(tmp_path, **changes), {"py:accounts"}, DAY)


def test_the_recorded_files_are_valid():
    registry = tomllib.loads((ROOT / "tests/coverage/components.toml").read_text(encoding="utf-8"))
    names = {name for section in registry.values() for name in section}
    rules = gate.load(gate.FLOORS, gate.EXCEPTIONS, names, gate.today())
    # Two warn-only weeks after the check of a change landed on 2026-12-23.
    assert rules.blocks_from >= date(2027, 1, 6)
    for kind in gate.CLASSES:
        for measure, floor in rules.floors["floor"][kind].items():
            assert floor <= rules.floors["new_code"][kind][measure]


def test_the_command_reads_a_table_and_the_verdict_follows_the_file(tmp_path):
    table = tmp_path / "table.json"
    table.write_text(json.dumps({"components": ROWS}), encoding="utf-8")
    proposed = subprocess.check_output([sys.executable, SCRIPT, "floors", table], text=True)
    floors = tmp_path / "floors.toml"
    for approved, code in (("true", 1), ("false", 0)):
        head = f"approved = {approved}\nblocks_from = 2026-01-01\n\n"
        floors.write_text(head + proposed, encoding="utf-8")
        verdict = subprocess.run(
            [sys.executable, SCRIPT, "verdict", "--floors", floors],
            capture_output=True,
            check=False,
        )
        assert verdict.returncode == code
    low = subprocess.check_output(
        [sys.executable, SCRIPT, "under", table, "--floors", floors], text=True
    )
    assert low == "No component is under its floor.\n"


def test_the_workflow_blocks_through_the_verdict_and_not_by_itself():
    text = (ROOT / ".github/workflows/coverage-change.yml").read_text(encoding="utf-8")
    assert re.search(r"coverage_change\.py --base HEAD\^1 --head HEAD --budget \d+ --gate\n", text)
    after = text.split("- name: Block the change once blocking has started", 1)[1]
    assert "if: steps.compare.outcome != 'success'" in after
    assert "run: python scripts/coverage_gate.py verdict" in after
    assert "continue-on-error" not in after
