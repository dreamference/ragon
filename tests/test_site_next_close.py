"""Tests for the FAQ section of the new front page: closed at load, smooth open, licence link."""

from __future__ import annotations

import importlib.util
import json
import re
from pathlib import Path
from types import ModuleType

WEBSITE = Path(__file__).resolve().parents[1] / "website"
NEXT_SRC = WEBSITE / "src" / "next"
NEXT_FAQ_STRINGS = WEBSITE / "i18n" / "next" / "faq" / "en.json"
OLD_STRINGS = WEBSITE / "i18n" / "en.json"
LICENSE_URL = "https://github.com/dreamference/ragon/blob/main/LICENSE"
DETAILS_TAG = re.compile(r"<details\b[^>]*>")
SUMMARY = re.compile(r"<summary>(.*?)</summary>", re.S)
PLACEHOLDER = re.compile(r"\{\{([a-z0-9_.]+)\}\}")
OTHER_PRODUCTS = ("SGLang", "SearXNG", "Ollama", "LM Studio", "llama.cpp")


def _load_builder() -> ModuleType:
    spec = importlib.util.spec_from_file_location(
        "website_builder", WEBSITE / "src" / "website_builder.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


BUILDER = _load_builder().WebsiteBuilder
LANGUAGES = BUILDER.languages()
CODES = [lang["code"] for lang in LANGUAGES]


def _faq_section(page: str) -> str:
    start = page.index('<section id="faq">')
    return page[start : page.index("</section>", start)]


def _english_page(tmp_path: Path) -> str:
    BUILDER.build_next(tmp_path)
    return (tmp_path / "next" / "index.html").read_text(encoding="utf-8")


def test_faq_entries_are_closed_at_load(tmp_path: Path) -> None:
    faq = _faq_section(_english_page(tmp_path))
    tags = DETAILS_TAG.findall(faq)
    assert len(tags) == 5
    assert all(re.search(r"\sopen\b", tag) is None for tag in tags)
    assert faq.count("<summary>") == faq.count("</summary>") == 5


def test_faq_entries_use_details_and_summary(tmp_path: Path) -> None:
    faq = _faq_section(_english_page(tmp_path))
    assert faq.count("<details") == faq.count("</details>") == 5
    assert all(summary.strip() for summary in SUMMARY.findall(faq))


def test_faq_has_no_licence_entry(tmp_path: Path) -> None:
    faq = _faq_section(_english_page(tmp_path))
    for summary in SUMMARY.findall(faq):
        assert not re.search(r"licen[cs]e", summary, re.IGNORECASE), summary


def test_faq_links_license_on_github(tmp_path: Path) -> None:
    faq = _faq_section(_english_page(tmp_path))
    assert f'href="{LICENSE_URL}"' in faq


def test_faq_names_no_other_product(tmp_path: Path) -> None:
    faq = _faq_section(_english_page(tmp_path))
    for name in OTHER_PRODUCTS:
        assert name not in faq, name


def test_faq_motion_is_smooth_unless_reduced(tmp_path: Path) -> None:
    script = (NEXT_SRC / "js" / "faq.js").read_text(encoding="utf-8")
    assert "(prefers-reduced-motion: reduce)" in script
    assert ".animate(" in script
    assert "item.open = false" in script
    BUILDER.build_next(tmp_path)
    built = (tmp_path / "next" / "next.js").read_text(encoding="utf-8")
    assert ".animate(" in built


def test_faq_css_drops_motion_under_reduced_motion() -> None:
    css = (NEXT_SRC / "css" / "faq.css").read_text(encoding="utf-8")
    assert "@media (prefers-reduced-motion: reduce)" in css


def test_faq_strings_are_prefixed_and_resolve(tmp_path: Path) -> None:
    strings = json.loads(NEXT_FAQ_STRINGS.read_text(encoding="utf-8"))
    assert strings and all(key.startswith("faq.") for key in strings)
    section = (NEXT_SRC / "sections" / "faq.html").read_text(encoding="utf-8")
    used = set(PLACEHOLDER.findall(section))
    assert used and all(key.startswith("faq.") for key in used)
    assert used <= set(strings)


def test_faq_keys_are_new_and_not_in_the_old_page(tmp_path: Path) -> None:
    old = set(json.loads(OLD_STRINGS.read_text(encoding="utf-8")))
    new = set(json.loads(NEXT_FAQ_STRINGS.read_text(encoding="utf-8")))
    assert not new & old


def test_faq_builds_for_every_language(tmp_path: Path) -> None:
    BUILDER.build_next(tmp_path)
    for code in CODES:
        page = (tmp_path / "next" / code / "index.html").read_text(encoding="utf-8")
        assert '<section id="faq">' in page, code
        assert "{{" not in _faq_section(page), code
