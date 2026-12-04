"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import PptxView, expect, resolve_output, run_checker

EXPECTED = [
    "Sales Update",
    "Pipeline",
    "Wins",
    "Customer Support",
    "Support Update",
    "Ticket Volumes",
    "Satisfaction",
]


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    out = resolve_output(workdir, "combined_update.pptx")
    if out is None:
        return ["missing output file combined_update.pptx"]
    v = PptxView(out)
    titles = [v.slide_title(i) for i in range(v.slide_count)]
    expect(errors, titles == EXPECTED, f"slide titles are {titles}, expected {EXPECTED}")
    if v.slide_count == 7:
        for i, fact in [
            (1, "42 open deals"),
            (2, "Five new accounts"),
            (5, "1,840 tickets"),
            (6, "Score 4.6 of 5"),
        ]:
            expect(errors, fact in v.slide_text(i), f"slide {i + 1} lacks {fact!r}")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
