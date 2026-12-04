"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import DocxView, expect, find_output, need_text, run_checker


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "travel_policy_v2.docx", errors)
    if path is None:
        return errors
    view = DocxView(path)
    text = view.full_text
    need_text(
        errors,
        text,
        [
            "Version 2.0",
            "14 days",
            "$70",
            "$220",
            "$0.68",
            "$30",
            "10 business days",
            "3. Approval Workflow",
            "1. Advance Booking",
        ],
        "policy",
    )
    for old in ("$60", "$180", "$0.60", "$25", "Version 1.0", "7 days", "5 business days"):
        expect(errors, old not in text, f"old value {old} still present")
    rows = {r[0]: r[1] for t in view.tables for r in t if len(r) > 1}
    expect(
        errors,
        rows.get("Daily Meals") == "$70" and rows.get("Hotel Lodging (Nightly)") == "$220",
        "reimbursement table not updated",
    )
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
