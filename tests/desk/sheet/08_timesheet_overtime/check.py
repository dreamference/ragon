import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import find_output, load_xlsx, run_checker

HOURS = [
    ("Employee 1", "Week 1", 38.0, 20.0),
    ("Employee 1", "Week 2", 44.5, 20.0),
    ("Employee 2", "Week 1", 40.0, 18.0),
    ("Employee 2", "Week 2", 46.0, 18.0),
    ("Employee 3", "Week 1", 52.0, 25.0),
    ("Employee 3", "Week 2", 35.5, 25.0),
]


def close(val: object, want: float) -> bool:
    return isinstance(val, int | float) and abs(val - want) < 0.01


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "timesheet_pay.xlsx", errors)
    if path is None:
        return errors
    wb = load_xlsx(path)
    sheet = wb.sheet_names[0]
    rows = wb.rows(sheet)
    header = [str(c).strip().lower() for c in rows[0]] if rows else []
    for label in ("regular hours", "overtime hours", "pay"):
        if label not in header:
            return [f"column {label!r} is missing, header is {header}"]
    reg_c, ot_c, pay_c = (header.index(x) + 1 for x in ("regular hours", "overtime hours", "pay"))
    total = 0.0
    for i, (emp, _, hrs, rate) in enumerate(HOURS, 2):
        if wb.val(sheet, f"A{i}") != emp:
            errors.append(f"row {i}: employee should be {emp}")
        reg, ot = min(hrs, 40.0), max(hrs - 40.0, 0.0)
        pay = reg * rate + ot * rate * 1.5
        total += pay
        for col, want, label in (
            (reg_c, reg, "regular"),
            (ot_c, ot, "overtime"),
            (pay_c, pay, "pay"),
        ):
            cell = wb.wb_formulas[sheet].cell(row=i, column=col)
            if not (isinstance(cell.value, str) and cell.value.startswith("=")):
                errors.append(f"row {i}: {label} should be a formula")
            if not close(wb.cell_val(sheet, i, col), want):
                errors.append(f"row {i}: {label} should be {want}")
    last = [wb.cell_val(sheet, r, pay_c) for r in range(8, 11)]
    label_cells = [str(wb.cell_val(sheet, r, 1) or "").lower() for r in range(8, 11)]
    if not any("total" in x for x in label_cells) or not any(close(v, total) for v in last):
        errors.append(f"a Total line with pay {total} is missing below the data")
    return errors


raise SystemExit(run_checker(check))
