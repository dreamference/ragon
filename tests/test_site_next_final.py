"""Tests of the new front page's English strings (spec: every visible text comes from a key).

Each partial of website/src/next/ is read as the reader sees it: comments, scripts and styles are
dropped, tags and placeholders are removed, and no letter may be left except brand and maker names.
"""

from __future__ import annotations

import json
import re
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
NEXT_SRC = REPO / "website" / "src" / "next"
NEXT_I18N = REPO / "website" / "i18n" / "next"
PARTIALS = [*sorted((NEXT_SRC / "sections").glob("*.html")), NEXT_SRC / "page.html"]
# Brand and maker names that may stay in the markup as plain text.
ALLOWED_NAMES = (
    "Ragon",
    "Ollama",
    "LM Studio",
    "llama.cpp",
    "NVIDIA",
    "ASUS",
    "Dell",
    "Acer",
    "Gigabyte",
    "HP",
    "Lenovo",
    "MSI",
)
# The language switch shows each language's own name (languages.json), which the spec fixes in its own script.
LANGUAGES = json.loads((REPO / "website" / "src" / "languages.json").read_text(encoding="utf-8"))
LANGUAGE_NAMES = tuple(lang["name"] for lang in LANGUAGES)
PLACEHOLDER = re.compile(r"\{\{\s*([^{}]+?)\s*\}\}")


def visible_text(html: str) -> str:
    """Return what a reader sees of a partial: no comments, scripts, styles, tags or placeholders."""
    text = re.sub(r"<!--.*?-->|<script\b.*?</script>|<style\b.*?</style>", " ", html, flags=re.S)
    text = re.sub(r"<[^>]*>", " ", text)
    text = re.sub(r"\{\{.*?\}\}|\[\[.*?\]\]", " ", text, flags=re.S)
    return re.sub(r"&#?\w+;", " ", text)


def leftover_letters(html: str) -> list[str]:
    """Return the words of a partial's visible text that are not allowed names."""
    text = visible_text(html)
    for name in sorted(ALLOWED_NAMES + LANGUAGE_NAMES, key=len, reverse=True):
        text = re.sub(r"(?<!\w)" + re.escape(name) + r"(?!\w)", " ", text)
    return re.findall(r"[^\W\d_]+", text)


def test_site_next_final_strings_en_no_inline_text_in_partials() -> None:
    offenders = {path.name: leftover_letters(path.read_text(encoding="utf-8")) for path in PARTIALS}
    offenders = {name: words for name, words in offenders.items() if words}
    assert not offenders, f"inline text left in partials (move it into en.json): {offenders}"


def test_site_next_final_strings_en_every_placeholder_has_key() -> None:
    english = json.loads((REPO / "website" / "i18n" / "en.json").read_text(encoding="utf-8"))
    missing: dict[str, list[str]] = {}
    for path in PARTIALS:
        section = NEXT_I18N / path.stem / "en.json"
        keys = set(english)
        if section.exists():
            keys |= set(json.loads(section.read_text(encoding="utf-8")))
        found = [
            key for key in PLACEHOLDER.findall(path.read_text(encoding="utf-8")) if key not in keys
        ]
        if found:
            missing[path.name] = found
    assert not missing, f"placeholders without an English key: {missing}"
