"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import DocxView, expect, find_output, need_text, run_checker


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    want = {
        "MEM-301": ("Example Manufacturing Ltd", "Gold", "2026-05-01", "2,400"),
        "MEM-302": ("Example Logistics Ltd", "Silver", "2026-05-15", "1,500"),
        "MEM-303": ("Example Retail Group", "Platinum", "2026-06-01", "3,800"),
        "MEM-304": ("Example Services Ltd", "Silver", "2026-06-15", "1,500"),
    }
    for mem, vals in want.items():
        path = find_output(workdir, f"notices/notice_{mem}.docx", errors)
        if path is None:
            continue
        text = DocxView(path).full_text
        need_text(errors, text, [mem, *vals], mem)
        expect(
            errors,
            not any(o in text for o in want if o != mem),
            f"{mem}: another member's id appears",
        )
        expect(errors, "{{" not in text, f"{mem}: placeholder left")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
