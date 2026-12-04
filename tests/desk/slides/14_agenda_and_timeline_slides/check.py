"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from typing import Any

from tests.desk._checklib import PptxView, expect, resolve_output, run_checker

DATES = [
    ("2 March 2026", "Kickoff"),
    ("30 March 2026", "Requirements approved"),
    ("14 April 2026", "Design sign-off"),
    ("11 May 2026", "User testing complete"),
    ("20 May 2026", "Go-live"),
    ("17 June 2026", "Post-launch review"),
]


def monotone(keys: list[tuple]) -> bool:
    return all(keys[i] < keys[i + 1] for i in range(len(keys) - 1))


def locate(slide: Any, date: str, name: str, errors: list[str]) -> tuple[int, int, int, int] | None:
    for n, sh in enumerate(slide.shapes):
        text = sh.text_frame.text if sh.has_text_frame else ""
        if date in text:
            expect(errors, name in text, f"{date} is not shown with {name!r}")
            return (n, int(sh.left or 0), int(sh.top or 0), text.index(date))
    errors.append(f"timeline lacks the date {date}")
    return None


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    out = resolve_output(workdir, "project_timeline.pptx")
    if out is None:
        return ["missing output file project_timeline.pptx"]
    v = PptxView(out)
    expect(
        errors,
        v.slide_count >= 2,
        f"expected an agenda and a timeline slide, found {v.slide_count} slides",
    )
    titles = [v.slide_title(i).lower() for i in range(v.slide_count)]
    agenda = next((i for i, t in enumerate(titles) if "agenda" in t), None)
    timeline = next((i for i, t in enumerate(titles) if "timeline" in t), None)
    expect(errors, agenda is not None, "no slide titled Agenda")
    expect(errors, timeline is not None, "no slide titled Timeline")
    if agenda is None or timeline is None:
        return errors
    for _, name in DATES:
        expect(errors, name in v.slide_text(agenda), f"agenda lacks {name!r}")
    slide = v.prs.slides[timeline]
    found = [locate(slide, d, n, errors) for d, n in DATES]
    places = [p for p in found if p is not None]
    if len(places) == len(DATES):
        by_order = [(p[0], p[3]) for p in places]
        by_left = [(p[1], p[2], p[3]) for p in places]
        by_top = [(p[2], p[1], p[3]) for p in places]
        in_order = monotone(by_order) or monotone(by_left) or monotone(by_top)
        expect(errors, in_order, "timeline dates are not in date order, earliest first")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
