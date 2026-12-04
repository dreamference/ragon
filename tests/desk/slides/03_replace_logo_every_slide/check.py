"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

import hashlib

from tests.desk._checklib import PptxView, expect, resolve_output, run_checker

TITLES = ["Q1 Plan", "Customers", "Roadmap", "Thank You"]


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    out = resolve_output(workdir, "brand_deck_new.pptx")
    if out is None:
        return ["missing output file brand_deck_new.pptx"]
    new_file = workdir / "new_logo.png"
    old_deck = workdir / "brand_deck.pptx"
    if not new_file.is_file() or not old_deck.is_file():
        return ["the input files new_logo.png and brand_deck.pptx are gone from the folder"]
    new_sha = hashlib.sha256(new_file.read_bytes()).hexdigest()
    old_pics = PptxView(old_deck).slide_pictures(0)
    old_sha = old_pics[0]["sha256"]
    expect(errors, old_sha != new_sha, "input logos are identical")
    v = PptxView(out)
    expect(errors, v.slide_count == 4, f"expected 4 slides, found {v.slide_count}")
    for i in range(v.slide_count):
        shas = [p["sha256"] for p in v.slide_pictures(i)]
        expect(errors, new_sha in shas, f"slide {i + 1} does not show the new logo")
        expect(errors, old_sha not in shas, f"slide {i + 1} still has the old logo")
        expect(
            errors,
            len(shas) == 1,
            f"slide {i + 1} should have exactly one picture, has {len(shas)}",
        )
        if i < len(TITLES):
            expect(
                errors,
                v.slide_title(i) == TITLES[i],
                f"slide {i + 1} title changed: {v.slide_title(i)!r}",
            )
    if v.slide_count == 4:
        expect(errors, "Renewal rate 91%" in v.slide_text(1), "slide 2 text changed")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
