import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import find_output, load_xlsx, run_checker


def schedule() -> list[tuple[float, float, float, float]]:
    rate = 0.06 / 12
    pay = 12000 * rate * (1 + rate) ** 12 / ((1 + rate) ** 12 - 1)
    bal, out = 12000.0, []
    for _ in range(12):
        interest = bal * rate
        bal -= pay - interest
        out.append((pay, interest, pay - interest, bal))
    return out


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "loan_schedule.xlsx", errors)
    if path is None:
        return errors
    wb = load_xlsx(path)
    sheet = wb.sheet_names[0]
    rows = wb.rows(sheet)
    header = [str(c).strip().lower() for c in rows[0]] if rows else []
    want_head = ["month", "payment", "interest", "principal", "balance"]
    if header[:5] != want_head:
        return [f"header should be {want_head}, got {header}"]
    body = [r for r in rows[1:] if isinstance(r[0], int | float)]
    if len(body) != 12:
        return [f"expected 12 monthly rows, got {len(body)}"]
    for n, (pay, interest, princ, bal) in enumerate(schedule()):
        r = n + 2
        got = [wb.val(sheet, f"{c}{r}") for c in "ABCDE"]
        if got[0] != n + 1:
            errors.append(f"row {r}: month should be {n + 1}")
        for label, val, want, tol in (
            ("payment", got[1], pay, 0.05),
            ("interest", got[2], interest, 0.05),
            ("principal", got[3], princ, 0.05),
            ("balance", got[4], bal, 0.1),
        ):
            if not isinstance(val, int | float) or abs(val - want) > tol:
                errors.append(f"row {r}: {label} should be about {want:.2f}, got {val!r}")
        for col in "BCDE":
            if wb.formula(sheet, f"{col}{r}") is None:
                errors.append(f"{sheet}!{col}{r} should be a formula")
    return errors


raise SystemExit(run_checker(check))
