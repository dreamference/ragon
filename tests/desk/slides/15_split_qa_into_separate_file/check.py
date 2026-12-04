"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import PptxView, expect, resolve_output, run_checker

MAIN = ["Welcome", "Year in Review", "Results", "Plans for 2027", "Recognition", "Closing Thoughts"]
QA = ["Q&A: Pay and Benefits", "Q&A: Remote Work", "Q&A: Office Move"]


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    for name, want, fact in (
        ("town_hall_main.pptx", MAIN, "Revenue up 12%"),
        ("town_hall_qa.pptx", QA, "Two days a week at home"),
    ):
        out = resolve_output(workdir, name)
        if out is None:
            errors.append(f"missing output file {name}")
            continue
        v = PptxView(out)
        titles = [v.slide_title(i) for i in range(v.slide_count)]
        expect(errors, titles == want, f"{name}: slide titles are {titles}, expected {want}")
        expect(errors, fact in v.full_text, f"{name}: lacks the slide text {fact!r}")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
