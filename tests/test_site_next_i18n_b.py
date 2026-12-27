"""Tests of the new front page's strings in ar, bn, de, es and fr.

Every key of each section's English file is translated, in its own script, with Western digits and the brand names kept.
"""

from __future__ import annotations

import html
import json
import re
import unicodedata
from collections import Counter
from collections.abc import Iterator
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NEXT_I18N = ROOT / "website" / "i18n" / "next"
LANGS = ("ar", "bn", "de", "es", "fr")
# Product, brand and technical names that stay as written in every language.
NAMES = (
    "Night Shift",
    "Ask and Work",
    "Dreamference",
    "Ragon",
    "ragon-serve",
    "ragon-admin",
    "ragon web",
    "ragon",
    "GitHub",
    "VS Code",
    "JetBrains",
    "NVIDIA Container Toolkit",
    "NVIDIA",
    "DGX Spark",
    "DGX OS",
    "DGX",
    "GB10",
    "Qwen3.8-27B",
    "NVFP4",
    "SWE-bench",
    "Ollama",
    "LM Studio",
    "llama.cpp",
    "Linux",
    "macOS",
    "Windows",
    "PowerShell",
    "Docker",
    "Python",
    "Ubuntu",
    "Git",
    "MIT",
    "AGPL",
    "GNU",
    "LICENSE",
    "README",
    "Global Privacy Control",
    "Do Not Track",
    "audit egress",
    "night resume",
    "drafter",
    "Arm",
    "x86",
)
# Commands, install lines, URLs and the demo window's code: copied as they are, because they are not prose.
# privacy.entity names the party responsible for the site; the build test pins it in English.
VERBATIM_KEYS = {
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
    "benchmarks.machine.spark",
    "benchmarks.name.ragon",
    "benchmarks.name.sglang",
    "benchmarks.unit",
    "compare.name.claude",
    "compare.name.codex",
    "compare.claude.platforms",
    "editor.snippet",
    "surfaces.t1_cmd",
    "surfaces.t2_cmd",
    "surfaces.t3_cmd",
    "surfaces.t4_cmd",
    "surfaces.term_cmd",
    "surfaces.diff_del",
    "surfaces.diff_add",
    "surfaces.diff_run",
    "hero-demo.title",
    "comparison.sources.ollama_repo",
    "comparison.sources.ollama_site",
    "comparison.sources.llamacpp_repo",
    "comparison.sources.lmstudio_site",
    "privacy.entity",
    # Numbers only: the same digits in every language.
    "proof.stat1.value",
    "proof.stat2.value",
    "proof.stat3.value",
}
SCRIPT_RANGES = {
    "ar": (
        (0x0600, 0x06FF),
        (0x0750, 0x077F),
        (0x08A0, 0x08FF),
        (0xFB50, 0xFDFF),
        (0xFE70, 0xFEFF),
    ),
    "bn": ((0x0980, 0x09FF),),
}


def _sections() -> list[str]:
    return sorted(path.parent.name for path in NEXT_I18N.glob("*/en.json"))


def _load(section: str, lang: str) -> dict[str, str] | None:
    path = NEXT_I18N / section / f"{lang}.json"
    if not path.is_file():
        return None
    return json.loads(path.read_text(encoding="utf-8"))


def _english(section: str) -> dict[str, str]:
    return json.loads((NEXT_I18N / section / "en.json").read_text(encoding="utf-8"))


def _pairs() -> Iterator[tuple[str, str, dict[str, str], dict[str, str]]]:
    """Yield (lang, section, English values, translated values) for every section and language."""
    for section in _sections():
        en = _english(section)
        for lang in LANGS:
            yield lang, section, en, _load(section, lang) or {}


def _words_text(text: str) -> str:
    """The text a translation has to change: no tags, names, numbers or punctuation."""
    text = html.unescape(re.sub(r"<[^>]+>", " ", text))
    for name in sorted(NAMES, key=len, reverse=True):
        text = text.replace(name, " ")
    return re.sub(r"\S*\d\S*", " ", text)


def _words(text: str) -> list[str]:
    return re.findall(r"[^\W\d_]+", _words_text(text).lower())


def _has_letters(text: str) -> bool:
    return any(char.isalpha() for char in _words_text(text))


def _in_script(char: str, lang: str) -> bool:
    code = ord(char)
    return any(low <= code <= high for low, high in SCRIPT_RANGES.get(lang, ()))


def _numbers(text: str) -> list[str]:
    return re.findall(r"\d+", text)


def _tags(text: str) -> list[str]:
    return re.findall(r"<(/?[a-zA-Z][^>]*)>", text)


