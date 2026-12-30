"""The new front page's translated strings (website/i18n/next/<section>/<lang>.json).

Each section's English file is the source. Each of tr, ur, vi and zh must have the
same keys, no empty values, no values left in English unless they are only names,
commands, URLs, code or numbers, the script its language is written in, Western
digits only, and the same markup and placeholders as the English value.
"""

import json
import re
from pathlib import Path

import pytest

NEXT_DIR = Path(__file__).resolve().parents[1] / "website" / "i18n" / "next"
LANGS = ("tr", "ur", "vi", "zh")
SECTIONS = sorted(p.name for p in NEXT_DIR.iterdir() if (p / "en.json").is_file())

# Brand, product and place names that stay as written in every language.
NAMES = {
    "Night Shift",
    "Ask and Work",
    "Ragon",
    "SGLang",
    "Claude Code",
    "Codex",
    "Debian",
    "Alpine",
    "ChatGPT",
    "Dreamference",
    "NVIDIA",
    "GB10",
    "DGX",
    "DGX Spark",
    "DGX OS 7",
    "Ollama",
    "LM Studio",
    "llama.cpp",
    "Qwen3.8-27B",
    "Qwen3.8",
    "NVFP4",
    "ragon-serve",
    "VS Code",
    "JetBrains",
    "GitHub",
    "Ubuntu",
    "Ubuntu 24.04",
    "Docker",
    "NVIDIA Container Toolkit",
    "Python",
    "Git",
    "PowerShell",
    "AGPL",
    "GNU AGPL-3.0-or-later",
    "AGPL-3.0-or-later",
    "MIT",
    "Linux",
    "Mac",
    "macOS",
    "Windows",
    "Windows 11",
    "Arm",
    "x86",
    "API",
    "ISO",
    "GPU",
    "CLI",
    "SWE-bench",
    "ragon",
    "ragon web",
    "ragon-admin",
    "ragon exec",
    "web",
}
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

# Markup, placeholders and entities that must match English exactly.
TOKEN_RE = re.compile(r"<[^>]+>|&[a-z]+;|\{[^}]*\}")
ARABIC_RE = re.compile(r"[\u0600-\u06FF]")
CJK_RE = re.compile(r"[\u4E00-\u9FFF\u3400-\u4DBF]")
ARABIC_INDIC_RE = re.compile(r"[\u0660-\u0669\u06F0-\u06F9\uFF10-\uFF19]")
LETTER_RE = re.compile(r"[^\W\d_]")
# URLs, domains, commands and code fragments are verbatim in every language.
CODE_OR_LOCATOR_RE = re.compile(
    r"https?://|^[\w.-]+\.[a-z]{2,}(/\S*)?$|^(curl|irm|bash|ragon|ragon-admin|cd)\b"
    r"|[=()\\]|\$\s*\w|^[+\-]\s"
)


def _load(path):
    with path.open(encoding="utf-8") as fh:
        return json.load(fh)


def _pairs():
    for section in SECTIONS:
        english = _load(NEXT_DIR / section / "en.json")
        for lang in LANGS:
            yield section, lang, english, NEXT_DIR / section / f"{lang}.json"


def _is_exempt(english_value):
    """A value stays in English when it is only a name, command, URL, code or number."""
    text = english_value.strip()
    if CODE_OR_LOCATOR_RE.search(text):
        return True
    stripped = TOKEN_RE.sub(" ", text)
    for name in sorted(NAMES, key=len, reverse=True):
        stripped = stripped.replace(name, " ")
    stripped = re.sub(r"[\d.,%$+\-\u2013\u2014:;/()|&=~\s]+", " ", stripped)
    return not LETTER_RE.search(stripped) or not re.search(r"[^\W\d_]{4,}", stripped)


