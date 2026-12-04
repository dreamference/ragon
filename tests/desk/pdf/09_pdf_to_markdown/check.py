"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import (
    expect,
    find_output,
    need_text,
    run_checker,
)


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "shift_handbook.md", errors)
    if path is None:
        return errors
    lines = [ln.rstrip() for ln in path.read_text(encoding="utf-8").splitlines() if ln.strip()]
    expect(
        errors,
        [ln for ln in lines if ln.startswith("# ")] == ["# Shift Handbook"],
        "title must be one # heading",
    )
    heads = [ln for ln in lines if ln.startswith("## ")]
    expect(
        errors,
        heads == ["## 1. Purpose", "## 2. Shift Rules", "## 3. Reporting"],
        f"section headings wrong: {heads}",
    )
    bullets = [ln for ln in lines if ln.startswith("- ")]
    expect(errors, len(bullets) == 7, f"expected 7 bullets, got {len(bullets)}")
    need_text(
        errors,
        "\n".join(lines),
        [
            "- Shifts start at 06:00, 14:00 and 22:00.",
            "- Breaks are 30 minutes.",
            "- Escalate safety events at once.",
        ],
        "markdown",
    )
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
