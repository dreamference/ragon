import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import find_output, read_csv_rows, run_checker

WANT = [
    ["Name", "Department", "Email"],
    ["Ann Clarke", "Sales, EMEA", "ann.clarke@example.test"],
    ["Ben Okafor", "Finance", "ben.okafor@example.test"],
    ["Chloe Martin", "Support", "chloe.martin@example.test"],
    ["Dmitri Ivanov", "Engineering", "dmitri.ivanov@example.test"],
    ["Eva Novak", "Finance", "eva.novak@example.test"],
    ["Farah Haddad", "Sales, EMEA", "farah.haddad@example.test"],
]


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "staff_contacts.csv", errors)
    if path is None:
        return errors
    rows = read_csv_rows(path)
    if rows[:1] != WANT[:1]:
        errors.append(f"header should be {WANT[0]}, got {rows[:1]}")
    if len(rows) != len(WANT):
        errors.append(f"expected {len(WANT)} lines including the header, got {len(rows)}")
    for idx, want in enumerate(WANT[1:], 1):
        if idx < len(rows) and rows[idx] != want:
            errors.append(f"line {idx + 1} should be {want}, got {rows[idx]}")
    return errors


raise SystemExit(run_checker(check))
