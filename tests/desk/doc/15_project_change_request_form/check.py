"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import DocxView, expect, find_output, need_text, run_checker


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "change_request_CR-2026-014.docx", errors)
    if path is None:
        return errors
    view = DocxView(path)
    expect(errors, not view.has_placeholders(), "placeholders left")
    fields = {r[0]: r[1] for t in view.tables for r in t if len(r) == 2}
    want = {
        "Change Request ID": "CR-2026-014",
        "Project Name": "Inventory Barcode Upgrade",
        "Requesting Role": "Warehouse Supervisor",
        "Schedule Impact": "+12 business days",
        "Budget Impact": "+$9,400",
        "Revised Go-Live Date": "2026-07-15",
    }
    for key, val in want.items():
        expect(errors, fields.get(key) == val, f"{key} should be {val!r}, got {fields.get(key)!r}")
    risk = {r[0]: r[1] for t in view.tables for r in t if len(r) == 3}
    expect(
        errors,
        risk.get("Scanner Firmware") == "Medium"
        and risk.get("WMS Sync Queue") == "High"
        and risk.get("Label Printer Pool") == "Low",
        "subsystem risk levels wrong",
    )
    need_text(
        errors,
        view.full_text,
        ["Pilot on 5 handheld units", "retry buffer", "ZPL template"],
        "mitigations",
    )
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
