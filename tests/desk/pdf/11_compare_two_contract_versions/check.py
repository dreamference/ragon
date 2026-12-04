"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import (
    expect,
    find_output,
    run_checker,
)


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "changes.md", errors)
    if path is None:
        return errors
    text = path.read_text(encoding="utf-8")
    bullets = [ln for ln in text.splitlines() if ln.strip().startswith(("-", "*"))]
    expect(errors, len(bullets) == 3, f"expected 3 change bullets, got {len(bullets)}")
    for old, new in (("30 days", "45 days"), ("$120", "$135"), ("12 months", "18 months")):
        expect(
            errors, any(old in b and new in b for b in bullets), f"change {old} -> {new} missing"
        )
    expect(
        errors,
        not any("60 days" in b or "Notice" in b for b in bullets),
        "an unchanged clause is listed",
    )
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
