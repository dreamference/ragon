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
    path = find_output(workdir, "board_pack_public.pdf", errors)
    if path is None:
        return errors
    view = PdfView(path)
    expect(errors, view.page_count == 4, f"expected 4 pages, got {view.page_count}")
    expect(errors, "CONFIDENTIAL" not in view.full_text, "a CONFIDENTIAL page is still in the file")
    items = [1, 3, 4, 6]
    for i, n in enumerate(items):
        if i < view.page_count:
            expect(
                errors,
                f"Board pack - item {n}" in view.page_text(i),
                f"page {i + 1} should be item {n}",
            )
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
