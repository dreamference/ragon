"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import DocxView, expect, find_output, run_checker


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "incident_report.docx", errors)
    if path is None:
        return errors
    view = DocxView(path)
    for head in ("Overview", "Zone Breakdown"):
        expect(errors, head in view.headings, f"missing heading {head}")
    expect(
        errors,
        any(("8" in p and "37" in p and "14,600" in p) for p in view.paragraphs),
        "Overview must state 8 incidents, 37 hours, $14,600",
    )
    rows = {r[0]: r for t in view.tables for r in t}
    want = {
        "Loading": ("3", "15", "6,300"),
        "North": ("3", "14", "5,600"),
        "South": ("2", "8", "2,700"),
        "Total": ("8", "37", "14,600"),
    }
    for zone, (n, hours, cost) in want.items():
        row = rows.get(zone)
        if row is None:
            errors.append(f"table row {zone} missing")
            continue
        expect(
            errors,
            row[1] == n
            and row[2] == hours
            and row[3].replace("$", "").replace(",", "") == cost.replace(",", ""),
            f"row {zone} has wrong values: {row}",
        )
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
