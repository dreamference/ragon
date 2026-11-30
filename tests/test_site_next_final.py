"""Tests of the new front page's English strings (spec: every visible text comes from a key).

Each partial of website/src/next/ is read as the reader sees it: comments, scripts and styles are
dropped, tags and placeholders are removed, and no letter may be left except brand and maker names.
"""

from __future__ import annotations

import json
import re
from pathlib import Path

import pytest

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
        # page.html has no section folder of its own: its placeholders (the skip link) take the top section.
        section_name = "top" if path.name == "page.html" else path.stem
        section = NEXT_I18N / section_name / "en.json"
        keys = set(english)
        if section.exists():
            keys |= set(json.loads(section.read_text(encoding="utf-8")))
        found = [
            key for key in PLACEHOLDER.findall(path.read_text(encoding="utf-8")) if key not in keys
        ]
        if found:
            missing[path.name] = found
    assert not missing, f"placeholders without an English key: {missing}"


IMG_TAG = re.compile(r"<img\b[^>]*>", re.IGNORECASE)
ROLE_IMG_TAG = re.compile(r"<[a-z0-9]+\b[^>]*\brole=\"img\"[^>]*>", re.IGNORECASE)
ALT_ATTR = re.compile(r"\salt=\"([^\"]*)\"")
ARIA_LABEL_ATTR = re.compile(r"\saria-label=\"([^\"]*)\"")


def image_placeholder_keys() -> tuple[list[tuple[str, str]], list[str]]:
    """Return the (partial, key) pairs named by every image's alt or aria-label, and the problems.

    An empty alt is the decorative form (the text next to the image names it), so it has no key.
    """
    keys: list[tuple[str, str]] = []
    problems: list[str] = []
    for path in PARTIALS:
        found, bad = _partial_image_keys(path)
        keys.extend((path.stem, key) for key in found)
        problems.extend(bad)
    return keys, problems


def _partial_image_keys(path: Path) -> tuple[list[str], list[str]]:
    text = path.read_text(encoding="utf-8")
    keys: list[str] = []
    problems: list[str] = []
    for tag in IMG_TAG.findall(text):
        alt = ALT_ATTR.search(tag)
        if alt is None:
            problems.append(f"{path.name}: img without alt")
        elif alt.group(1):
            match = PLACEHOLDER.fullmatch(alt.group(1).strip())
            if match is None:
                problems.append(f"{path.name}: img alt is not a string key")
            else:
                keys.append(match.group(1))
    for tag in ROLE_IMG_TAG.findall(text):
        label = ARIA_LABEL_ATTR.search(tag)
        match = PLACEHOLDER.fullmatch(label.group(1).strip()) if label else None
        if match is None:
            problems.append(f"{path.name}: role=img without an aria-label string key")
        else:
            keys.append(match.group(1))
    return keys, problems


def test_site_next_final_alt_text_every_image_names_itself_from_strings() -> None:
    _, problems = image_placeholder_keys()
    assert not problems, f"images without alt or aria-label from the strings: {problems}"


def test_site_next_final_alt_text_keys_in_english() -> None:
    english = json.loads((REPO / "website" / "i18n" / "en.json").read_text(encoding="utf-8"))
    keys, _ = image_placeholder_keys()
    missing = []
    for section, key in keys:
        section_file = NEXT_I18N / section / "en.json"
        section_keys = (
            json.loads(section_file.read_text(encoding="utf-8")) if section_file.exists() else {}
        )
        if key not in english and key not in section_keys:
            missing.append(f"{section}: {key}")
    assert not missing, f"alt text keys without an English string: {missing}"


