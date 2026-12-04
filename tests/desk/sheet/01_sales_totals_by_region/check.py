import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import find_output, load_xlsx, run_checker

ROWS = [  # region, units, unit price
    ("North", 40, 12.5), ("North", 15, 40.0), ("North", 22, 12.5),
    ("South", 30, 40.0), ("South", 55, 12.5), ("South", 10, 99.0),
    ("East", 8, 99.0), ("East", 60, 12.5), ("East", 18, 40.0),
    ("West", 35, 12.5), ("West", 12, 99.0), ("West", 25, 40.0),
]  # fmt: skip


def close(val: object, want: float) -> bool:
    return isinstance(val, int | float) and abs(val - want) < 0.01


def check(workdir: Path) -> list[str]:  # noqa: C901, PLR0912
    errors: list[str] = []
    path = find_output(workdir, "sales_totals.xlsx", errors)
    if path is None:
        return errors
    wb = load_xlsx(path)
    if "Sales" not in wb.sheet_names or "Regional Totals" not in wb.sheet_names:
        return [f"expected sheets Sales and Regional Totals, found {wb.sheet_names}"]
    if str(wb.val("Sales", "F1")).strip().lower() != "revenue":
        errors.append("Sales!F1 should be the header Revenue")
    for i, (_, units, price) in enumerate(ROWS, 2):
        if wb.formula("Sales", f"F{i}") is None:
            errors.append(f"Sales!F{i} is not a formula")
        if not close(wb.val("Sales", f"F{i}"), units * price):
            errors.append(f"Sales!F{i} should be {units * price}, got {wb.val('Sales', f'F{i}')}")
    total = sum(u * p for _, u, p in ROWS)
    row14 = [wb.val("Sales", f"{c}14") for c in "ABCDEF"]
    if not any(isinstance(v, str) and "total" in v.lower() for v in row14):
        errors.append("Sales row 14 should be labelled Total")
    if wb.formula("Sales", "F14") is None or not close(wb.val("Sales", "F14"), total):
        errors.append(f"Sales!F14 should be a formula giving {total}")
    rows = wb.rows("Regional Totals")
    seen: dict[str, tuple[int, object]] = {}
    for idx, row in enumerate(rows):
        if isinstance(row[0], str):
            seen[row[0].strip().lower()] = (idx, row[1] if len(row) > 1 else None)
    for region in ("North", "South", "East", "West"):
        want = sum(u * p for r, u, p in ROWS if r == region)
        if region.lower() not in seen or not close(seen[region.lower()][1], want):
            errors.append(f"Regional Totals: {region} should be {want}")
    grand = [v for k, v in seen.items() if "total" in k]
    if not grand or not close(grand[0][1], total):
        errors.append(f"Regional Totals: grand total should be {total}")
    formulas = [f for _, f in wb.sheet_formulas("Regional Totals")]
    if len(formulas) < 4 or not any("SUMIF" in f.upper() or "SUM" in f.upper() for f in formulas):
        errors.append("Regional Totals should use formulas")
    return errors


raise SystemExit(run_checker(check))
