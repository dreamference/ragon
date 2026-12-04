"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import PptxView, expect, resolve_output, run_checker


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    out = resolve_output(workdir, "ops_meeting.pptx")
    if out is None:
        return ["missing output file ops_meeting.pptx"]
    v = PptxView(out)
    expect(errors, v.slide_count == 6, f"expected 6 slides, found {v.slide_count}")
    if v.slide_count != 6:
        return errors
    expect(
        errors,
        "Warehouse Operations" in v.slide_text(0) + v.slide_title(0),
        "title slide lacks the meeting name",
    )
    want = [
        ("Safety", ["2 near-miss", "24 March"]),
        ("Throughput", ["9,400", "8,700"]),
        ("Staffing", ["3 temporary", "2 pickers"]),
        ("Budget", ["$18,500"]),
        ("Action", ["20 March", "dock schedule"]),
    ]
    for i, (key, facts) in enumerate(want, start=1):
        expect(
            errors,
            key.lower() in v.slide_title(i).lower(),
            f"slide {i + 1} title should mention {key}",
        )
        for fact in facts:
            expect(errors, fact in v.slide_text(i), f"slide {i + 1} is missing {fact!r}")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
