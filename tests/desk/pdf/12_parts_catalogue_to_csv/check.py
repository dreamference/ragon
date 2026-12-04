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
    path = find_output(workdir, "parts.csv", errors)
    if path is None:
        return errors
    rows = read_csv_rows(path)
    expect(
        errors,
        bool(rows) and [c.lower() for c in rows[0]] == ["code", "description", "price"],
        "header must be code,description,price",
    )
    got = {r[0]: r for r in rows[1:] if len(r) >= 3}
    expect(errors, len(rows) - 1 == 12, f"expected 12 parts, got {len(rows) - 1}")
    for code, desc, price in (
        ("P-1001", "Hex bolt M8", 0.42),
        ("P-1007", "Hinge 50mm", 2.40),
        ("P-1012", "Barcode scanner cradle", 74.00),
    ):
        row = got.get(code)
        expect(
            errors,
            row is not None and row[1] == desc and approx_eq(row[2], price, 0.005),
            f"{code} row wrong: {row}",
        )
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
