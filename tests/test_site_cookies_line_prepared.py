"""R47: the cookies line is prepared next to the privacy claim and is not deployed yet."""

from __future__ import annotations

import json
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SITE = ROOT / "website"
PREPARED = SITE / "src" / "next" / "prepared" / "cookies-line.json"


def test_the_line_says_both_plainly_and_sits_after_a_real_privacy_claim():
    prepared = json.loads(PREPARED.read_text(encoding="utf-8"))
    line = prepared["string"].lower()
    assert "sends nothing" in line and "cookies" in line and "count visits" in line
    section = prepared["place"]["section"]
    strings = json.loads((SITE / "i18n" / "next" / section / "en.json").read_text())
    assert prepared["place"]["after_key"] in strings
    assert "Nothing leaves the machine" in strings[prepared["place"]["after_key"]]


def test_the_line_is_not_deployed_yet():
    key = json.loads(PREPARED.read_text(encoding="utf-8"))["key"]
    for path in [*(SITE / "i18n").rglob("*.json"), *(SITE / "src" / "next").rglob("*.html")]:
        assert key not in path.read_text(encoding="utf-8"), path
    for path in (SITE / "src" / "next" / "pending").glob("*.json"):
        assert key not in path.read_text(encoding="utf-8"), path