def test_site_next_final_alt_text_keys_in_every_language_file() -> None:
    codes = sorted(path.stem for path in (REPO / "website" / "i18n").glob("*.json"))
    assert len(codes) == 20, f"expected twenty language files, found {len(codes)}"
    keys, _ = image_placeholder_keys()
    missing = []
    for section, key in keys:
        for code in codes:
            language_file = NEXT_I18N / section / f"{code}.json"
            if not language_file.exists():
                continue  # the translation lands later; English is checked above
            if key not in json.loads(language_file.read_text(encoding="utf-8")):
                missing.append(f"{code} {section}: {key}")
    assert not missing, f"alt text keys missing in a language file: {missing}"


def test_site_next_final_skip_link_is_first_focusable_and_targets_main() -> None:
    """The skip link to #main is the first focusable element of the page and #main exists."""
    html = (NEXT_SRC / "page.html").read_text(encoding="utf-8")
    body = html[html.index("<body>") + len("<body>") :]
    first_tag = re.search(r"<([a-zA-Z][a-zA-Z0-9]*)\b[^>]*>", body)
    assert first_tag is not None
    assert first_tag.group(1) == "a"
    assert 'class="skip-link"' in first_tag.group(0)
    assert 'href="#main"' in first_tag.group(0)
    assert '<main id="main"' in html
    assert "{{top.skip_link}}" in body[: body.index("</a>")]


def test_site_next_final_skip_link_visible_on_focus() -> None:
    """The skip link is off screen until it takes keyboard focus, then it is shown."""
    css = (NEXT_SRC / "css" / "base.css").read_text(encoding="utf-8")
    rule = re.search(r"\.skip-link\s*\{([^}]*)\}", css)
    assert rule is not None
    assert "translateY(-200%)" in rule.group(1)
    focus = re.search(r"\.skip-link:focus[^{]*\{([^}]*)\}", css)
    assert focus is not None
    assert "translateY(0)" in focus.group(1)
    assert "outline" in focus.group(1)


def test_site_next_final_skip_link_reduced_motion_disables_transitions_and_smooth_scroll() -> None:
    """Reduced motion turns every transition, animation and smooth scroll off across next.css."""
    css = "".join(p.read_text(encoding="utf-8") for p in sorted((NEXT_SRC / "css").glob("*.css")))
    block = re.search(
        r"@media \(prefers-reduced-motion: reduce\)\s*\{\s*\*,\s*\*::before,\s*\*::after\s*\{([^}]*)\}",
        css,
    )
    assert block is not None, "no global reduced-motion block in the stylesheets"
    body = block.group(1)
    assert "transition: none !important" in body
    assert "animation: none !important" in body
    assert "scroll-behavior: auto !important" in body
    smooth = re.search(
        r"@media \(prefers-reduced-motion: no-preference\)\s*\{\s*html\s*\{[^}]*scroll-behavior: smooth",
        css,
    )
    assert smooth is not None


def _next_css() -> str:
    """All section stylesheets of the new page, concatenated the way the page loads them."""
    return "".join(p.read_text(encoding="utf-8") for p in sorted((NEXT_SRC / "css").glob("*.css")))


def test_site_next_final_responsive_breakpoints_are_spec_section_2() -> None:
    """Spec section 2 breakpoints are named in base.css.

    Desktop 1440 px, tablet 768 px and phone 390 px; the tablet query edge in the sections is
    767 px (below 768 px).
    """
    base = (NEXT_SRC / "css" / "base.css").read_text(encoding="utf-8")
    assert "desktop 1440 px, tablet 768 px, phone 390 px" in base
    assert "max-width: 767px" in base
    assert "max-width: 389px" in base
    css = _next_css()
    assert "@media (max-width: 767px)" in css


