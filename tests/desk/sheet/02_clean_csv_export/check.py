import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import find_output, read_csv_rows, run_checker

WANT = [
    ("1001", "Alice Brown", "2026-03-04", 1200.50),
    ("1002", "Bob Stone", "2026-03-05", 340.0),
    ("1003", "Carla Diaz", "2026-03-06", 75.25),
    ("1004", "Dev Patel", "2026-03-07", 2000.0),
    ("1005", "Elena Rossi", "2026-03-08", 19.9),
    ("1006", "Farid Khan", "2026-03-09", 1050.0),
    ("1007", "Grace Lee", "2026-03-10", 88.0),
]


def check(workdir: Path) -> list[str]:  # noqa: C901
    errors: list[str] = []
    path = find_output(workdir, "clean_export.csv", errors)
    if path is None:
        return errors
    rows = read_csv_rows(path)
    if not rows or [c.lower() for c in rows[0]] != ["id", "name", "signup_date", "amount"]:
        return [f"header should be id,name,signup_date,amount, got {rows[:1]}"]
    body = rows[1:]
    if len(body) != len(WANT):
        errors.append(f"expected {len(WANT)} customers without duplicates, got {len(body)}")
    ids = [r[0] for r in body]
    if len(set(ids)) != len(ids):
        errors.append("an id appears more than once")
    by_id = {r[0]: r for r in body if len(r) >= 4}
    for cid, name, date, amount in WANT:
        row = by_id.get(cid)
        if row is None:
            errors.append(f"customer {cid} is missing")
            continue
        if row[1] != name:
            errors.append(f"{cid}: name should be {name!r}, got {row[1]!r}")
        if row[2] != date:
            errors.append(f"{cid}: date should be {date}, got {row[2]!r}")
        try:
            ok = abs(float(row[3]) - amount) < 0.005
        except ValueError:
            ok = False
        if not ok:
            errors.append(f"{cid}: amount should be {amount}, got {row[3]!r}")
    return errors


raise SystemExit(run_checker(check))
