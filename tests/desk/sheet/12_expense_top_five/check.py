import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import find_output, load_xlsx, run_checker

WANT = [
    ("2026-02-23", "Employee 5", "Travel", 1522.60),
    ("2026-02-06", "Employee 3", "Travel", 1180.00),
    ("2026-02-16", "Employee 5", "Travel", 905.75),
    ("2026-02-27", "Employee 5", "Travel", 770.00),
    ("2026-02-12", "Employee 2", "Travel", 640.10),
]


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "top_expenses.xlsx", errors)
    if path is None:
        return errors
    wb = load_xlsx(path)
    if "Top 5" not in wb.sheet_names:
        return [f"sheet Top 5 missing, found {wb.sheet_names}"]
    rows = wb.rows("Top 5")
    if not rows or [str(c).strip().lower() for c in rows[0][:4]] != [
        "date",
        "employee",
        "category",
        "amount",
    ]:
        return ["header should be Date, Employee, Category, Amount"]
    body = rows[1:]
    if len(body) != 5:
        errors.append(f"expected exactly 5 rows, got {len(body)}")
    for idx, want in enumerate(WANT):
        if idx >= len(body):
            break
        row = body[idx]
        got = (str(row[0])[:10], str(row[1]).strip(), str(row[2]).strip(), row[3])
        if (
            got[:3] != want[:3]
            or not isinstance(got[3], int | float)
            or abs(got[3] - want[3]) > 0.005
        ):
            errors.append(f"row {idx + 2} should be {want}, got {got}")
    return errors


raise SystemExit(run_checker(check))
