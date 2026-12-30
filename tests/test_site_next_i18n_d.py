"""The new front page's translated strings (website/i18n/next), checked per section and per language.

Every section's English keys must be present in each of the five languages, filled in, and
translated: a value equal to the English one is allowed only when it is made of names, commands,
paths and numbers. Each language must use its own script, digits must be Western, and the
brand and product names that the English uses must stay in the translation.
"""

from __future__ import annotations

import json
import re
import unicodedata
from collections.abc import Iterator
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
I18N = REPO / "website" / "i18n" / "next"
LANGS = ("pcm", "pt", "ru", "sw", "te")
SECTIONS = (
    "assist",
    "companies",
    "top",
    "hero",
    "hero-machines",
    "hero-demo",
    "features",
    "surfaces",
    "desktop-app",
    "docs-map",
    "editor",
    "platforms",
    "fc",
    "proof",
    "benchmarks",
    "compare",
    "comparison",
    "faq",
    "cta",
    "footer",
    "privacy",
)
BRANDS = (
    "SGLang",
    "Claude Code",
    "Codex",
    "macOS",
    "Windows",
    "Ubuntu",
    "Debian",
    "Alpine",
    "tok/s",
    "Ragon",
    "Dreamference",
    "GB10",
    "DGX Spark",
    "NVIDIA",
    "Night Shift",
    "Ask and Work",
    "ragon-admin",
    "ragon-serve",
    "ragon web",
    "Qwen3.8-27B",
    "NVFP4",
    "DGX OS",
    "Ubuntu",
    "Docker",
    "GitHub",
    "PowerShell",
    "VS Code",
    "JetBrains",
    "Linux",
    "macOS",
    "Windows",
    "AGPL",
    "MIT",
    "LICENSE",
    "Python",
    "Git",
    "SWE-bench",
    "audit egress",
    "Global Privacy Control",
    "Do Not Track",
)
# Characters that mark a value as a command, path, URL or setting rather than prose.
# Keys pinned to their English text by tests/test_site_next_build.py.
PINNED_ENGLISH = {
    "hero-demo.work",
    "features.agent1",
    "features.agent2",
    "features.agent3",
    "features.agent4",
    "features.audit_cmd",
    "features.branch_name1",
    "features.branch_name2",
    "features.branch_name3",
    "features.callers_code",
    "features.callers_file",
    "features.definition_code",
    "features.definition_file",
    "features.fetch1",
    "features.fetch2",
    "features.gap_cmd",
    "features.index_cmd",
    "features.night_cmd",
    "features.patch",
    "features.patch_file",
    "features.query",
    "features.refused_tools",
    "features.search_cmd",
    "features.test1",
    "features.test2",
    "features.test3",
    "features.test_file",
    "features.unit",
    "features.desktop_title",
    "surfaces.client_command",
    "surfaces.status_command",
    "surfaces.phone_reply",
    "platforms.node0",
    "platforms.node1",
    "platforms.node2",
    "platforms.node3",
    "platforms.node4",
    "platforms.node5",
    "platforms.node6",
    "platforms.node7",
    "hero.github",
    "footer.night",
    "hero-demo.address",
    "hero-demo.brand",
    "hero-demo.failure",
    "hero-demo.path",
    "hero-demo.project_name",
    "hero-demo.success",
    "privacy.entity",
}
COMMAND_CHARS = re.compile(r"[/|=<>\"$\-_.:()\[\]{};&]")
WORD = re.compile(r"[^\W\d_]{2,}")
SCRIPT_CHARS = {
    "ru": re.compile(r"[Ѐ-ӿ]"),
    "te": re.compile(r"[ఀ-౿]"),
}
FOREIGN_CHARS = {
    "pcm": re.compile(r"[Ѐ-ӿఀ-౿]"),
    "pt": re.compile(r"[Ѐ-ӿఀ-౿]"),
    "sw": re.compile(r"[Ѐ-ӿఀ-౿]"),
}


def _load(path: Path) -> dict[str, str]:
    return json.loads(path.read_text(encoding="utf-8"))


def _english(section: str) -> dict[str, str]:
    return _load(I18N / section / "en.json")


def _translated(section: str, lang: str) -> dict[str, str]:
    return _load(I18N / section / f"{lang}.json")


def _rows() -> Iterator[tuple[str, str, str, str, str]]:
    """Yield (section, language, key, English value, translated value) for every present key."""
    for section in SECTIONS:
        english = _english(section)
        for lang in LANGS:
            for key, value in _translated(section, lang).items():
                yield section, lang, key, english.get(key, ""), value


def _words_left(value: str) -> list[str]:
    """Words left in a value once names, commands, paths and numbers are removed.

    A value with a command character or a line break is a command or a setting and is exempt.
    """
    if "\n" in value or COMMAND_CHARS.search(value):
        return []
    rest = value
    for brand in BRANDS:
        rest = re.sub(re.escape(brand), " ", rest, flags=re.IGNORECASE)
    return WORD.findall(rest)


def test_strings_complete_d_sections_are_those_in_the_repo() -> None:
    present = sorted(p.name for p in I18N.iterdir() if p.is_dir())
    assert present == sorted(SECTIONS)


