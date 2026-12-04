"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import PptxView, expect, resolve_output, run_checker

OUTLINE = [
    (
        "Why We Are Doing This",
        [
            "Orders arrive in three different formats",
            "Manual entry costs 20 hours a week",
            "Errors reach customers",
        ],
    ),
    (
        "Scope",
        [
            "Order intake for all regions",
            "Reporting for finance",
            "Not included: the invoicing system",
        ],
    ),
    ("Timeline", ["Design in April", "Build in May and June", "Go-live in July"]),
    ("Team and Roles", ["Project manager", "Two analysts", "One finance reviewer"]),
    ("Risks", ["Key staff on leave in summer", "Late data from regional offices"]),
    ("Next Steps", ["Approve the budget", "Name the project sponsor", "Book the kickoff meeting"]),
]


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    out = resolve_output(workdir, "kickoff_deck.pptx")
    if out is None:
        return ["missing output file kickoff_deck.pptx"]
    v = PptxView(out)
    expect(
        errors, v.slide_count == 6, f"expected 6 slides (one per heading), found {v.slide_count}"
    )
    for i, (title, bullets) in enumerate(OUTLINE):
        if i >= v.slide_count:
            break
        expect(
            errors,
            v.slide_title(i) == title,
            f"slide {i + 1} title is {v.slide_title(i)!r}, expected {title!r}",
        )
        text = v.slide_text(i)
        for b in bullets:
            expect(errors, b in text, f"slide {i + 1} lacks bullet {b!r}")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
