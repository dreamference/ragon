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
    assert len(tags) == 11
    assert all(re.search(r"\sopen\b", tag) is None for tag in tags)
    assert faq.count("<summary>") == faq.count("</summary>") == 11


def test_faq_entries_use_details_and_summary(tmp_path: Path) -> None:
    faq = _faq_section(_english_page(tmp_path))
    assert faq.count("<details") == faq.count("</details>") == 11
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
    strings.update(json.loads((NEXT_SRC / "pending" / "faq.json").read_text(encoding="utf-8")))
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


NEXT_CTA_STRINGS = WEBSITE / "i18n" / "next" / "cta" / "en.json"
NEXT_CTA_SECTION = NEXT_SRC / "sections" / "cta.html"
NEXT_CTA_CSS = NEXT_SRC / "css" / "cta.css"
INSTALL_COMMAND = (
    "curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash"
)
PROOF_LINE = "Your code stays on your desk, and you can check that it does"


def _cta_section(page: str) -> str:
    start = page.index('<section id="cta">')
    return page[start : page.index("</section>", start) + len("</section>")]


def test_cta_section_sources_live_under_next() -> None:
    assert NEXT_CTA_SECTION.is_file()
    assert NEXT_CTA_CSS.is_file()
    assert NEXT_CTA_STRINGS.is_file()


def test_cta_strings_are_prefixed_and_resolve() -> None:
    strings = json.loads(NEXT_CTA_STRINGS.read_text(encoding="utf-8"))
    assert strings and all(key.startswith("cta.") for key in strings)
    used = set(PLACEHOLDER.findall(NEXT_CTA_SECTION.read_text(encoding="utf-8")))
    assert used - {"ui.copied"} == set(strings)
    assert "ui.copied" in used


def test_cta_strings_do_not_collide_with_old_page() -> None:
    old = set(json.loads(OLD_STRINGS.read_text(encoding="utf-8")))
    new = set(json.loads(NEXT_CTA_STRINGS.read_text(encoding="utf-8")))
    assert not new & old


def test_cta_repeats_proof_line(tmp_path: Path) -> None:
    BUILDER.build_next(tmp_path)
    page = (tmp_path / "next" / "index.html").read_text(encoding="utf-8")
    section = _cta_section(page)
    assert PROOF_LINE in section
    assert "{{" not in section


def test_cta_has_install_and_docs_buttons(tmp_path: Path) -> None:
    BUILDER.build_next(tmp_path)
    page = (tmp_path / "next" / "index.html").read_text(encoding="utf-8")
    section = _cta_section(page)
    match = re.search(r'<button class="btn primary copy"([^>]*)>Install</button>', section)
    assert match is not None
    copied = BUILDER.next_strings("en")["ui.copied"]
    assert f'data-done="{copied}"' in match.group(1)
    assert f'data-copy="{INSTALL_COMMAND}"' in match.group(1)
    assert re.search(
        r'<a class="btn ghost" href="/docs/get-started/installation/">Docs</a>', section
    )


def test_cta_repeats_install_command(tmp_path: Path) -> None:
    BUILDER.build_next(tmp_path)
    page = (tmp_path / "next" / "index.html").read_text(encoding="utf-8")
    section = _cta_section(page)
    assert INSTALL_COMMAND in section
    assert "{{cta.install_cmd}}" in NEXT_CTA_SECTION.read_text(encoding="utf-8")
    assert (
        json.loads(NEXT_CTA_STRINGS.read_text(encoding="utf-8"))["cta.install_cmd"]
        == INSTALL_COMMAND
    )


def test_cta_names_no_other_product(tmp_path: Path) -> None:
    BUILDER.build_next(tmp_path)
    page = (tmp_path / "next" / "index.html").read_text(encoding="utf-8")
    section = _cta_section(page)
    for name in OTHER_PRODUCTS:
        assert name not in section, name


def test_cta_css_is_scoped_to_the_section() -> None:
    css = NEXT_CTA_CSS.read_text(encoding="utf-8")
    selectors = re.findall(r"^([^\s/@{}][^{]*)\{", css, re.M)
    assert selectors and all(sel.strip().startswith("#cta") for sel in selectors)


NEXT_FOOTER_STRINGS = WEBSITE / "i18n" / "next" / "footer" / "en.json"
NEXT_FOOTER_SECTION = NEXT_SRC / "sections" / "footer.html"
NEXT_FOOTER_CSS = NEXT_SRC / "css" / "footer.css"
FOOTER_PRIVACY_HREF = 'href="/next/en/privacy/"'
FOOTER_HEADINGS = ("Product", "Docs", "Project", "Legal")


def _footer_section(page: str) -> str:
    start = page.index('<footer id="footer">')
    return page[start : page.index("</footer>", start) + len("</footer>")]


def _footer_page(tmp_path: Path) -> str:
    BUILDER.build_next(tmp_path)
    return (tmp_path / "next" / "index.html").read_text(encoding="utf-8")


def test_footer_columns_are_product_docs_project_legal(tmp_path: Path) -> None:
    section = _footer_section(_footer_page(tmp_path))
    headings = re.findall(r"<h2>([^<]*)</h2>", section)
    assert headings == list(FOOTER_HEADINGS)


