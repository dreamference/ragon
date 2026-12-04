"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from typing import Any

from pptx.enum.dml import MSO_FILL

from tests.desk._checklib import PptxView, expect, norm_ws, resolve_output, run_checker

PROJECTS = {
    "Website Refresh": ("Marketing Lead", "Green", "On track for May"),
    "Order Intake": ("Operations Lead", "Amber", "Data from two regions late"),
    "Warehouse Move": ("Facilities Manager", "Red", "Lease dispute unresolved"),
    "Payroll Upgrade": ("Finance Lead", "Green", "Testing complete"),
    "Staff Portal": ("HR Lead", "Amber", "Vendor change request"),
    "Fleet Tracking": ("Transport Lead", "Green", "Pilot running"),
}


def fill_ok(status: str, rgb: tuple[int, int, int]) -> bool:
    r, g, b = rgb
    if status == "Red":
        return r > 180 and g < 100 and b < 100
    if status == "Green":
        return g > 120 and r < 120
    return r > 200 and 120 < g < 220 and b < 100


def cell_ok(cell: Any, status: str) -> bool:
    if cell.fill.type != MSO_FILL.SOLID:
        return False
    try:
        return fill_ok(status, tuple(cell.fill.fore_color.rgb))
    except (AttributeError, TypeError):
        return False


def check_row(row: Any, errors: list[str]) -> bool:
    cells = [norm_ws(c.text) for c in row.cells]
    if cells[0] not in PROJECTS:
        return False
    owner, status, comment = PROJECTS[cells[0]]
    expect(
        errors,
        owner in cells and comment in cells,
        f"row {cells[0]} lacks owner or comment: {cells}",
    )
    expect(errors, status in cells, f"row {cells[0]} should have status {status}: {cells}")
    if status in cells:
        ok = cell_ok(row.cells[cells.index(status)], status)
        expect(errors, ok, f"status cell of {cells[0]} is not coloured {status}")
    return True


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    out = resolve_output(workdir, "project_status.pptx")
    if out is None:
        return ["missing output file project_status.pptx"]
    v = PptxView(out)
    expect(
        errors,
        v.slide_count >= 2,
        f"expected a title slide and a table slide, found {v.slide_count} slides",
    )
    tables = [sh.table for slide in v.prs.slides for sh in slide.shapes if sh.has_table]
    seen = sum(check_row(row, errors) for table in tables for row in table.rows)
    expect(errors, seen == 6, f"expected all 6 projects in a table, found {seen}")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
