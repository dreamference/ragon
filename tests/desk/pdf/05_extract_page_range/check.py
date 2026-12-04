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
    path = find_output(workdir, "site_report_excerpt.pdf", errors)
    if path is None:
        return errors
    view = PdfView(path)
    expect(errors, view.page_count == 3, f"expected 3 pages, got {view.page_count}")
    for i, n in enumerate((3, 4, 5)):
        if i < view.page_count:
            expect(
                errors,
                f"Site Report - page {n}" in view.page_text(i),
                f"page {i + 1} should be original page {n}",
            )
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
