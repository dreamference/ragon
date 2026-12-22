"""Tests of the new front page's translated strings (ha, hi, id, ja, mr): key sets, values, scripts and names."""

from __future__ import annotations

import json
import re
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
NEXT = ROOT / "website" / "i18n" / "next"
LANGS = ("ha", "hi", "id", "ja", "mr")
SECTIONS = sorted(p.name for p in NEXT.iterdir() if p.is_dir())

# Brands and product names that stay as written in every language.
BRANDS = (
    "Ragon",
    "ragon-serve",
    "ragon-admin",
    "GB10",
    "NVIDIA",
    "DGX Spark",
    "DGX OS",
    "GitHub",
    "VS Code",
    "JetBrains",
    "PowerShell",
    "Docker",
    "Python",
    "Git",
    "Ubuntu",
    "Linux",
    "macOS",
    "Windows",
    "Qwen3.8-27B",
    "NVFP4",
    "Night Shift",
    "SWE-bench",
)
# Words that may stay in English: brand names, codes, licence names and single tokens.
NAME_WORDS = {
    "sglang",
    "claude",
    "codex",
    "tok",
    "s",
    "macos",
    "windows",
    "debian",
    "alpine",
    "ragon",
    "ragon-serve",
    "ragon-admin",
    "gb10",
    "nvidia",
    "dgx",
    "spark",
    "os",
    "github",
    "vs",
    "code",
    "jetbrains",
    "powershell",
    "docker",
    "python",
    "git",
    "ubuntu",
    "linux",
    "mac",
    "qwen3.8-27b",
    "nvfp4",
    "night",
    "shift",
    "swe-bench",
    "mit",
    "agpl",
    "web",
    "ai",
    "drafter",
    "lan",
    "pdf",
    "ps1",
    "sh",
    "ok",
    "cli",
    "api",
    "ui",
    "ask",
    "work",
}
# Keys whose text is a command, a URL or a code sample: kept byte-identical to English in every language.
COMMAND_KEYS = frozenset(
    {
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
        "comparison.sources.ollama_repo",
        "comparison.sources.ollama_site",
        "comparison.sources.llamacpp_repo",
        "comparison.sources.lmstudio_site",
        "editor.snippet",
        "surfaces.t1_cmd",
        "surfaces.t2_cmd",
        "surfaces.t3_cmd",
        "surfaces.t4_cmd",
        "surfaces.term_cmd",
        "surfaces.diff_del",
        "surfaces.diff_add",
        "surfaces.diff_run",
    }
)
NUMBER_TOKEN = re.compile(r"\b\d[\dA-Za-z.\-]*")
WORD = re.compile(r"[A-Za-z][A-Za-z0-9.\-]*")
DIGIT_BLOCKS = re.compile(r"[\u0660-\u0669\u06F0-\u06F9\u0966-\u096F\uFF10-\uFF19]")
DEVANAGARI = re.compile(r"[\u0900-\u097F]")
JAPANESE = re.compile(r"[\u3040-\u30FF\u3400-\u9FFF\uFF66-\uFF9F]")
NON_LATIN_SCRIPT = re.compile(r"[\u0900-\u097F\u0600-\u06FF\u3040-\u30FF\u3400-\u9FFF]")


# Keys pinned to their English text by tests/test_site_next_build.py.
PINNED_ENGLISH = {"privacy.entity", "comparison.ragon.licence"}  # a licence identifier


def _load(lang: str, section: str) -> dict[str, str]:
    return json.loads((NEXT / section / f"{lang}.json").read_text(encoding="utf-8"))


def _english(section: str) -> dict[str, str]:
    return json.loads((NEXT / section / "en.json").read_text(encoding="utf-8"))


def _is_name_only(value: str) -> bool:
    """True when every word left after dropping numbers is a brand or product name."""
    rest = NUMBER_TOKEN.sub(" ", value)
    words = [w.lower() for w in WORD.findall(rest)]
    return all(w in NAME_WORDS for w in words)


def _is_command(key: str) -> bool:
    return key in COMMAND_KEYS or key in PINNED_ENGLISH


def _pairs(lang: str):
    for section in SECTIONS:
        en = _english(section)
        tr = _load(lang, section)
        for key, en_value in en.items():
            yield key, en_value, tr[key]


@pytest.mark.parametrize("lang", LANGS)
def test_strings_complete_c_key_sets_match_english(lang: str) -> None:
    for section in SECTIONS:
        en_keys = list(_english(section))
        tr_keys = list(_load(lang, section))
        assert tr_keys == en_keys, f"{lang}/{section}: keys differ from en.json in order or set"


@pytest.mark.parametrize("lang", LANGS)
def test_strings_complete_c_values_are_non_empty(lang: str) -> None:
    empty = [
        key for key, _en, value in _pairs(lang) if not isinstance(value, str) or not value.strip()
    ]
    assert not empty, f"{lang}: empty values for {empty}"


