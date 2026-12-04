"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import (
    expect,
    find_output,
    load_xlsx,
    need_text,
    run_checker,
)


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "statement.xlsx", errors)
    if path is None:
        return errors
    wb = load_xlsx(path)
    if not wb.sheet_names:
        return ["workbook has no sheet"]
    rows = [r for r in wb.rows(wb.sheet_names[0]) if any(c not in (None, "") for c in r)]
    expect(
        errors,
        bool(rows) and [str(c).strip() for c in rows[0][:3]] == ["Date", "Description", "Amount"],
        "header row must be Date, Description, Amount",
    )
    body = rows[1:]
    expect(errors, len(body) == 6, f"expected 6 transactions, got {len(body)}")
    amounts = [r[2] for r in body if len(r) > 2]
    expect(
        errors,
        all(isinstance(a, (int, float)) for a in amounts),
        "amounts must be numbers, not text",
    )
    expect(
        errors,
        round(sum(a for a in amounts if isinstance(a, (int, float))), 2)
        == 1240.50 + 860.00 - 84.20 - 36.75 - 129.00 - 310.40,
        "amounts do not add up to the statement",
    )
    descs = " ".join(str(r[1]) for r in body if len(r) > 1)
    need_text(errors, descs, ["Courier charges", "INV-7102", "Equipment repair"], "descriptions")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
