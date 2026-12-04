import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import find_output, load_xlsx, run_checker

REPS = [
    ("Rep A", 32000.0, 0.04), ("Rep B", 50000.0, 0.06), ("Rep C", 78500.0, 0.06),
    ("Rep D", 100000.0, 0.08), ("Rep E", 125000.0, 0.08), ("Rep F", 49999.0, 0.04),
]  # fmt: skip


def close(val: object, want: float, tol: float = 0.01) -> bool:
    return isinstance(val, int | float) and abs(val - want) < tol


def got(wb: object, sheet: str, row: int, col: int) -> object:
    """The value a spreadsheet program cached, else this checker's own evaluation."""
    cached = wb.wb_values[sheet].cell(row=row, column=col).value  # type: ignore[attr-defined]
    return cached if cached is not None else wb.cell_val(sheet, row, col)  # type: ignore[attr-defined]


def check(workdir: Path) -> list[str]:  # noqa: C901
    errors: list[str] = []
    path = find_output(workdir, "commissions.xlsx", errors)
    if path is None:
        return errors
    wb = load_xlsx(path)
    if "Sales" not in wb.sheet_names or "Rates" not in wb.sheet_names:
        return [f"expected sheets Sales and Rates, found {wb.sheet_names}"]
    header = [str(c).strip().lower() for c in (wb.rows("Sales") or [[]])[0]]
    if "rate" not in header or "commission" not in header:
        return [f"Rate and Commission columns are missing, header is {header}"]
    rc, cc = header.index("rate") + 1, header.index("commission") + 1
    ws = wb.wb_formulas["Sales"]
    total = 0.0
    for i, (rep, sales, rate) in enumerate(REPS, 2):
        if wb.val("Sales", f"A{i}") != rep or not close(wb.val("Sales", f"B{i}"), sales):
            errors.append(f"row {i}: rep and sales should be unchanged ({rep}, {sales})")
        total += sales * rate
        if not (
            isinstance(ws.cell(row=i, column=rc).value, str)
            and str(ws.cell(row=i, column=rc).value).startswith("=")
        ):
            errors.append(f"row {i}: Rate should be a formula")
        if not close(got(wb, "Sales", i, rc), rate, 1e-9):
            errors.append(f"row {i}: rate should be {rate}, got {got(wb, 'Sales', i, rc)!r}")
        if not close(got(wb, "Sales", i, cc), sales * rate):
            errors.append(f"row {i}: commission should be {sales * rate}")
        if wb.formula("Sales", f"{'ABCDEFG'[cc - 1]}{i}") is None:
            errors.append(f"row {i}: Commission should be a formula")
    tail = [
        (str(wb.cell_val("Sales", r, 1) or "").lower(), got(wb, "Sales", r, cc))
        for r in range(8, 11)
    ]
    if not any("total" in lab and close(val, total) for lab, val in tail):
        errors.append(f"a Total commission line of {total} is missing")
    return errors


raise SystemExit(run_checker(check))
