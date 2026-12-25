"""The privacy page's first answer names what is not sent and links the list of what is (bug #3628).

The sentence used to say that Ragon "sends nothing", while docs/reference/privacy.md lists
model requests, searches, downloads and updates. Every language says the same: no telemetry,
analytics or crash reports, a link to that list, and no audit command that a Mac node lacks.
"""

import json
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SECTION = ROOT / "website" / "i18n" / "next" / "privacy"
LANGS = sorted(p.stem for p in SECTION.glob("*.json"))
LIST_LINK = "https://ragon.dreamference.ai/docs/reference/privacy/#what-reaches-the-network-and-when"


def _sent(lang: str) -> str:
    return json.loads((SECTION / f"{lang}.json").read_text(encoding="utf-8"))["privacy.sent"]


@pytest.mark.parametrize("lang", LANGS)
def test_the_answer_links_the_list_of_what_is_sent(lang: str) -> None:
    assert LIST_LINK in _sent(lang)


@pytest.mark.parametrize("lang", LANGS)
def test_the_answer_does_not_send_everyone_to_the_linux_only_command(lang: str) -> None:
    assert "ragon-admin audit egress" not in _sent(lang)


def test_the_english_answer_is_not_the_blanket_sentence() -> None:
    sent = _sent("en")
    assert "sends nothing" not in sent
    assert "no telemetry" in sent and "no analytics" in sent and "no crash reports" in sent
    assert "Mac" in sent


@pytest.mark.parametrize("lang", LANGS)
def test_the_built_page_carries_the_answer(lang: str) -> None:
    page = (ROOT / "website" / lang / "privacy" / "index.html").read_text(encoding="utf-8")
    assert LIST_LINK in page


def test_the_english_heading_does_not_promise_nothing() -> None:
    heading = json.loads((SECTION / "en.json").read_text(encoding="utf-8"))["privacy.sent_heading"]
    assert "nothing" not in heading.lower()
