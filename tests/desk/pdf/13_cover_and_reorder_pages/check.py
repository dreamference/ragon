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
    path = find_output(workdir, "final_report.pdf", errors)
    if path is None:
        return errors
    view = PdfView(path)
    want = ["Annual Report Cover", "Summary", "Costs", "Findings", "Appendix A"]
    expect(errors, view.page_count == 5, f"expected 5 pages, got {view.page_count}")
    for i, marker in enumerate(want[: view.page_count]):
        expect(
            errors,
            view.page_text(i).startswith(marker),
            f"page {i + 1} should start with {marker!r}",
        )
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
