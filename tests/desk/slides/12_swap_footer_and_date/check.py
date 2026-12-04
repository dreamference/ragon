"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import PptxView, expect, resolve_output, run_checker


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    out = resolve_output(workdir, "planning_deck_updated.pptx")
    if out is None:
        return ["missing output file planning_deck_updated.pptx"]
    v = PptxView(out)
    expect(errors, v.slide_count == 5, f"expected 5 slides, found {v.slide_count}")
    titles = ["Annual Planning", "Goals", "Budget", "Risks", "Decisions Needed"]
    for i in range(v.slide_count):
        text = v.slide_text(i)
        expect(errors, "Example Ltd | Internal use" in text, f"slide {i + 1} lacks the new footer")
        expect(errors, "15 June 2026" in text, f"slide {i + 1} lacks the new date")
        expect(errors, "Confidential" not in text, f"slide {i + 1} still says Confidential")
        expect(errors, "12 March 2026" not in text, f"slide {i + 1} still has the old date")
        if i < len(titles):
            expect(errors, v.slide_title(i) == titles[i], f"slide {i + 1} title changed")
    if v.slide_count == 5:
        expect(errors, "Hiring: 6 roles" in v.slide_text(2), "slide 3 body text changed")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
