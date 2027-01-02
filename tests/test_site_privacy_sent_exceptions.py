"""The privacy wording the site shows (owner, 2027-01-02).

The front page and the footer keep the words that were live before 0.9.12, and the table of what reaches the
network (docs/reference/privacy.md) says the rest. Tracker #3628 had asked for narrower words; the owner chose these.
"""

import html
import json
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SECTION = ROOT / "website" / "i18n" / "next" / "privacy"
LANGS = sorted(p.stem for p in SECTION.glob("*.json"))
LIST_LINK = (
    "https://ragon.dreamference.ai/docs/reference/privacy/#what-reaches-the-network-and-when"
)


# Each language's words for "by default", as the telemetry sentences use them.
BY_DEFAULT = {
    "ar": "افتراضي",
    "bn": "ডিফল্ট",
    "de": "standardmäßig",
    "en": "by default",
    "es": "por defecto",
    "fr": "par défaut",
    "ha": "bisa tsoho",
    "hi": "डिफ़ॉल्ट",
    "id": "secara bawaan",
    "ja": "既定",
    "mr": "डीफॉल्ट",
    "pcm": "by default",
    "pt": "por predefinição",
    "ru": "по умолчанию",
    "sw": "chaguo-msingi",
    "te": "డిఫాల్ట్",
    "tr": "varsay\u0131lan",
    "ur": "ڈیفالٹ",
    "vi": "mặc định",
    "zh": "默认",
}


def _page(lang: str, *parts: str) -> str:
    return (ROOT / "website" / lang / Path(*parts) / "index.html").read_text(encoding="utf-8")


def _sent(lang: str) -> str:
    return json.loads((SECTION / f"{lang}.json").read_text(encoding="utf-8"))["privacy.sent"]


def test_the_mac_guide_gives_linux_its_own_audit_command() -> None:
    text = (ROOT / "docs" / "nodes" / "mac.md").read_text(encoding="utf-8")
    item = next(line for line in text.splitlines() if line.startswith("- **Network audit.**"))
    assert "`ragon-admin audit egress` on Linux" in item
    assert "`ragon audit egress` on Windows" in item
    assert "Mac node has no" in item


def test_the_english_heading_does_not_promise_nothing() -> None:
    heading = json.loads((SECTION / "en.json").read_text(encoding="utf-8"))["privacy.sent_heading"]
    assert "nothing" not in heading.lower()


def _rows() -> list[str]:
    page = (ROOT / "docs" / "reference" / "privacy.md").read_text(encoding="utf-8")
    section = page.split("## What reaches the network, and when", 1)[1].split("\n## ", 1)[0]
    return [line for line in section.splitlines() if line.startswith("| ")]


def test_the_table_of_what_reaches_the_network_has_the_commands_the_agent_runs() -> None:
    rows = _rows()
    assert any(
        "command" in row and "agent" in row and "#air-gapped-sessions" in row for row in rows
    ), rows


def test_the_row_for_commands_minds_the_sandbox_network_setting() -> None:
    (row,) = [r for r in _rows() if "command" in r and "agent" in r]
    assert "permissions.md#the-network" in row, row
    assert "network access" in row, row
    assert "network unless" not in row, row


def test_the_table_names_where_an_exported_telemetry_record_goes() -> None:
    (row,) = [r for r in _rows() if "telemetry" in r.lower()]
    for words in ("administrator", "Mac or Windows node", "off by default", "collector", "HTTPS"):
        assert words in row, row


@pytest.mark.parametrize("lang", LANGS)
def test_the_site_keeps_the_wording_the_owner_chose(lang: str) -> None:
    def string(section: str, key: str) -> str:
        path = SECTION.parent / section / f"{lang}.json"
        return json.loads(path.read_text(encoding="utf-8"))[key]

    page = html.unescape((ROOT / "website" / lang / "index.html").read_text(encoding="utf-8"))
    for section, key in (("features", "features.c2_h"), ("footer", "footer.trust")):
        assert string(section, key) in page, key
        assert BY_DEFAULT[lang] not in string(section, key).lower(), key


def test_the_english_wording_and_no_api_sentence_under_the_headline() -> None:
    page = (ROOT / "website" / "en" / "index.html").read_text(encoding="utf-8")
    assert "Nothing leaves the machine" in page and "Ragon sends nothing" in page
    for name in ("README.md", "mkdocs.yml"):
        assert "Ragon sends nothing" in (ROOT / name).read_text(encoding="utf-8"), name
    for name in ("README.md", "docs/index.md", "website/index.html", "website/en/index.html"):
        assert "API support varies" not in (ROOT / name).read_text(encoding="utf-8"), name
