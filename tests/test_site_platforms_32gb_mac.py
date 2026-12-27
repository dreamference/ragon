"""The front page says the same about a 32 GB machine as the docs do (bug #2934).

docs/get-started/will-it-run.md: Linux and Windows refuse a 32 GiB host at start; an Apple M5 Mac
below 36 GB starts with a small-memory warning. The platforms note used to say that every
physical 32 GB machine is refused, in every language.
"""

import json
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SECTION = ROOT / "website" / "i18n" / "next" / "platforms"
LANGS = sorted(p.stem for p in SECTION.glob("*.json"))


def _note(lang: str) -> str:
    return json.loads((SECTION / f"{lang}.json").read_text(encoding="utf-8"))["platforms.any_note"]


def test_the_english_note_limits_the_refusal_to_linux_and_windows() -> None:
    note = _note("en")
    assert "On Linux and Windows, physical 32 GB machines are refused" in note
    assert "Apple M5 Mac" in note and "small-memory warning" in note
    assert "by hand" in note and "install.sh --role node" in note
    assert "unless macOS reports no memory size" in note
    assert "not even one short session fits in the available memory" in note


@pytest.mark.parametrize("lang", LANGS)
def test_every_language_names_the_mac_case(lang: str) -> None:
    # A manual node install, and macOS in the two cases where it still refuses.
    note = _note(lang)
    assert "M5" in note and "install.sh --role node" in note and "macOS" in note


@pytest.mark.parametrize("lang", LANGS)
def test_the_built_front_page_carries_the_note(lang: str) -> None:
    page = (ROOT / "website" / lang / "index.html").read_text(encoding="utf-8")
    assert _note(lang) in page
