"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import PptxView, expect, resolve_output, run_checker


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    out = resolve_output(workdir, "report_summary.pptx")
    if out is None:
        return ["missing output file report_summary.pptx"]
    v = PptxView(out)
    expect(errors, v.slide_count == 1, f"expected exactly 1 slide, found {v.slide_count}")
    if v.slide_count < 1:
        return errors
    text = v.slide_title(0) + "\n" + v.slide_text(0)
    expect(errors, bool(v.slide_title(0)), "the slide has no title")
    expect(errors, "12%" in text and "8.4" in text, "revenue figures (12%, $8.4 million) missing")
    expect(errors, "3 new" in text or "three new" in text.lower(), "the 3 new sites are missing")
    expect(errors, "18%" in text, "complaints figure (18%) missing")
    words = len(text.split())
    expect(errors, words <= 120, f"slide has {words} words, too long for a summary")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
