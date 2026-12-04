"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import DocxView, expect, find_output, need_text, run_checker


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "operations_minutes_2026-02-11.docx", errors)
    if path is None:
        return errors
    view = DocxView(path)
    for head in ("Meeting Details", "Decisions", "Action Items"):
        expect(errors, head in view.headings, f"missing section {head}")
    need_text(
        errors,
        view.full_text,
        ["2026-02-11", "Room C-102", "07:00-11:00", "SKU-LBL-90", "Thursday"],
        "minutes",
    )
    table = next(
        (
            t
            for t in view.tables
            if t and t[0] == ["ActionID", "Description", "OwnerRole", "DueDate"]
        ),
        None,
    )
    if table is None:
        errors.append("no ActionID table with the four named columns")
        return errors
    ids = [r[0] for r in table[1:]]
    expect(errors, ids == ["ACT-01", "ACT-02", "ACT-03", "ACT-04"], f"action ids wrong: {ids}")
    due = {r[0]: r[3] for r in table[1:]}
    expect(
        errors,
        due.get("ACT-02") == "2026-02-20" and due.get("ACT-04") == "2026-02-27",
        "due dates wrong",
    )
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
