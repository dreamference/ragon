"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import DocxView, expect, find_output, need_text, run_checker


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "job_posting_ROLE-OPS-04.docx", errors)
    if path is None:
        return errors
    view = DocxView(path)
    for head in ("Role Summary", "Required Qualifications", "Preferred Qualifications"):
        expect(errors, head in view.headings, f"missing section {head}")
    need_text(
        errors,
        view.full_text,
        [
            "Logistics Coordinator",
            "ROLE-OPS-04",
            "$68,000",
            "$78,000",
            "Central Warehouse",
            "Operations Lead",
            "freight scheduling",
            "Dangerous-goods",
            "Cycle-count",
        ],
        "posting",
    )
    expect(
        errors,
        "ROLE-OPS-0" not in view.full_text.replace("ROLE-OPS-04", ""),
        "another role code appears",
    )
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
