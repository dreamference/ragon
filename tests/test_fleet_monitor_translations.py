"""The fleet monitor's message table in every language of Admin mode (FM-13, RQ-35.2)."""

import json
import re
from pathlib import Path
from typing import Final

import pytest

REPO: Final[Path] = Path(__file__).resolve().parent.parent
MESSAGES: Final[Path] = REPO / "ragon-rs" / "node-monitor" / "messages"
UI_TABLES: Final[Path] = REPO / "desktop" / "ui" / "i18n"
LANGUAGES: Final[tuple[str, ...]] = tuple(
    sorted(p.stem for p in UI_TABLES.glob("*.json") if p.stem != "en")
)
FIRST_LINE_LIMIT: Final[int] = 60
FIRST_LINES: Final[tuple[str, ...]] = (
    "fleet.red", "fleet.still_red", "fleet.morning_first", "fleet.morning_first.more",
    "fleet.green.one", "fleet.morning_first.amber", "fleet.morning_first.green",
    "fleet.green", "fleet.first_contact", "fleet.phone_path", "fleet.red.group",
    "fleet.red.group.one",
)  # fmt: skip
SAMPLE: Final[dict[str, str]] = {
    "node": "n" * 16, "component": "c" * 8, "day": "99", "reason": "r", "count": "99",
    "nodes": "99",
}  # fmt: skip
SCRIPTS: Final[dict[str, str]] = {
    "ar": "\u0600-\u06ff",
    "ur": "\u0600-\u06ff",
    "bn": "\u0980-\u09ff",
    "hi": "\u0900-\u097f",
    "mr": "\u0900-\u097f",
    "te": "\u0c00-\u0c7f",
    "ru": "\u0400-\u04ff",
    "ja": "\u3040-\u30ff\u4e00-\u9fff",
    "zh": "\u4e00-\u9fff",
}
PLACEHOLDER: Final[re.Pattern[str]] = re.compile(r"\{[^{}]*\}")


def load(lang: str) -> dict[str, str]:
    data = json.loads((MESSAGES / f"{lang}.json").read_text(encoding="utf-8"))
    assert isinstance(data, dict)
    return data


def test_the_languages_are_the_nineteen_other_languages_of_admin_mode() -> None:
    assert len(LANGUAGES) == 19
    assert {p.stem for p in MESSAGES.glob("*.json")} == {"en", *LANGUAGES}


@pytest.mark.parametrize("lang", LANGUAGES)
def test_translation(lang: str) -> None:
    en, table = load("en"), load(lang)
    assert list(table) == list(en), "same keys in the same order"
    for key, source in en.items():
        text = table[key]
        assert isinstance(text, str) and text.strip(), key
        assert sorted(PLACEHOLDER.findall(text)) == sorted(PLACEHOLDER.findall(source)), key
        assert "\n" not in text, key
        if PLACEHOLDER.sub("", source).strip(" ,"):
            assert text != source, f"{key} left untranslated"
        assert not re.search(r"[/\\~@]|https?:|\d+\.\d+\.\d+\.\d+", text), key
    if lang in SCRIPTS:
        native = re.compile(f"[{SCRIPTS[lang]}]")
        for key, text in table.items():
            if PLACEHOLDER.sub("", text).strip(" ,:"):
                assert native.search(text), f"{key} is not in the native script"
    for key in FIRST_LINES:
        line = table[key].format(**SAMPLE)
        assert len(line) <= FIRST_LINE_LIMIT, (key, len(line))
