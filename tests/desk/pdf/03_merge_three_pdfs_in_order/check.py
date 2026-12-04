"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import (
    PdfView,
    expect,
    find_output,
    run_checker,
)


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "combined_pack.pdf", errors)
    if path is None:
        return errors
    view = PdfView(path)
    want = [
        "ops_part3 - page 1",
        "ops_part3 - page 2",
        "ops_part3 - page 3",
        "ops_part1 - page 1",
        "ops_part1 - page 2",
        "ops_part2 - page 1",
    ]
    expect(errors, view.page_count == 6, f"expected 6 pages, got {view.page_count}")
    for i, marker in enumerate(want[: view.page_count]):
        expect(errors, marker in view.page_text(i), f"page {i + 1} should be {marker!r}")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
