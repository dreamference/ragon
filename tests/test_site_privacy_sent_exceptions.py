"""The privacy page's first answer names what is not sent and links the list of what is (bug #3628).

The sentence used to say that Ragon "sends nothing", while docs/reference/privacy.md lists
model requests, searches, downloads and updates. Every language says the same: no telemetry,
analytics or crash reports, a link to that list, the audit command of Linux and the one of Windows,
and that a Mac node has none. The page's description and footer promise no more than that.
"""

import html
import json
import re
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SECTION = ROOT / "website" / "i18n" / "next" / "privacy"
LANGS = sorted(p.stem for p in SECTION.glob("*.json"))
LIST_LINK = (
    "https://ragon.dreamference.ai/docs/reference/privacy/#what-reaches-the-network-and-when"
)


def _sent(lang: str) -> str:
    return json.loads((SECTION / f"{lang}.json").read_text(encoding="utf-8"))["privacy.sent"]


@pytest.mark.parametrize("lang", LANGS)
def test_the_answer_links_the_list_of_what_is_sent(lang: str) -> None:
    assert LIST_LINK in _sent(lang)


@pytest.mark.parametrize("lang", LANGS)
def test_the_answer_names_the_command_of_each_system(lang: str) -> None:
    sent = _sent(lang)
    assert "<code>ragon-admin audit egress</code>" in sent
    assert "<code>ragon audit egress</code>" in sent
    assert "Mac" in sent


def test_the_english_answer_says_which_command_is_whose_and_what_it_traces() -> None:
    sent = _sent("en")
    assert "<code>ragon-admin audit egress</code> on Linux" in sent
    assert "<code>ragon audit egress</code> on Windows" in sent
    assert "agent session" in sent
    assert "covers more than such a session" in sent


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


# Each language's word for "nothing" as the blanket sentences used it.
NOTHING = {
    "ar": "لا شيء|لا يرسل شيئ",
    "bn": "কিছুই",
    "de": "nichts",
    "en": "nothing",
    "es": "nada",
    "fr": "rien",
    "ha": "komai",
    "hi": "कुछ नहीं",
    "id": "tidak ada|apa pun",
    "ja": "何も",
    "mr": "काहीही",
    "pcm": "notin|anything",
    "pt": "nada",
    "ru": "ничего",
    "sw": "hakuna|chochote",
    "te": "ఏమీ",
    "tr": "hiçbir",
    "ur": "کچھ نہیں",
    "vi": "không gì|gì cả",
    "zh": "没有|任何",
}


@pytest.mark.parametrize("lang", LANGS)
def test_neither_the_description_nor_the_footer_promises_nothing(lang: str) -> None:
    footer = json.loads((SECTION.parent / "footer" / f"{lang}.json").read_text(encoding="utf-8"))[
        "footer.trust"
    ]
    description = json.loads((SECTION / f"{lang}.json").read_text(encoding="utf-8"))[
        "privacy.description"
    ]
    page = (ROOT / "website" / lang / "privacy" / "index.html").read_text(encoding="utf-8")
    shown = re.findall(r'<meta name="description" content="([^"]*)">', page)
    shown += re.findall(r'<p class="footer-trust"><a [^>]*>([^<]*)</a>', page)
    assert len(shown) == 2
    for text in (description, footer, *map(html.unescape, shown)):
        assert not re.search(NOTHING[lang], text, re.IGNORECASE), text


@pytest.mark.parametrize("name", ["mkdocs.yml", "README.md"])
def test_the_docs_and_readme_line_does_not_promise_nothing(name: str) -> None:
    text = (ROOT / name).read_text(encoding="utf-8")
    assert "Ragon sends nothing" not in text
    assert "Ragon sends no telemetry, analytics or crash reports" in text


def test_the_table_of_what_reaches_the_network_has_the_commands_the_agent_runs() -> None:
    page = (ROOT / "docs" / "reference" / "privacy.md").read_text(encoding="utf-8")
    section = page.split("## What reaches the network, and when", 1)[1].split("\n## ", 1)[0]
    rows = [line for line in section.splitlines() if line.startswith("| ")]
    assert any(
        "command" in row and "agent" in row and "#air-gapped-sessions" in row for row in rows
    ), rows


# Each language's word for telemetry: the headline names what does not leave, as the footer does.
TELEMETRY = {
    "ar": "قياسات",
    "bn": "টেলিমেট্রি",
    "de": "Telemetrie",
    "en": "telemetry",
    "es": "telemetría",
    "fr": "télémétrie",
    "ha": "telemetry",
    "hi": "टेलीमेट्री",
    "id": "telemetri",
    "ja": "テレメトリ",
    "mr": "टेलिमेट्री",
    "pcm": "telemetry",
    "pt": "telemetria",
    "ru": "Телеметрия",
    "sw": "telemetri",
    "te": "టెలిమెట్రీ",
    "tr": "telemetri",
    "ur": "ٹیلی میٹری",
    "vi": "telemetry",
    "zh": "遥测",
}


@pytest.mark.parametrize("lang", LANGS)
def test_the_headline_names_what_does_not_leave_the_machine(lang: str) -> None:
    """Prompts, searches and downloads do leave it, so "nothing" was wrong (tracker #3628)."""
    page = html.unescape((ROOT / "website" / lang / "index.html").read_text(encoding="utf-8"))
    for name, key in (
        ("top", "top.tagline"),
        ("hero", "hero.lede"),
        ("features", "features.c2_h"),
        ("features", "features.c2_alt"),
    ):
        strings = json.loads((SECTION.parent / name / f"{lang}.json").read_text(encoding="utf-8"))
        assert TELEMETRY[lang] in strings[key], (key, strings[key])
        # Of the four the page shows only the feature's heading; the others are corrected in the source too.
        assert key != "features.c2_h" or strings[key] in page, key


def test_no_english_page_or_picture_says_that_nothing_leaves() -> None:
    names = ("README.md", "docs/index.md", "website/index.html", "website/en/index.html")
    pictures = ("website/assets/og/main.svg", "website/assets/svg/feature-2.svg")
    for name in (*names, *pictures):
        text = (ROOT / name).read_text(encoding="utf-8")
        assert "Nothing leaves" not in text, name
