"""#2947: the public texts name one default context and call 262K the maximum."""

from __future__ import annotations

import json
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def test_the_faq_and_the_front_page_call_262k_the_maximum() -> None:
    faq = (ROOT / "docs" / "community" / "faq.md").read_text(encoding="utf-8")
    line = next(row for row in faq.splitlines() if "262K" in row)
    assert "196,608" in line and "up to 262K" in line, line
    strings = json.loads((ROOT / "website" / "i18n" / "en.json").read_text(encoding="utf-8"))
    text = strings["new.c2_p"]
    assert "196,608" in text and "up to 262K" in text, text
