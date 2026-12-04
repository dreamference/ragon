"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import DocxView, expect, find_output, need_text, run_checker


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "generator_test_sop.docx", errors)
    if path is None:
        return errors
    view = DocxView(path)
    heads = view.headings
    for head in (
        "Purpose",
        "Safety Prerequisites",
        "Test Procedure",
        "Acceptance Thresholds",
        "Escalation",
    ):
        expect(errors, head in heads, f"missing heading {head}")
    order = [
        heads.index(h)
        for h in (
            "Purpose",
            "Safety Prerequisites",
            "Test Procedure",
            "Acceptance Thresholds",
            "Escalation",
        )
        if h in heads
    ]
    expect(errors, order == sorted(order), "headings out of order")
    rows = {r[0]: r[1] for t in view.tables for r in t if len(r) > 1}
    expect(errors, "8 seconds" in rows.get("Transfer Time", ""), "Transfer Time threshold wrong")
    expect(errors, "45" in rows.get("Oil Pressure", ""), "Oil Pressure threshold wrong")
    expect(errors, "60.0" in rows.get("Output Frequency", ""), "Output Frequency threshold wrong")
    need_text(errors, view.full_text, ["4410", "hearing protection", "ATS"], "sop")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
