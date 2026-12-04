"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import DocxView, PdfView, expect, find_output, need_text, run_checker


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "open_audit_findings.docx", errors)
    pdf = find_output(workdir, "open_audit_findings.pdf", errors)
    if path is not None:
        view = DocxView(path)
        text = view.full_text
        need_text(errors, text, ["10", "Closed: 4", "Open: 6"], "summary")
        ids = [r[0] for t in view.tables for r in t if r and r[0].startswith("AUD-")]
        expect(
            errors,
            ids == ["AUD-02", "AUD-03", "AUD-05", "AUD-07", "AUD-08", "AUD-10"],
            f"open findings wrong or unsorted: {ids}",
        )
        expect(
            errors,
            "1 Critical" in text and "3 Major" in text and "2 Minor" in text,
            "severity breakdown wrong",
        )
    if pdf is not None:
        ptext = PdfView(pdf).full_text
        need_text(errors, ptext, ["AUD-02", "AUD-10"], "pdf")
        expect(errors, "AUD-01" not in ptext, "a closed finding is in the pdf")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
