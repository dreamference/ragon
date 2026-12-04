"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import (
    PdfView,
    approx_eq,
    expect,
    find_output,
    run_checker,
)


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "expense_claim_filled.pdf", errors)
    if path is None:
        return errors
    fields = PdfView(path).form_fields()
    for name, val in {
        "claim_no": "CLM-2026-031",
        "period": "2026-03",
        "claimant_role": "Field Technician",
    }.items():
        expect(
            errors,
            fields.get(name) == val,
            f"field {name} should be {val!r}, got {fields.get(name)!r}",
        )
    for name, val in {"meals_total": 81.00, "travel_total": 124.70, "grand_total": 205.70}.items():
        expect(
            errors,
            approx_eq(fields.get(name), val, 0.005),
            f"field {name} should be {val:.2f}, got {fields.get(name)!r}",
        )
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