def test_site_next_final_responsive_reference_values_are_spec_section_1() -> None:
    """The spec section 1 values are in the stylesheets.

    Header 57 px, header background 95 % with blur 8 px, radii 6 px and 8 px, transitions
    150/200/300 ms, no shadows, dropdown panel 700 px wide at 44 px from the top and flat, phone
    menu 410 px, and the hero headline clamp.
    """
    css = _next_css()
    base = (NEXT_SRC / "css" / "base.css").read_text(encoding="utf-8")
    assert "--header-height: 57px" in base
    assert "rgba(15, 20, 28, 0.95)" in base
    assert "--header-blur: 8px" in base
    assert "--radius-button: 6px" in base
    assert "--radius-card: 8px" in base
    assert "--transition-fast: 150ms" in base
    assert "--transition-base: 200ms" in base
    assert "--transition-slow: 300ms" in base
    assert "--shadow: none" in base
    menu = re.search(r"\.top-menu-list\s*\{([^}]*)\}", css)
    assert menu is not None
    assert "width: 700px" in menu.group(1)
    assert "top: 44px" in menu.group(1)
    assert "border-radius: 0" in menu.group(1)
    assert "transition: none" in menu.group(1)
    assert "height: 410px" in css
    assert "font-size: clamp(48px, 5.25vw, 75.6px)" in css
    assert "line-height: 0.96" in css


# The front switch: WEBSITE_FRONT (default FRONT_DEFAULT, "old") picks the page the root and the language pages
# are written from. With "old" the build output is today's; with "next" the new page takes the root and every
# /<code>/, the old page goes to /old/<code>/, and the sitemap lists the new pages and the privacy pages.
WEBSITE = REPO / "website"
BUILDER_MODULE = "website_builder"