def _collect(problems_by_check: dict[str, list[str]]) -> None:
    failed = {check: items for check, items in problems_by_check.items() if items}
    assert not failed, "\n".join(
        f"{check}: {len(items)} problem(s), first: {items[:3]}" for check, items in failed.items()
    )


def test_strings_complete_b_every_key_translated() -> None:
    missing, extra, empty = [], [], []
    for lang, _section, en, tr in _pairs():
        # A missing section file leaves tr empty, so every English key of it is reported as missing.
        missing += [f"{lang}:{key}" for key in en if key not in tr]
        extra += [f"{lang}:{key}" for key in tr if key not in en]
        empty += [
            f"{lang}:{key}"
            for key, value in tr.items()
            if not isinstance(value, str) or not value.strip()
        ]
    _collect({"missing": missing, "extra": extra, "empty": empty})


def test_strings_complete_b_no_untranslated_value() -> None:
    same = []
    for lang, _section, en, tr in _pairs():
        for key, value in en.items():
            if key in VERBATIM_KEYS or key not in tr:
                continue
            words = _words(value)
            if words and words == _words(tr[key]):
                same.append(f"{lang}:{key}")
    _collect({"equal to English": same})


def test_strings_complete_b_verbatim_keys_copied() -> None:
    changed = []
    for lang, _section, en, tr in _pairs():
        changed += [
            f"{lang}:{key}" for key in en if key in VERBATIM_KEYS and tr.get(key) != en[key]
        ]
    _collect({"verbatim changed": changed})


def test_strings_complete_b_names_kept() -> None:
    lost = []
    for lang, _section, en, tr in _pairs():
        for key, value in en.items():
            if key in tr:
                lost += [
                    f"{lang}:{key}:{name}"
                    for name in NAMES
                    if name in value and name not in tr[key]
                ]
    _collect({"name not kept": lost})


def test_strings_complete_b_western_digits_and_numbers() -> None:
    digits_problem, number_lost = [], []
    for lang, _section, en, tr in _pairs():
        for key, value in tr.items():
            if any(unicodedata.category(char) == "Nd" and ord(char) > 127 for char in value):
                digits_problem.append(f"{lang}:{key}")
            number_lost += [
                f"{lang}:{key}:{number}"
                for number in _numbers(en.get(key, ""))
                if number not in value
            ]
    _collect({"non-Western digit": digits_problem, "number not kept": number_lost})


def test_strings_complete_b_own_script() -> None:
    wrong = []
    for lang, _section, en, tr in _pairs():
        if lang not in SCRIPT_RANGES:
            continue
        for key, value in tr.items():
            if key in VERBATIM_KEYS or not _has_letters(en.get(key, "")):
                continue
            if not any(_in_script(char, lang) for char in value):
                wrong.append(f"{lang}:{key}")
    _collect({"script": wrong})


def test_strings_complete_b_markup_kept() -> None:
    broken = []
    for lang, _section, en, tr in _pairs():
        for key, value in en.items():
            if key not in tr:
                continue
            # A translation may mark up a command in <code>, but every English tag must survive.
            if Counter(_tags(value)) - Counter(_tags(tr[key])):
                broken.append(f"{lang}:{key}")
            # Quotes may be typographic; the escapes that keep text from being read as markup must survive.
            broken += [
                f"{lang}:{key}:{entity}"
                for entity in re.findall(r"&(?:lt|gt|amp);", value)
                if entity not in tr[key]
            ]
    _collect({"markup": broken})


ENGLISH_FUNCTION_WORDS = re.compile(
    r"\b(the|and|with|your|are|from|you|this|that|will|or|here|more|which|when)\b", re.IGNORECASE
)
KEPT_ENGLISH_NAMES = re.compile(
    r"Ask and Work|Do Not Track|Global Privacy Control|Natively local|NVIDIA Container Toolkit|AGPL-3\.0-or-later"
)


def test_strings_tr_review_b_no_english_sentence() -> None:
    """After tags, quoted commands, paths, links and the kept names are removed, no English function word is left."""
    leftover = []
    for lang, _section, _en, tr in _pairs():
        for key, value in tr.items():
            if key in VERBATIM_KEYS:
                continue
            text = re.sub(r"<[^>]+>", " ", value)
            text = re.sub(r"`[^`]*`|\"[^\"]*\"|https?://\S+|\S+/\S+", " ", text)
            text = KEPT_ENGLISH_NAMES.sub(" ", text)
            hits = ENGLISH_FUNCTION_WORDS.findall(text)
            if hits:
                leftover.append(f"{lang}:{key}:{sorted(set(hits))}")
    _collect({"English sentence left": leftover})
