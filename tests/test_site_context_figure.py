"""#2947: the public texts name one default context and call 262K the maximum."""

from __future__ import annotations

import json
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def test_the_faq_and_the_front_page_call_262k_the_maximum() -> None:
    faq = (ROOT / "docs" / "community" / "faq.md").read_text(encoding="utf-8")
    line = next(row for row in faq.splitlines() if "262K" in row)
    assert "196,608" in line and "up to 262K" in line, line
    proof = json.loads(
        (ROOT / "website" / "i18n" / "next" / "proof" / "en.json").read_text(encoding="utf-8")
    )
    label = proof["proof.stat2.label"]
    assert proof["proof.stat2.value"] == "262K" and "at most" in label, label
    cell = f'<span class="proof-value">262K</span><span class="proof-label">{label}</span>'
    for page in ("index.html", "en/index.html"):
        html = (ROOT / "website" / page).read_text(encoding="utf-8")
        assert cell in html and '<span class="proof-label">tokens of context</span>' not in html, (
            page
        )
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    assert f"| phone-home connections | {label} | per token |" in readme
