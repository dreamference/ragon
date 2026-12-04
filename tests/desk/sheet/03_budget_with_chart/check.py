import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import find_output, load_xlsx, run_checker

BUDGET = [
    ("Salaries", 52000, 52000, 53000, 53000),
    ("Rent", 9000, 9000, 9000, 9000),
    ("Marketing", 4000, 6500, 3000, 8000),
    ("Software", 2500, 2500, 2700, 2700),
    ("Travel", 1800, 2400, 3100, 1500),
]


def close(val: object, want: float) -> bool:
    return isinstance(val, int | float) and abs(val - want) < 0.01


def check(workdir: Path) -> list[str]:  # noqa: C901, PLR0912
    errors: list[str] = []
    path = find_output(workdir, "budget_with_chart.xlsx", errors)
    if path is None:
        return errors
    wb = load_xlsx(path)
    if "Budget" not in wb.sheet_names:
        return [f"sheet Budget missing, found {wb.sheet_names}"]
    if str(wb.val("Budget", "F1")).strip().lower() != "total":
        errors.append("Budget!F1 should be the header Total")
    for i, row in enumerate(BUDGET, 2):
        if wb.val("Budget", f"A{i}") != row[0]:
            errors.append(f"Budget!A{i} should be {row[0]}")
        if wb.formula("Budget", f"F{i}") is None:
            errors.append(f"Budget!F{i} is not a formula")
        if not close(wb.val("Budget", f"F{i}"), sum(row[1:])):
            errors.append(f"Budget!F{i} should be {sum(row[1:])}")
    labels = [str(wb.val("Budget", f"A{r}") or "").lower() for r in range(7, 9)]
    if not any("total" in lab for lab in labels):
        errors.append("a Total row is missing below the categories")
    else:
        for col, idx in zip("BCDEF", range(1, 6), strict=True):
            want = sum(r[idx] for r in BUDGET) if col != "F" else sum(sum(r[1:]) for r in BUDGET)
            if wb.formula("Budget", f"{col}7") is None or not close(
                wb.val("Budget", f"{col}7"), want
            ):
                errors.append(f"Budget!{col}7 should be a formula giving {want}")
    charts = [c for name in wb.sheet_names for c in wb.wb_formulas[name]._charts]
    if not charts:
        errors.append("no chart in the workbook")
    elif not any(len(c.series) >= 1 for c in charts):
        errors.append("the chart has no data series")
    return errors


raise SystemExit(run_checker(check))
