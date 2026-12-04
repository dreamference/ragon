"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import PptxView, expect, resolve_output, run_checker

NEW = ["$1.35M", "362", "3.6%", "877", "4.6", "93%", "Headcount: 58"]
OLD = ["1.20", "340", "4.1%", "812", "5.2", "91%"]


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    out = resolve_output(workdir, "kpi_deck_updated.pptx")
    if out is None:
        return ["missing output file kpi_deck_updated.pptx"]
    v = PptxView(out)
    expect(errors, v.slide_count == 3, f"expected 3 slides, found {v.slide_count}")
    text = v.full_text
    for item in NEW:
        expect(errors, item in text, f"new figure {item!r} is missing")
    for item in OLD:
        expect(errors, item not in text, f"old figure {item!r} is still there")
    if v.slide_count == 3:
        rows = {r[0]: r for t in v.slide_tables(2) for r in t}
        expect(
            errors,
            rows.get("Tickets closed", ["", ""])[1] == "877",
            "table row Tickets closed should be 877",
        )
        expect(
            errors,
            rows.get("Average response (hours)", ["", ""])[1] == "4.6",
            "table row Average response should be 4.6",
        )
        expect(
            errors,
            rows.get("Satisfaction", ["", ""])[1] == "93%",
            "table row Satisfaction should be 93%",
        )
        expect(
            errors,
            "Active customers: 362" in v.slide_text(1),
            "slide 2 should read Active customers: 362",
        )
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
