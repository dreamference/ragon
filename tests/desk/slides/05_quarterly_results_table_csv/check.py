"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import PptxView, expect, resolve_output, run_checker

EXPECTED = {
    "North": (124000, 87000, 37000),
    "South": (98000, 71000, 27000),
    "East": (143500, 96200, 47300),
    "West": (87250, 70100, 17150),
    "Online": (61000, 38900, 22100),
    "Total": (513750, 363200, 150550),
}


def num(text: str) -> float | None:
    cleaned = text.replace("$", "").replace(",", "").replace(" ", "")
    try:
        return float(cleaned)
    except ValueError:
        return None


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    out = resolve_output(workdir, "q3_results.pptx")
    if out is None:
        return ["missing output file q3_results.pptx"]
    v = PptxView(out)
    expect(
        errors,
        v.slide_count >= 2,
        f"expected a title slide and a table slide, found {v.slide_count} slides",
    )
    rows: dict[str, list[str]] = {}
    for i in range(v.slide_count):
        for table in v.slide_tables(i):
            for row in table:
                rows[row[0].strip().lower()] = row
    expect(errors, bool(rows), "no table found in the deck")
    header = next((r for r in rows.values() if r[0].lower() == "region"), None)
    expect(
        errors,
        header is not None and any("profit" in c.lower() for c in header),
        "table needs a header row with Region and Profit",
    )
    for name, values in EXPECTED.items():
        row = rows.get(name.lower())
        if row is None:
            errors.append(f"table row {name} missing")
            continue
        got = [num(c) for c in row[1:]]
        for value in values:
            expect(errors, float(value) in got, f"row {name} lacks {value}: {row}")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
