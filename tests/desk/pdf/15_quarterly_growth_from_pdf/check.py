"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import (
    approx_eq,
    expect,
    find_output,
    run_checker,
)


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "growth.csv", errors)
    if path is None:
        return errors
    raw = [ln.split(",") for ln in path.read_text(encoding="utf-8").splitlines() if ln.strip()]
    expect(
        errors,
        bool(raw) and [c.strip().lower() for c in raw[0]] == ["quarter", "revenue", "growth_pct"],
        "header must be quarter,revenue,growth_pct",
    )
    got = {r[0].strip(): r for r in raw[1:] if len(r) >= 3}
    want = {
        "2025-Q1": (410000, None),
        "2025-Q2": (438700, 7.0),
        "2025-Q3": (421100, -4.0),
        "2025-Q4": (472300, 12.2),
    }
    expect(errors, len(raw) - 1 == 4, f"expected 4 quarters, got {len(raw) - 1}")
    for q, (rev, growth) in want.items():
        row = got.get(q)
        if row is None:
            errors.append(f"{q} missing")
            continue
        expect(errors, approx_eq(row[1], rev, 0.5), f"{q} revenue wrong: {row[1]}")
        if growth is None:
            expect(errors, row[2].strip() == "", f"{q} growth should be empty")
        else:
            expect(
                errors,
                approx_eq(row[2], growth, 0.051),
                f"{q} growth should be {growth}, got {row[2]}",
            )
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
