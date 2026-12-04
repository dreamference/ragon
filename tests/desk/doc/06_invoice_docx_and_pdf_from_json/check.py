"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import DocxView, PdfView, expect, find_output, need_text, run_checker


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "invoice_INV-8842.docx", errors)
    pdf = find_output(workdir, "invoice_INV-8842.pdf", errors)
    if path is not None:
        view = DocxView(path)
        need_text(
            errors,
            view.full_text,
            [
                "INV-8842",
                "Net 30",
                "Example Services Ltd",
                "Example Retail Group",
                "$1,800.00",
                "$6,250.00",
                "$500.00",
                "$6,750.00",
            ],
            "invoice",
        )
        rows = {r[0]: r for t in view.tables for r in t if r}
        expect(
            errors,
            rows.get("SVC-30", ["", "", "", "", ""])[-1].replace(",", "") == "$1550.00",
            "SVC-30 line total wrong",
        )
        expect(
            errors,
            rows.get("SVC-50", ["", "", "", "", ""])[-1].replace(",", "") == "$400.00",
            "SVC-50 line total wrong",
        )
    if pdf is not None:
        need_text(errors, PdfView(pdf).full_text, ["INV-8842", "$6,750.00"], "invoice pdf")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
