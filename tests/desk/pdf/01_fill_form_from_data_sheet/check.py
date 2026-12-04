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
    path = find_output(workdir, "vendor_form_filled.pdf", errors)
    if path is None:
        return errors
    fields = PdfView(path).form_fields()
    want = {
        "company": "Example Components Ltd",
        "contact_role": "Procurement Officer",
        "email": "procurement@example.test",
        "phone": "+44 20 7946 0100",
        "country": "United Kingdom",
    }
    for name, val in want.items():
        expect(
            errors,
            fields.get(name) == val,
            f"field {name} should be {val!r}, got {fields.get(name)!r}",
        )
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