def _value_problems(lang, key, source, value):
    """Problems with one translated value, as short messages."""
    if not isinstance(value, str) or not value.strip():
        return [f"{key}: empty or not a string"]
    problems = []
    if ARABIC_INDIC_RE.search(value):
        problems.append(f"{key}: non-Western digits")
    if sorted(TOKEN_RE.findall(value)) != sorted(TOKEN_RE.findall(source)):
        problems.append(f"{key}: markup or placeholders differ from English")
    if value == source:
        if key not in PINNED_ENGLISH and not _is_exempt(source):
            problems.append(f"{key}: still English")
        return problems
    if lang in ("tr", "vi") and (ARABIC_RE.search(value) or CJK_RE.search(value)):
        problems.append(f"{key}: not Latin script")
    if lang == "ur" and not ARABIC_RE.search(value):
        problems.append(f"{key}: no Arabic-script text")
    if lang == "zh" and not CJK_RE.search(value):
        problems.append(f"{key}: no Chinese text")
    return problems


@pytest.mark.parametrize(
    "section,lang,english,path", list(_pairs()), ids=lambda v: v if isinstance(v, str) else ""
)
def test_site_next_i18n_e_keys_match_strings_complete_e(section, lang, english, path):
    assert path.is_file(), f"missing {path.relative_to(NEXT_DIR.parent.parent)}"
    translated = _load(path)
    missing = sorted(set(english) - set(translated))
    extra = sorted(set(translated) - set(english))
    assert not missing, f"{section}/{lang}: missing keys {missing}"
    assert not extra, f"{section}/{lang}: extra keys {extra}"


@pytest.mark.parametrize(
    "section,lang,english,path", list(_pairs()), ids=lambda v: v if isinstance(v, str) else ""
)
def test_site_next_i18n_e_values_strings_complete_e(section, lang, english, path):
    translated = _load(path)
    problems = []
    for key, source in english.items():
        problems += _value_problems(lang, key, source, translated.get(key))
    assert not problems, f"{section}/{lang}: " + "; ".join(problems)


# Function words of English. None of them may appear as a word in a tr, ur, vi or zh
# value (names, commands and quoted terms are removed first, as in the checks above).
ENGLISH_FUNCTION_WORDS = re.compile(
    r"\b(the|and|with|your|are|of|to|from|that|this|it|be|by|when|which|you|not|all|any|or|for|is)\b"
)


@pytest.mark.parametrize("section", SECTIONS)
@pytest.mark.parametrize("lang", LANGS)
def test_tr_review_e_no_english_function_words(section, lang):
    translated = _load(NEXT_DIR / section / f"{lang}.json")
    problems = []
    for key, value in translated.items():
        if key in PINNED_ENGLISH or not isinstance(value, str):
            continue
        text = TOKEN_RE.sub(" ", value)
        for name in sorted(NAMES, key=len, reverse=True):
            text = text.replace(name, " ")
        hits = ENGLISH_FUNCTION_WORDS.findall(text)
        if hits:
            problems.append(f"{key}: {sorted(set(hits))}")
    assert not problems, f"{section}/{lang}: English left: " + "; ".join(problems)


def test_tr_review_e_reviewed_wording_stays_fixed():
    """Wording fixed by the review of the tr, ur, vi and zh values; the old forms must not return."""
    fixed = {
        ("hero", "ur"): "آپ کے اپنے ہارڈ ویئر پر",
        ("proof", "ur"): "باہر جانے والے کنکشنز کی جانچ، یعنی audit egress",
        ("features", "vi"): "Mỗi tác tử có phiên riêng.",
        ("faq", "vi"): "một bộ dự đoán nhỏ gọi là drafter",
    }
    for (section, lang), phrase in fixed.items():
        values = " ".join(_load(NEXT_DIR / section / f"{lang}.json").values())
        assert phrase in values, f"{section}/{lang}: expected {phrase!r}"
    stale = {"آپ کی اپنی ہارڈ ویئر", "egress check", "mãi mãi", "trợ lý đoán"}
    for path in NEXT_DIR.glob("*/*.json"):
        if path.stem not in LANGS:
            continue
        values = " ".join(_load(path).values())
        for old in stale:
            assert old not in values, f"{path.parent.name}/{path.stem}: stale {old!r}"
