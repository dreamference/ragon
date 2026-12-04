import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import find_output, load_xlsx, run_checker

REVENUE = [
    ("Consulting", 480000, 531000), ("Licences", 250000, 238000), ("Support", 120000, 138000),
    ("Training", 64000, 64000), ("Hardware", 90000, 72000),
]  # fmt: skip


def check(workdir: Path) -> list[str]:  # noqa: C901, PLR0912
    errors: list[str] = []
    path = find_output(workdir, "revenue_variance.xlsx", errors)
    if path is None:
        return errors
    wb = load_xlsx(path)
    sheet = wb.sheet_names[0]
    ws = wb.wb_formulas[sheet]
    header = [str(c).strip().lower() for c in (wb.rows(sheet) or [[]])[0]]
    if "change" not in header or "change %" not in header:
        return [f"Change and Change % columns are missing, header is {header}"]
    dc, pc = header.index("change") + 1, header.index("change %") + 1
    rows = [(r[0], r[1], r[2]) for r in REVENUE]
    ta, tb = sum(r[1] for r in rows), sum(r[2] for r in rows)
    rows.append(("Total", ta, tb))
    for i, (name, a, b) in enumerate(rows, 2):
        if i == 7:
            if "total" not in str(wb.val(sheet, "A7") or "").lower():
                errors.append("row 7 should be the Total line")
        elif wb.val(sheet, f"A{i}") != name:
            errors.append(f"row {i}: product line should be {name}")
        change = wb.cell_val(sheet, i, dc)
        pct = wb.cell_val(sheet, i, pc)
        if not isinstance(change, int | float) or abs(change - (b - a)) > 0.01:
            errors.append(f"row {i}: change should be {b - a}, got {change!r}")
        want_pct = (b - a) / a
        if (
            not isinstance(pct, int | float)
            or min(abs(pct - want_pct), abs(pct - want_pct * 100)) > 0.0005
        ):
            errors.append(f"row {i}: change % should be {want_pct:.4f}, got {pct!r}")
        elif abs(pct - want_pct) < 0.0005 and "%" not in ws.cell(row=i, column=pc).number_format:
            errors.append(f"row {i}: change % should be formatted as a percentage")
        for col in (dc, pc):
            raw = ws.cell(row=i, column=col).value
            if not (isinstance(raw, str) and raw.startswith("=")):
                errors.append(f"row {i}: column {col} should be a formula")
    for col, want in ((2, ta), (3, tb)):
        got = wb.cell_val(sheet, 7, col)
        if not isinstance(got, int | float) or abs(got - want) > 0.01:
            errors.append(f"total row column {col} should be {want}, got {got!r}")
    return errors


raise SystemExit(run_checker(check))
