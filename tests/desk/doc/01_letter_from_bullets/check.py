"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import DocxView, expect, find_output, need_text, run_checker


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    path = find_output(workdir, "lease_renewal_letter.docx", errors)
    if path is None:
        return errors
    view = DocxView(path)
    text = view.full_text
    need_text(
        errors,
        text,
        [
            "REF-LEASE-408",
            "Suite 4B",
            "2026-06-30",
            "2026-07-01",
            "2028-06-30",
            "$4,850",
            "2026-04-15",
            "Property Management Office",
            "Harbour Business Park",
            "Example Ltd",
        ],
        "letter",
    )
    expect(
        errors,
        "Dear" in text and ("Sincerely" in text or "Regards" in text),
        "letter needs a greeting and a closing",
    )
    expect(errors, len(view.paragraphs) >= 4, "letter should be several paragraphs")
    expect(
        errors,
        not any(p.lstrip().startswith(("-", "*", "•")) for p in view.paragraphs),
        "bullet shorthand left in the letter",
    )
    expect(errors, view.page_breaks == 0, "a one-page letter has no page breaks")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
