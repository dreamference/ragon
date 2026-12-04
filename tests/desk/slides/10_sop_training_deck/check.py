"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import PptxView, expect, norm_ws, resolve_output, run_checker

KEYS = ["check", "inspect", "count", "record", "scan", "move", "file"]


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    out = resolve_output(workdir, "receiving_training.pptx")
    if out is None:
        return ["missing output file receiving_training.pptx"]
    v = PptxView(out)
    expect(
        errors,
        v.slide_count in (7, 8),
        f"expected 7 step slides (plus an optional title slide), found {v.slide_count}",
    )
    if v.slide_count not in (7, 8):
        return errors
    first = v.slide_count - 7
    for k, key in enumerate(KEYS):
        i = first + k
        title = v.slide_title(i).lower()
        expect(errors, key in title, f"slide {i + 1} title {title!r} should name the step ({key})")
    for i in range(v.slide_count):
        slide = v.prs.slides[i]
        title_shape = slide.shapes.title
        paras = 0
        for sh in slide.shapes:
            if sh.has_text_frame and sh is not title_shape:
                paras += sum(1 for p in sh.text_frame.paragraphs if norm_ws(p.text))
        expect(errors, paras <= 3, f"slide {i + 1} has {paras} body lines, at most 3 allowed")
        if i >= first:
            expect(errors, paras >= 1, f"step slide {i + 1} has no bullets")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
