"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import (
    approx_eq,
    expect,
    find_output,
    read_csv_rows,
    run_checker,
)


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "invoice_totals.csv", errors)
    if path is None:
        return errors
    rows = read_csv_rows(path)
    expect(
        errors,
        bool(rows) and [c.lower() for c in rows[0]] == ["invoice", "date", "total"],
        "header must be invoice,date,total",
    )
    got = {r[0]: r for r in rows[1:] if len(r) >= 3}
    want = {
        "INV-7101": ("2026-02-03", 1240.50),
        "INV-7102": ("2026-02-10", 860.00),
        "INV-7103": ("2026-02-17", 2315.75),
        "INV-7104": ("2026-02-24", 99.90),
        "INV-7105": ("2026-03-02", 4080.00),
    }
    expect(errors, len(rows) - 1 == 5, f"expected 5 invoices, got {len(rows) - 1}")
    for inv, (date, total) in want.items():
        row = got.get(inv)
        if row is None:
            errors.append(f"{inv} missing")
            continue
        expect(errors, row[1] == date, f"{inv} date wrong: {row[1]}")
        expect(errors, approx_eq(row[2], total, 0.005), f"{inv} total wrong: {row[2]}")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
