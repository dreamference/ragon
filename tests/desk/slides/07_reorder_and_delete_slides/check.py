"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import PptxView, expect, resolve_output, run_checker

ORDER = ["Q3 Review", "Highlights", "Customer Wins", "Sales by Region", "Hiring Plan", "Next Steps"]
BODY = {
    "Q3 Review": "Prepared for the leadership team",
    "Highlights": "Revenue up 8%",
    "Customer Wins": "Three enterprise contracts",
    "Sales by Region": "North strongest",
    "Hiring Plan": "Five roles open",
    "Next Steps": "Finalise budget",
}
NOTES = {
    "Q3 Review": "Open with the one-line summary.",
    "Highlights": "Mention the new regions.",
    "Customer Wins": "Name the sponsors.",
    "Sales by Region": "Show the regional split.",
    "Hiring Plan": "Ask for approvals.",
    "Next Steps": "Close with owners.",
}


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    out = resolve_output(workdir, "review_final.pptx")
    if out is None:
        return ["missing output file review_final.pptx"]
    v = PptxView(out)
    titles = [v.slide_title(i) for i in range(v.slide_count)]
    expect(errors, titles == ORDER, f"slide titles are {titles}, expected {ORDER}")
    for i, title in enumerate(titles):
        if title in BODY:
            expect(errors, BODY[title] in v.slide_text(i), f"slide {title!r} lost its text")
            expect(
                errors, NOTES[title] in v.slide_notes(i), f"slide {title!r} lost its speaker notes"
            )
    expect(
        errors,
        "Draft Risks" not in v.full_text and "Old Pricing" not in v.full_text,
        "a slide that should be deleted is still there",
    )
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
