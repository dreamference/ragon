"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import DocxView, expect, find_output, need_text, run_checker


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "warehouse_manual.docx", errors)
    if path is None:
        return errors
    view = DocxView(path)
    paras = view.paragraphs
    expect(
        errors,
        bool(paras) and paras[0] == "Warehouse Operations Manual",
        "main title must be first",
    )
    expect(errors, "Chapter Index" in paras, "missing Chapter Index")
    table = next(
        (t for t in view.tables if t and t[0] == ["Chapter", "Title", "DocumentCode", "OwnerRole"]),
        None,
    )
    expect(
        errors,
        table is not None and [r[2] for r in table[1:]] == ["DOC-WH-01", "DOC-WH-02", "DOC-WH-03"],
        "chapter index table wrong",
    )
    idx = [
        next((i for i, p in enumerate(paras) if p.startswith(f"Chapter {n}:")), -1)
        for n in (1, 2, 3)
    ]
    expect(errors, -1 not in idx and idx == sorted(idx), f"chapters missing or out of order: {idx}")
    expect(errors, view.page_breaks >= 2, "page breaks between chapters missing")
    need_text(errors, view.full_text, ["30 minutes", "Zone C-Cold", "dual barcode"], "manual")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
