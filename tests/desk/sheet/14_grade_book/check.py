import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import find_output, load_xlsx, run_checker

GRADES = [
    ("Student 1", 78, 82, 91, 85), ("Student 2", 90, 94, 88, 97),
    ("Student 3", 55, 61, 58, 64), ("Student 4", 70, 75, 80, 72),
    ("Student 5", 88, 79, 92, 90), ("Student 6", 64, 70, 66, 59),
    ("Student 7", 95, 91, 97, 93), ("Student 8", 82, 85, 79, 88),
]  # fmt: skip


def cached_val(wb: object, sheet: str, row: int, col: int) -> object:
    """The value a spreadsheet program cached, else this checker's own evaluation."""
    cached = wb.wb_values[sheet].cell(row=row, column=col).value  # type: ignore[attr-defined]
    return cached if cached is not None else wb.cell_val(sheet, row, col)  # type: ignore[attr-defined]


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "gradebook.xlsx", errors)
    if path is None:
        return errors
    wb = load_xlsx(path)
    sheet = wb.sheet_names[0]
    header = [str(c).strip().lower() for c in (wb.rows(sheet) or [[]])[0]]
    if "average" not in header or "rank" not in header:
        return [f"Average and Rank columns are missing, header is {header}"]
    ac, rc = header.index("average") + 1, header.index("rank") + 1
    ws = wb.wb_formulas[sheet]
    avgs = [sum(r[1:]) / 4 for r in GRADES]
    for i, (row, avg) in enumerate(zip(GRADES, avgs, strict=True), 2):
        if wb.val(sheet, f"A{i}") != row[0]:
            errors.append(f"row {i}: student should be {row[0]}")
        raw = ws.cell(row=i, column=ac).value
        if not (isinstance(raw, str) and raw.startswith("=")):
            errors.append(f"row {i}: Average should be a formula")
        got = wb.cell_val(sheet, i, ac)
        if not isinstance(got, int | float) or abs(got - avg) > 0.01:
            errors.append(f"row {i}: average should be {avg}, got {got!r}")
        rank = 1 + sum(1 for a in avgs if a > avg)
        got_rank = cached_val(wb, sheet, i, rc)
        raw_rank = ws.cell(row=i, column=rc).value
        formula_rank = isinstance(raw_rank, str) and raw_rank.startswith("=")
        if (
            got_rank is None
            and formula_rank
            and ("RANK" in raw_rank.upper() or "COUNTIF" in raw_rank.upper())
        ):
            continue
        if not isinstance(got_rank, int | float) or abs(got_rank - rank) > 1e-9:
            errors.append(f"row {i}: rank should be {rank}, got {got_rank!r}")
    class_avg = sum(avgs) / len(avgs)
    tail = [
        (str(wb.cell_val(sheet, r, 1) or "").lower(), wb.cell_val(sheet, r, ac))
        for r in range(10, 13)
    ]
    if not any(
        "class" in lab and isinstance(v, int | float) and abs(v - class_avg) < 0.01
        for lab, v in tail
    ):
        errors.append(f"a Class Average line of {class_avg:.3f} is missing")
    return errors


raise SystemExit(run_checker(check))