def test_footer_has_one_line_description_by_logo(tmp_path: Path) -> None:
    section = _footer_section(_footer_page(tmp_path))
    logo = section.index('class="footer-logo"')
    line = section.index('class="footer-line"')
    assert logo < line
    strings = json.loads(NEXT_FOOTER_STRINGS.read_text(encoding="utf-8"))
    assert "\n" not in strings["footer.description"]
    assert strings["footer.description"] in section


def test_footer_has_trademark_notice(tmp_path: Path) -> None:
    section = _footer_section(_footer_page(tmp_path))
    assert 'class="footer-trademark"' in section
    assert "trademarks of NVIDIA Corporation" in section
    assert "not connected with them" in section


def test_footer_links_privacy_page(tmp_path: Path) -> None:
    section = _footer_section(_footer_page(tmp_path))
    assert FOOTER_PRIVACY_HREF in section
    assert FOOTER_PRIVACY_HREF in NEXT_FOOTER_SECTION.read_text(encoding="utf-8")


def test_footer_strings_are_prefixed_and_resolve() -> None:
    strings = json.loads(NEXT_FOOTER_STRINGS.read_text(encoding="utf-8"))
    strings.update(json.loads((NEXT_SRC / "pending" / "footer.json").read_text(encoding="utf-8")))
    assert strings and all(key.startswith("footer.") for key in strings)
    used = set(PLACEHOLDER.findall(NEXT_FOOTER_SECTION.read_text(encoding="utf-8")))
    assert used and all(key.startswith("footer.") for key in used)
    assert used <= set(strings)


def test_footer_strings_do_not_collide_with_old_page() -> None:
    old = set(json.loads(OLD_STRINGS.read_text(encoding="utf-8")))
    new = set(json.loads(NEXT_FOOTER_STRINGS.read_text(encoding="utf-8")))
    assert not new & old


def test_footer_names_no_other_product(tmp_path: Path) -> None:
    section = _footer_section(_footer_page(tmp_path))
    for name in OTHER_PRODUCTS:
        assert name not in section, name


def test_footer_css_is_scoped_to_the_section() -> None:
    css = NEXT_FOOTER_CSS.read_text(encoding="utf-8")
    selectors = re.findall(r"^([^\s/@{}][^{]*)\{", css, re.M)
    assert selectors and all(sel.strip().startswith("#footer") for sel in selectors)


LINK_TARGET = re.compile(r'href="[^"]*"')
PRICE_MARKUP = re.compile(r"pricing|price-card|price card|class=\"[^\"]*\bprice", re.I)


def test_no_pricing_key_in_next_sources(tmp_path: Path) -> None:
    for path in NEXT_SRC.rglob("*"):
        if path.is_file():
            text = path.read_text(encoding="utf-8")
            assert "pricing." not in text, path.name
    for path in (WEBSITE / "i18n" / "next").rglob("*.json"):
        keys = json.loads(path.read_text(encoding="utf-8"))
        assert not [key for key in keys if key.startswith("pricing.")], path
    html = _english_page(tmp_path)
    assert "pricing." not in html


def test_no_pricing_section_or_price_card(tmp_path: Path) -> None:
    html = _english_page(tmp_path)
    assert 'id="pricing"' not in html
    assert not PRICE_MARKUP.search(LINK_TARGET.sub('href=""', html))
    for path in NEXT_SRC.rglob("*"):
        if path.is_file():
            assert not PRICE_MARKUP.search(
                LINK_TARGET.sub('href=""', path.read_text(encoding="utf-8"))
            ), path.name


def test_no_pricing_files_under_next() -> None:
    names = [path.name for path in NEXT_SRC.rglob("*") if path.is_file()]
    assert names and not [name for name in names if "pricing" in name.lower()]
    strings = [path.name for path in (WEBSITE / "i18n" / "next").rglob("*") if path.is_file()]
    assert not [name for name in strings if "pricing" in name.lower()]


def test_no_pricing_strings_only_under_section_prefixes() -> None:
    for path in (WEBSITE / "i18n" / "next").rglob("*.json"):
        section = path.parent.name
        keys = json.loads(path.read_text(encoding="utf-8"))
        assert all(key.startswith(f"{section}.") for key in keys), path
        assert not [key for key in keys if "pricing" in key.lower()], path


def test_cookie_settings_link_sits_in_legal_column() -> None:
    section = _footer_section(NEXT_FOOTER_SECTION.read_text(encoding="utf-8"))
    legal = section[section.index("{{footer.legal}}") :]
    assert "{{footer.legal_cookies}}" in legal
    assert legal.index("{{footer.legal_cookies}}") > legal.index("{{footer.legal_privacy}}")


def test_cookie_settings_is_marked_for_the_switch(tmp_path: Path) -> None:
    # WEBSITE_COOKIES is not on main yet, so the link carries the marker the switch will strip when it is off.
    section = _footer_section(_footer_page(tmp_path))
    links = re.findall(r"<a [^>]*data-needs=\"cookies\"[^>]*>([^<]*)</a>", section)
    assert links == ["Cookie settings"]
    assert " hidden" in re.search(r"<a [^>]*data-needs=\"cookies\"[^>]*>", section).group(0)


def test_cookie_settings_string_resolves() -> None:
    strings = json.loads(NEXT_FOOTER_STRINGS.read_text(encoding="utf-8"))
    assert strings["footer.legal_cookies"] == "Cookie settings"
