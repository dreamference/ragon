"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import DocxView, PdfView, expect, find_output, need_text, run_checker


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "onboarding_guide.docx", errors)
    pdf = find_output(workdir, "onboarding_guide.pdf", errors)
    if path is not None:
        view = DocxView(path)
        for head in ("Safety Equipment", "System Access", "First-Week Checklist"):
            expect(errors, head in view.headings, f"missing heading {head}")
        expect(
            errors,
            not any(p.startswith("#") for p in view.paragraphs),
            "raw # left in the document",
        )
        expect(errors, "|" not in " ".join(view.paragraphs), "raw | left in the document")
        rows = [r for t in view.tables for r in t]
        for code in ("EQ-01", "EQ-02", "EQ-03", "EQ-04"):
            expect(errors, any(r and r[0] == code for r in rows), f"table row {code} missing")
        need_text(errors, view.full_text, ["SYS-ACCESS-10", "90-minute"], "docx")
    if pdf is not None:
        pview = PdfView(pdf)
        expect(errors, pview.page_count >= 1, "pdf has no pages")
        need_text(
            errors,
            pview.full_text,
            ["Safety Equipment", "System Access", "EQ-04", "SYS-ACCESS-10"],
            "pdf",
        )
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
