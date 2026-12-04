"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import (
    DocxView,
    expect,
    find_output,
    run_checker,
)


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "governance_summary.docx", errors)
    if path is None:
        return errors
    view = DocxView(path)
    text = view.full_text
    expect(
        errors,
        40 <= view.word_count <= 300,
        f"summary should be 40 to 300 words, has {view.word_count}",
    )
    expect(
        errors,
        any(w in text for w in ("7 years", "seven years")),
        "retention period (7 years) missing",
    )
    expect(
        errors,
        any(w in text for w in ("4 hours", "four hours")),
        "incident reporting deadline (4 hours) missing",
    )
    expect(errors, "18 months" in text, "review cycle (18 months) missing")
    expect(errors, "250,000" in text, "spending limit ($250,000) missing")
    expect(errors, len(view.headings) >= 1, "a title is needed")
    expect(errors, view.page_breaks == 0, "a one-page summary has no page breaks")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
