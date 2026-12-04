"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import (
    PdfView,
    expect,
    find_output,
    run_checker,
)


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    want = {
        "E-101": ("Forklift Safety", "2026-04-06", "Warehouse Supervisor"),
        "E-102": ("First Aid", "2026-04-13", "Facilities Manager"),
        "E-103": ("Data Protection", "2026-04-20", "Operations Lead"),
    }
    for emp, (course, start, role) in want.items():
        path = find_output(workdir, f"filled/enrol_{emp}.pdf", errors)
        if path is None:
            continue
        fields = PdfView(path).form_fields()
        got = (
            fields.get("employee_id"),
            fields.get("course"),
            fields.get("start_date"),
            fields.get("manager_role"),
        )
        expect(errors, got == (emp, course, start, role), f"{emp}: wrong fields {got}")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
