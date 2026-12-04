import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import find_output, load_xlsx, run_checker

DATA = [
    ("Office", 45.0), ("Travel", 120.0), ("Software", 300.0), ("Office", 85.5),
    ("Travel", 410.0), ("Meals", 96.0), ("Software", 59.0), ("Office", 640.0),
    ("Meals", 154.0), ("Travel", 32.5), ("Software", 120.0), ("Meals", 18.0),
    ("Office", 12.0),
]  # fmt: skip


def close(val: object, want: float) -> bool:
    return isinstance(val, int | float) and abs(val - want) < 0.01


def check(workdir: Path) -> list[str]:  # noqa: C901
    errors: list[str] = []
    path = find_output(workdir, "transactions_summary.xlsx", errors)
    if path is None:
        return errors
    wb = load_xlsx(path)
    if "Data" not in wb.sheet_names or "Summary" not in wb.sheet_names:
        return [f"expected sheets Data and Summary, found {wb.sheet_names}"]
    data_rows = wb.rows("Data")
    if len(data_rows) != len(DATA) + 1:
        errors.append(f"Data sheet should still have {len(DATA)} purchases")
    rows = wb.rows("Summary")
    header = [str(c).strip().lower() for c in rows[0]] if rows else []
    if header[:4] != ["category", "count", "total", "average"]:
        errors.append("Summary header should be Category, Count, Total, Average")
        return errors
    by_cat = {str(r[0]).strip(): r for r in rows[1:]}
    for cat in ("Office", "Travel", "Software", "Meals"):
        amts = [a for c, a in DATA if c == cat]
        row = by_cat.get(cat)
        if row is None:
            errors.append(f"Summary: {cat} is missing")
            continue
        if not close(row[1], len(amts)):
            errors.append(f"Summary: {cat} count should be {len(amts)}")
        if not close(row[2], sum(amts)):
            errors.append(f"Summary: {cat} total should be {sum(amts)}")
        if not close(row[3], sum(amts) / len(amts)):
            errors.append(f"Summary: {cat} average should be {sum(amts) / len(amts):.2f}")
    forms = " ".join(f.upper() for _, f in wb.sheet_formulas("Summary"))
    if "SUMIF" not in forms or "COUNTIF" not in forms:
        errors.append("Summary should use SUMIF and COUNTIF formulas")
    return errors


raise SystemExit(run_checker(check))