@pytest.mark.parametrize("lang", LANGS)
def test_strings_complete_c_no_english_copy_except_names_and_numbers(lang: str) -> None:
    copied = []
    for key, en_value, value in _pairs(lang):
        if (
            value != en_value
            or key in COMMAND_KEYS
            or key in PINNED_ENGLISH
            or _is_name_only(en_value)
        ):
            continue
        copied.append(key)
    assert not copied, f"{lang}: values left in English: {copied}"


@pytest.mark.parametrize("lang", LANGS)
def test_strings_complete_c_command_values_are_byte_identical(lang: str) -> None:
    changed = [
        key for key, en_value, value in _pairs(lang) if key in COMMAND_KEYS and value != en_value
    ]
    assert not changed, f"{lang}: command or URL values must stay byte-identical: {changed}"


@pytest.mark.parametrize("lang", LANGS)
def test_strings_complete_c_brand_names_are_kept(lang: str) -> None:
    lost = []
    for key, en_value, value in _pairs(lang):
        for brand in BRANDS:
            if brand in en_value and brand not in value:
                lost.append((key, brand))
    assert not lost, f"{lang}: brand names missing from translation: {lost}"


@pytest.mark.parametrize("lang", LANGS)
def test_strings_complete_c_script_matches_language(lang: str) -> None:
    wrong = []
    for key, en_value, value in _pairs(lang):
        if value == en_value or _is_name_only(en_value):
            continue
        if lang in ("hi", "mr") and not DEVANAGARI.search(value):
            wrong.append(key)
        if lang == "ja" and not JAPANESE.search(value):
            wrong.append(key)
        if lang in ("ha", "id") and NON_LATIN_SCRIPT.search(value):
            wrong.append(key)
    assert not wrong, f"{lang}: values not in the language's script: {wrong}"


def test_strings_complete_c_western_digits_only() -> None:
    bad = []
    for lang in LANGS:
        for key, _en, value in _pairs(lang):
            if DIGIT_BLOCKS.search(value):
                bad.append((lang, key))
    assert not bad, f"non-Western digits: {bad}"


def test_strings_complete_c_command_keys_exist_in_every_section() -> None:
    """Every command key names a real key of the English files, so the exemption cannot hide a typo."""
    known = {key for section in SECTIONS for key in _english(section)}
    assert known >= COMMAND_KEYS, f"unknown command keys: {sorted(COMMAND_KEYS - known)}"


def test_strings_complete_c_command_values_unchanged_across_languages() -> None:
    """The commands and URLs that the site shows as text are the English ones, so no language changes them."""
    for lang in LANGS:
        for key, en_value, value in _pairs(lang):
            if key in COMMAND_KEYS:
                assert value == en_value, f"{lang}/{key} changed a command"


TR_REVIEW_C_TAG = re.compile(r"</?[a-zA-Z][^>]*>")
TR_REVIEW_C_PLACEHOLDER = re.compile(r"\{\{[^{}]*\}\}|\{[^{}]*\}|%[sd]|\$\{[^}]*\}|\[\[[^\]]*\]\]")
# English function words that never occur in Hausa, Hindi, Indonesian, Japanese or Marathi prose.
TR_REVIEW_C_ENGLISH_WORDS = re.compile(
    r"\b(the|and|with|your|you|are|from|this|that|will|which|when|here|more)\b", re.IGNORECASE
)
# Names that stay in English in every language, so their words are not an English sentence.
TR_REVIEW_C_KEPT_NAMES = re.compile(
    r"Ask and Work|Do Not Track|Global Privacy Control|Natively local|Night Shift|Web UI|Ask and Work"
)


@pytest.mark.parametrize("lang", LANGS)
def test_tr_review_c_placeholders_and_tags_match_english(lang: str) -> None:
    """Each value keeps the same placeholders and HTML tags as its English value, in the same count."""
    broken = []
    for key, en_value, value in _pairs(lang):
        for pattern in (TR_REVIEW_C_PLACEHOLDER, TR_REVIEW_C_TAG):
            if sorted(pattern.findall(en_value)) != sorted(pattern.findall(value)):
                broken.append(f"{lang}/{key}")
    assert not broken, f"placeholders or tags differ from English: {broken}"


@pytest.mark.parametrize("lang", LANGS)
def test_tr_review_c_no_english_sentence_left(lang: str) -> None:
    """After tags, quoted text, commands, links and kept names are removed, no English function word is left."""
    leftover = []
    for key, _en_value, value in _pairs(lang):
        if key in COMMAND_KEYS or key in PINNED_ENGLISH:
            continue
        text = re.sub(r"<[^>]+>", " ", value)
        text = re.sub(r"`[^`]*`|\"[^\"]*\"|https?://\S+|\S+/\S+", " ", text)
        text = TR_REVIEW_C_KEPT_NAMES.sub(" ", text)
        hits = TR_REVIEW_C_ENGLISH_WORDS.findall(text)
        if hits:
            leftover.append(f"{lang}/{key}: {sorted({h.lower() for h in hits})}")
    assert not leftover, f"English sentence left: {leftover}"