def _load_builder_module():
    import importlib.util

    spec = importlib.util.spec_from_file_location(
        BUILDER_MODULE, WEBSITE / "src" / "website_builder.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


BUILDER_MODULE_OBJ = _load_builder_module()
FRONT_BUILDER = BUILDER_MODULE_OBJ.WebsiteBuilder
FRONT_LANGUAGES = FRONT_BUILDER.languages()
FRONT_CODES = [lang["code"] for lang in FRONT_LANGUAGES]
NEXT_ASSET_LINK = re.compile(r'(?:href|src)="(/next/[^"]*)"')


def test_front_switch_default_is_old(monkeypatch) -> None:
    monkeypatch.delenv("WEBSITE_FRONT", raising=False)
    assert BUILDER_MODULE_OBJ.FRONT_DEFAULT == "old"
    assert FRONT_BUILDER.front() == "old"


def test_front_switch_env_selects_next_and_rejects_unknown(monkeypatch) -> None:
    monkeypatch.setenv("WEBSITE_FRONT", "next")
    assert FRONT_BUILDER.front() == "next"
    monkeypatch.setenv("WEBSITE_FRONT", "newer")
    with pytest.raises(ValueError, match="WEBSITE_FRONT"):
        FRONT_BUILDER.front()


def test_front_switch_off_is_todays_layout(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.delenv("WEBSITE_FRONT", raising=False)
    monkeypatch.delenv("WEBSITE_NEXT", raising=False)
    FRONT_BUILDER.build(tmp_path)
    en = next(lang for lang in FRONT_LANGUAGES if lang["code"] == "en")
    root = (tmp_path / "index.html").read_text(encoding="utf-8")
    assert root == FRONT_BUILDER.render(en, FRONT_LANGUAGES, True)
    assert not (tmp_path / "old").exists()
    assert not (tmp_path / "next").exists()
    assert "/privacy/" not in (tmp_path / "sitemap.xml").read_text(encoding="utf-8")


def test_front_switch_next_writes_new_page_at_root_and_codes(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.setenv("WEBSITE_FRONT", "next")
    monkeypatch.delenv("WEBSITE_COOKIES", raising=False)
    FRONT_BUILDER.build(tmp_path)
    root = (tmp_path / "index.html").read_text(encoding="utf-8")
    assert 'href="/next/next.css"' in root
    assert "/next/" not in NEXT_ASSET_LINK.sub("", root)
    for code in FRONT_CODES:
        page = (tmp_path / code / "index.html").read_text(encoding="utf-8")
        assert 'href="/next/next.css"' in page
        assert f"{BUILDER_MODULE_OBJ.SITE_URL}{FRONT_BUILDER.page_path(code)}" in page
        assert (tmp_path / code / "privacy" / "index.html").is_file()
        old = (tmp_path / "old" / code / "index.html").read_text(encoding="utf-8")
        assert "next.css" not in old
        assert "/style.css" in old
    assert (tmp_path / "next" / "next.css").is_file()
    assert (tmp_path / "next" / "next.js").is_file()
    assert root == (tmp_path / "en" / "index.html").read_text(encoding="utf-8")


def test_front_switch_next_links_name_the_root_and_assets(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.setenv("WEBSITE_FRONT", "next")
    FRONT_BUILDER.build(tmp_path)
    for code in FRONT_CODES:
        page = (tmp_path / code / "index.html").read_text(encoding="utf-8")
        privacy = (tmp_path / code / "privacy" / "index.html").read_text(encoding="utf-8")
        for text in (page, privacy):
            assert set(NEXT_ASSET_LINK.findall(text)) <= {"/next/next.css", "/next/next.js"}
    js = (tmp_path / "next" / "next.js").read_text(encoding="utf-8")
    assert '"/next/"' not in js and "/next/en/" not in js
    assert 'window.location.replace("/" + primary + "/")' in js


def test_front_switch_next_sitemap_lists_pages_and_privacy(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.setenv("WEBSITE_FRONT", "next")
    FRONT_BUILDER.build(tmp_path)
    sitemap = (tmp_path / "sitemap.xml").read_text(encoding="utf-8")
    for code in FRONT_CODES:
        assert f"<loc>{BUILDER_MODULE_OBJ.SITE_URL}{FRONT_BUILDER.page_path(code)}</loc>" in sitemap
        assert f"<loc>{BUILDER_MODULE_OBJ.SITE_URL}/{code}/privacy/</loc>" in sitemap
    assert "/old/" not in sitemap


def test_front_switch_front_links_rewrites_only_section_links() -> None:
    text = '<a href="/next/">x</a><a href="/next/en/privacy/#cookies">y</a><link href="/next/next.css">'
    rewritten = FRONT_BUILDER.front_links(text)
    assert (
        rewritten
        == '<a href="/">x</a><a href="/en/privacy/#cookies">y</a><link href="/next/next.css">'
    )
    assert FRONT_BUILDER.front_links(r"/^\/next\/?(index\.html)?$/") == r"/^\/?(index\.html)?$/"


def _next_css_without_comments() -> str:
    sheets = sorted((NEXT_SRC / "css").glob("*.css"))
    return re.sub(r"/\*.*?\*/", "", "".join(p.read_text(encoding="utf-8") for p in sheets), flags=re.S)


def test_every_next_sheet_closes_its_braces() -> None:
    # One missing "}" swallows every rule after it in the concatenated next.css (2026-11-30 rollback).
    for sheet in sorted((NEXT_SRC / "css").glob("*.css")):
        text = re.sub(r"/\*.*?\*/", "", sheet.read_text(encoding="utf-8"), flags=re.S)
        depth = 0
        for char in text:
            depth += {"{": 1, "}": -1}.get(char, 0)
            assert depth >= 0, f"{sheet.name} closes a brace it never opened"
        assert depth == 0, f"{sheet.name} leaves {depth} brace(s) open"


def test_every_class_in_the_next_partials_has_a_rule() -> None:
    defined = set(re.findall(r"\.(-?[_a-zA-Z][\w-]*)", _next_css_without_comments()))
    missing = set()
    for partial in PARTIALS:
        for attr in re.findall(r'class="([^"]*)"', partial.read_text(encoding="utf-8")):
            missing |= {name for name in attr.split() if "{" not in name and name not in defined}
    assert not missing, f"classes without a CSS rule: {sorted(missing)}"
