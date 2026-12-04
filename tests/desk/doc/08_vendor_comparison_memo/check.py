"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import DocxView, expect, find_output, run_checker


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "procurement_memo.docx", errors)
    if path is None:
        return errors
    view = DocxView(path)
    expect(errors, "Recommendation" in view.headings, "missing Recommendation heading")
    rows = {r[0]: r for t in view.tables for r in t if r}
    total = {
        "Alpha Supply Ltd": "46200",
        "Beta Industrial Ltd": "43500",
        "Gamma Components Ltd": "44800",
    }
    for name, want in total.items():
        row = rows.get(name)
        if row is None:
            errors.append(f"supplier {name} missing from table")
            continue
        expect(
            errors,
            want in [c.replace("$", "").replace(",", "") for c in row],
            f"{name} Year-1 total should be {want}",
        )
    rec = " ".join(p for p in view.paragraphs if "Beta" in p or "Gamma" in p)
    expect(
        errors,
        "Beta Industrial" in rec and "Gamma Components" in rec,
        "recommendation must name both Beta (lowest cost) and Gamma (fastest)",
    )
    expect(errors, "10" in rec, "recommendation should give the fastest lead time (10 days)")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
