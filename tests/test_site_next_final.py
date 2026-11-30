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
