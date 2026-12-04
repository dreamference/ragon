import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import find_output, load_xlsx, run_checker

WANT = {
    "A-1001": ("Example Ltd", "East"),
    "A-1002": ("Northwind Trading", "North"),
    "A-1003": ("Birch Foods", "North"),
    "A-1004": ("Not found", "Not found"),
    "A-1005": ("Harbour Supplies", "South"),
    "A-1006": ("Maple Stores", "West"),
    "A-1007": ("Example Ltd", "East"),
    "A-1008": ("Northwind Trading", "North"),
}


def got(wb: object, sheet: str, row: int, col: int) -> object:
    """The value a spreadsheet program cached, else this checker's own evaluation."""
    cached = wb.wb_values[sheet].cell(row=row, column=col).value  # type: ignore[attr-defined]
    return cached if cached is not None else wb.cell_val(sheet, row, col)  # type: ignore[attr-defined]


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "orders_enriched.xlsx", errors)
    if path is None:
        return errors
    wb = load_xlsx(path)
    if "Orders" not in wb.sheet_names or "Customers" not in wb.sheet_names:
        return [f"expected sheets Orders and Customers, found {wb.sheet_names}"]
    rows = wb.rows("Orders")
    header = [str(c).strip().lower() for c in rows[0]] if rows else []
    if (
        header[:3] != ["order id", "customer id", "amount"]
        or "name" not in header
        or "region" not in header
    ):
        return [
            f"Orders header should keep the first three columns and add Name and Region: {header}"
        ]
    ncol, rcol = header.index("name") + 1, header.index("region") + 1
    for r in range(2, len(WANT) + 2):
        oid = wb.val("Orders", f"A{r}")
        want = WANT.get(str(oid))
        if want is None:
            errors.append(f"Orders row {r}: unexpected order id {oid!r}")
            continue
        got_name = wb.wb_formulas["Orders"].cell(row=r, column=ncol)
        got_region = wb.wb_formulas["Orders"].cell(row=r, column=rcol)
        for cell, label, expected in ((got_name, "Name", want[0]), (got_region, "Region", want[1])):
            raw = cell.value
            if not (isinstance(raw, str) and raw.startswith("=") and "LOOKUP" in raw.upper()):
                errors.append(f"Orders {label} row {r} should be a VLOOKUP/XLOOKUP formula")
            val = got(wb, "Orders", r, cell.column)
            if str(val).strip() != expected:
                errors.append(f"Orders {label} row {r} should be {expected!r}, got {val!r}")
    return errors


raise SystemExit(run_checker(check))
