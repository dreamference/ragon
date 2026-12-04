"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import DocxView, expect, find_output, need_text, run_checker


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "service_agreement_CTR-2026-019.docx", errors)
    if path is None:
        return errors
    view = DocxView(path)
    expect(errors, not view.has_placeholders(), "placeholders left in the agreement")
    need_text(
        errors,
        view.full_text,
        [
            "CTR-2026-019",
            "Example Logistics Ltd",
            "2026-03-01",
            "2027-02-28",
            "$3,200",
            "120",
            "Account Manager",
            "Preventative maintenance windows occur on Sundays between 02:00 and 05:00 UTC",
        ],
        "agreement",
    )
    rows = {r[0]: r[1] for t in view.tables for r in t if len(r) > 1}
    expect(
        errors,
        rows.get("Monthly Retainer", "").replace(",", "") == "$3200",
        "table Monthly Retainer wrong",
    )
    expect(errors, rows.get("Included Annual Hours") == "120", "table Included Annual Hours wrong")
    expect(
        errors,
        "CTR-2026-018" not in view.full_text and "CTR-2026-020" not in view.full_text,
        "another contract's data leaked in",
    )
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
