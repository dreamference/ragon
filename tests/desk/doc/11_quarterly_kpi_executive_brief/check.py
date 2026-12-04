"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import DocxView, expect, find_output, need_text, run_checker


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "support_kpi_brief.docx", errors)
    if path is None:
        return errors
    view = DocxView(path)
    for head in ("Monthly Metrics", "SLA Breaches by Category", "Key Takeaways"):
        expect(
            errors,
            head in view.headings,
            f"missing {head}",
        )
    text = view.full_text
    need_text(errors, text, ["1,840", "94.5", "26", "Network", "11"], "brief")
    cats = {r[0]: r[1] for t in view.tables for r in t if len(r) == 2}
    expect(
        errors,
        cats.get("Network") == "11" and cats.get("Billing") == "6" and cats.get("Portal") == "4",
        "breach table wrong",
    )
    months = {r[0]: r[1] for t in view.tables for r in t if len(r) == 4}
    expect(
        errors,
        months.get("2026-03") == "490" and months.get("2026-04") == "470",
        "monthly table wrong",
    )
    expect(errors, len(view.tables) >= 2, "two tables required")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
