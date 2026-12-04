import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import find_output, load_xlsx, run_checker

STOCK = [
    ("SKU-001", 120, 50), ("SKU-002", 4, 5), ("SKU-003", 15, 5), ("SKU-004", 30, 100),
    ("SKU-005", 200, 200), ("SKU-006", 9, 20), ("SKU-007", 75, 40), ("SKU-008", 3, 10),
]  # fmt: skip


def filled(cell: object) -> bool:
    fill = getattr(cell, "fill", None)
    colour = getattr(getattr(fill, "start_color", None), "rgb", None)
    return bool(fill and fill.fill_type == "solid" and colour not in (None, "00000000"))


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "stock_flagged.xlsx", errors)
    if path is None:
        return errors
    wb = load_xlsx(path)
    sheet = wb.sheet_names[0]
    rows = wb.rows(sheet)
    header = [str(c).strip().lower() for c in rows[0]] if rows else []
    if "action" not in header:
        return [f"column Action is missing, header is {header}"]
    col = header.index("action") + 1
    ws = wb.wb_formulas[sheet]
    static_ok = True
    for i, (sku, on_hand, level) in enumerate(STOCK, 2):
        if wb.val(sheet, f"A{i}") != sku:
            errors.append(f"row {i}: SKU should be {sku}")
        want = "Reorder" if on_hand <= level else "OK"
        raw = ws.cell(row=i, column=col).value
        if not (isinstance(raw, str) and raw.startswith("=") and "IF" in raw.upper()):
            errors.append(f"row {i}: Action should be an IF formula")
        got = wb.cell_val(sheet, i, col)
        if str(got).strip().lower() != want.lower():
            errors.append(f"row {i}: Action should be {want}, got {got!r}")
        has_fill = any(filled(ws.cell(row=i, column=c)) for c in range(1, col + 1))
        if has_fill != (want == "Reorder"):
            static_ok = False
    if not len(ws.conditional_formatting) and not static_ok:
        errors.append("Reorder rows should be coloured (conditional formatting or a fill)")
    return errors


raise SystemExit(run_checker(check))
