import datetime as dt
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import find_output, load_xlsx, run_checker

WANT = [
    ("00123", "Desk lamp", 24.90, 35, "2026-01-12"),
    ("00124", "Monitor stand", 39.00, 12, "2026-01-15"),
    ("00207", "USB hub", 18.50, 80, "2026-02-02"),
    ("00311", "Notebook A5", 3.25, 400, "2026-02-20"),
    ("00312", "Notebook A4", 4.75, 260, "2026-02-20"),
    ("00450", "Office chair", 149.00, 7, "2026-03-01"),
]


def check(workdir: Path) -> list[str]:  # noqa: C901, PLR0912
    errors: list[str] = []
    path = find_output(workdir, "products.xlsx", errors)
    if path is None:
        return errors
    wb = load_xlsx(path)
    if "Products" not in wb.sheet_names:
        return [f"sheet Products missing, found {wb.sheet_names}"]
    ws = wb.wb_formulas["Products"]
    header = [str(c.value or "").strip().lower() for c in ws[1]][:5]
    if header != ["sku", "name", "price", "stock", "added"]:
        return [f"header should be sku, name, price, stock, added, got {header}"]
    if ws.max_row != len(WANT) + 1:
        errors.append(f"expected {len(WANT)} product rows, got {ws.max_row - 1}")
    for i, (sku, name, price, stock, added) in enumerate(WANT, 2):
        cells = [ws.cell(row=i, column=c).value for c in range(1, 6)]
        if cells[0] != sku:
            errors.append(f"row {i}: sku should be the text {sku!r}, got {cells[0]!r}")
        if cells[1] != name:
            errors.append(f"row {i}: name should be {name!r}")
        if (
            not isinstance(cells[2], int | float)
            or isinstance(cells[2], bool)
            or abs(cells[2] - price) > 1e-6
        ):
            errors.append(f"row {i}: price should be the number {price}, got {cells[2]!r}")
        if not isinstance(cells[3], int | float) or isinstance(cells[3], bool) or cells[3] != stock:
            errors.append(f"row {i}: stock should be the number {stock}, got {cells[3]!r}")
        got_date = cells[4].date() if isinstance(cells[4], dt.datetime) else cells[4]
        if got_date != dt.date.fromisoformat(added):
            errors.append(f"row {i}: added should be the date {added}, got {cells[4]!r}")
    for cell in ws[1][:5]:
        if not (cell.font and cell.font.bold):
            errors.append(f"header {cell.coordinate} is not bold")
        fill = cell.fill
        if not (fill and fill.fill_type == "solid"):
            errors.append(f"header {cell.coordinate} has no background colour")
    if str(ws.freeze_panes) != "A2":
        errors.append(f"the header row should be frozen (A2), freeze panes is {ws.freeze_panes}")
    return errors


raise SystemExit(run_checker(check))
