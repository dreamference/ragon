"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import PptxView, expect, resolve_output, run_checker

TITLES = ["Welcome", "Your First Week", "IT Accounts and Access", "Safety Basics", "Who to Ask"]
NOTES = [
    "9 a.m. start time",
    "Friday check-in is with their line manager",
    "resets passwords within 30 minutes",
    "assembly point in the car park",
    "extension 4410",
]


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    out = resolve_output(workdir, "onboarding_with_notes.pptx")
    if out is None:
        return ["missing output file onboarding_with_notes.pptx"]
    v = PptxView(out)
    expect(errors, v.slide_count == 5, f"expected 5 slides, found {v.slide_count}")
    if v.slide_count != 5:
        return errors
    for i in range(5):
        expect(
            errors,
            v.slide_title(i) == TITLES[i],
            f"slide {i + 1} title changed: {v.slide_title(i)!r}",
        )
        expect(errors, NOTES[i] in v.slide_notes(i), f"slide {i + 1} notes lack {NOTES[i]!r}")
        for j in range(5):
            if j != i:
                expect(
                    errors,
                    NOTES[j] not in v.slide_notes(i),
                    f"slide {i + 1} holds the notes of slide {j + 1}",
                )
    expect(errors, "Badge and door access" in v.slide_text(2), "slide 3 body text was lost")
    expect(errors, "The HR desk" in v.slide_text(4), "slide 5 body text was lost")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