def test_strings_complete_d_every_section_has_every_language_file() -> None:
    missing = [
        f"{section}/{lang}.json"
        for section in SECTIONS
        for lang in LANGS
        if not (I18N / section / f"{lang}.json").is_file()
    ]
    assert not missing, f"missing language files: {missing}"


def test_strings_complete_d_keys_match_english_exactly() -> None:
    problems = []
    for section in SECTIONS:
        english = set(_english(section))
        for lang in LANGS:
            keys = set(_translated(section, lang))
            if keys != english:
                problems.append(
                    f"{section}/{lang}: missing {sorted(english - keys)}, "
                    f"extra {sorted(keys - english)}"
                )
    assert not problems, "\n".join(problems)


def test_strings_complete_d_values_are_non_empty_strings() -> None:
    problems = [
        f"{lang} {section}/{key}"
        for section, lang, key, _en, value in _rows()
        if not isinstance(value, str) or not value.strip()
    ]
    assert not problems, f"empty or non-string values: {problems}"


def test_strings_complete_d_values_differ_from_english_unless_names_or_numbers() -> None:
    problems = [
        f"{lang} {section}/{key}: {value!r}"
        for section, lang, key, en, value in _rows()
        if value == en and key not in PINNED_ENGLISH and _words_left(value)
    ]
    assert not problems, "values equal to English:\n" + "\n".join(problems)


def test_strings_complete_d_each_language_uses_its_own_script() -> None:
    problems = []
    for section, lang, key, en, value in _rows():
        if value == en:
            continue
        if lang in SCRIPT_CHARS and not SCRIPT_CHARS[lang].search(value):
            problems.append(f"{lang} {section}/{key}: no {lang} script in {value!r}")
        if lang in FOREIGN_CHARS and FOREIGN_CHARS[lang].search(value):
            problems.append(f"{lang} {section}/{key}: foreign script in {value!r}")
    assert not problems, "\n".join(problems)


def test_strings_complete_d_digits_are_western() -> None:
    problems = [
        f"{lang} {section}/{key}: {ch!r} in {value!r}"
        for section, lang, key, _en, value in _rows()
        for ch in value
        if unicodedata.category(ch) == "Nd" and ch not in "0123456789"
    ]
    assert not problems, "\n".join(problems)


def test_strings_complete_d_names_stay_when_the_english_has_them() -> None:
    problems = [
        f"{lang} {section}/{key}: lost {brand!r}"
        for section, lang, key, en, value in _rows()
        for brand in BRANDS
        if brand in en and brand not in value
    ]
    assert not problems, "\n".join(problems)


TR_REVIEW_D_LANGS = ("pcm", "pt", "ru", "sw", "te")
TR_REVIEW_D_TAG = re.compile(r"</?[a-zA-Z][^>]*>|&[a-zA-Z#0-9]+;")
TR_REVIEW_D_PLACEHOLDER = re.compile(r"\{\{[^{}]*\}\}|\{[^{}]*\}|%[sd]|\$\{[^}]*\}|\[\[[^\]]*\]\]")
# English function words that never occur in Portuguese, Swahili, Russian or Telugu prose.
TR_REVIEW_D_ENGLISH_WORDS = {
    "the",
    "and",
    "with",
    "your",
    "you",
    "is",
    "are",
    "from",
    "this",
    "that",
    "will",
    "can",
    "our",
    "it",
    "by",
    "or",
    "be",
    "of",
    "for",
    "to",
}
# Nigerian Pidgin sentences carry at least one of these markers; a long value without any is English.
TR_REVIEW_D_PIDGIN_MARKERS = re.compile(
    r"\b(dey|di|wey|na|no|im|dem|fit|wetin|oda|dis|dat|una|am|abi|don|gi|komot|e)\b",
    re.IGNORECASE,
)


def test_tr_review_d_placeholders_and_tags_match_english() -> None:
    problems = []
    for section, lang, key, en, value in _rows():
        if lang not in TR_REVIEW_D_LANGS or key in PINNED_ENGLISH or not en:
            continue
        if sorted(TR_REVIEW_D_TAG.findall(en)) != sorted(TR_REVIEW_D_TAG.findall(value)):
            problems.append(f"{lang} {section}/{key}: tags differ from English")
        if sorted(TR_REVIEW_D_PLACEHOLDER.findall(en)) != sorted(
            TR_REVIEW_D_PLACEHOLDER.findall(value)
        ):
            problems.append(f"{lang} {section}/{key}: placeholders differ from English")
    assert not problems, "\n".join(problems)


def test_tr_review_d_no_english_function_words_left() -> None:
    problems = []
    for section, lang, key, en, value in _rows():
        if lang == "pcm" or value == en:
            continue
        stray = sorted({w.lower() for w in _words_left(value)} & TR_REVIEW_D_ENGLISH_WORDS)
        if stray:
            problems.append(f"{lang} {section}/{key}: English words {stray} in {value!r}")
    assert not problems, "\n".join(problems)


def test_tr_review_d_pidgin_long_values_are_pidgin() -> None:
    problems = []
    for section, lang, key, en, value in _rows():
        if lang != "pcm" or value == en or len(value) <= 40:
            continue
        if not TR_REVIEW_D_PIDGIN_MARKERS.search(value):
            problems.append(f"pcm {section}/{key}: no Pidgin marker in {value!r}")
    assert not problems, "\n".join(problems)
