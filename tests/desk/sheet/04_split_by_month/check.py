import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import find_output, load_xlsx, run_checker

WANT = {
    "January": [
        ("2026-01-05", "Customer 1", 120.0),
        ("2026-01-19", "Customer 3", 455.5),
        ("2026-01-28", "Customer 2", 15.75),
        ("2026-01-31", "Customer 6", 72.0),
    ],
    "February": [
        ("2026-02-02", "Customer 2", 80.0),
        ("2026-02-11", "Customer 4", 310.0),
        ("2026-02-17", "Customer 5", 48.25),
        ("2026-02-25", "Customer 3", 205.0),
    ],
    "March": [
        ("2026-03-03", "Customer 1", 60.0),
        ("2026-03-09", "Customer 6", 410.0),
        ("2026-03-14", "Customer 5", 99.0),
        ("2026-03-30", "Customer 4", 130.0),
    ],
}


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "orders_by_month.xlsx", errors)
    if path is None:
        return errors
    wb = load_xlsx(path)
    for name in WANT:
        if name not in wb.sheet_names:
            errors.append(f"sheet {name} is missing, found {wb.sheet_names}")
    extra = [n for n in wb.sheet_names if n not in WANT]
    if extra:
        errors.append(f"unexpected extra sheets {extra}")
    for name, want in WANT.items():
        if name not in wb.sheet_names:
            continue
        rows = wb.rows(name)
        if not rows or [str(c).strip().lower() for c in rows[0][:3]] != [
            "date",
            "customer",
            "amount",
        ]:
            errors.append(f"{name}: header row should be Date, Customer, Amount")
            continue
        got = [
            (str(r[0])[:10], str(r[1]).strip(), float(r[2])) for r in rows[1:] if r[2] is not None
        ]
        if got != want:
            errors.append(f"{name}: rows differ, expected {want}, got {got}")
    return errors


raise SystemExit(run_checker(check))
