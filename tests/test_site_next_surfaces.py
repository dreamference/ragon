"""Tests of the new front page's surfaces section: five alternating rows, drawn pictures, their strings."""

from __future__ import annotations

import importlib.util
import json
import re
from pathlib import Path
from types import ModuleType

ROOT = Path(__file__).resolve().parent.parent
WEBSITE = ROOT / "website"
SURFACES_HTML = WEBSITE / "src" / "next" / "sections" / "surfaces.html"
SURFACES_CSS = WEBSITE / "src" / "next" / "css" / "surfaces.css"
SURFACES_EN = WEBSITE / "i18n" / "next" / "surfaces" / "en.json"
ROW = re.compile(r'<div class="surface-row" data-side="(left|right)">')
PLACEHOLDER = re.compile(r"\{\{([a-z0-9_.-]+)\}\}")
ANIMATION = re.compile(r"animation:\s*[^;]*?(\d+(?:\.\d+)?)s\b")
NUMBER_WORDS = re.compile(
    r"\b(zero|one|two|three|four|five|six|seven|eight|nine|ten)\b", re.IGNORECASE
)
# Site text names no other product except Codex; these are the products the docs name.
OTHER_PRODUCTS = re.compile(
    r"\b(Signal|Matrix|Telegram|Discord|Ollama|LM Studio|llama\.cpp|Claude|Gemini|OpenClaw|Hermes|"
    r"JetBrains|VS Code|Tailscale|SearXNG)\b"
)


def _load_builder() -> ModuleType:
    spec = importlib.util.spec_from_file_location(
        "website_builder", WEBSITE / "src" / "website_builder.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _strings() -> dict[str, str]:
    return json.loads(SURFACES_EN.read_text(encoding="utf-8"))


def test_surfaces_section_has_five_alternating_rows() -> None:
    html = SURFACES_HTML.read_text(encoding="utf-8")
    assert html.startswith('<section id="surfaces"')
    sides = ROW.findall(html)
    assert len(sides) == 5, sides
    assert sides == ["left", "right", "left", "right", "left"]


def test_surfaces_each_row_has_a_drawn_picture_and_text() -> None:
    html = SURFACES_HTML.read_text(encoding="utf-8")
    rows = html.split('<div class="surface-row"')[1:]
    assert len(rows) == 5
    for row in rows:
        assert '<figure class="surface-pic' in row, row[:120]
        assert "<svg" in row or 'class="win"' in row or 'class="phone"' in row, row[:120]
        assert '<div class="surface-text"><h3>{{surfaces.' in row
        assert "</p></div>" in row


def test_surfaces_pictures_are_html_css_or_svg_not_bitmaps() -> None:
    html = SURFACES_HTML.read_text(encoding="utf-8")
    assert "<img" not in html
    assert not re.search(r"\.(png|jpe?g|gif|webp)\b", html, re.IGNORECASE)


def test_surfaces_names_the_five_ways_the_docs_list() -> None:
    titles = [
        _strings()[f"surfaces.{key}.title"]
        for key in ("terminal", "web", "desktop", "phone", "remote")
    ]
    assert titles == [
        "Terminal agent",
        "Web UI",
        "Desktop app",
        "Phone messenger",
        "Another computer",
    ]
    docs = (ROOT / "docs" / "index.md").read_text(encoding="utf-8")
    assert "### Terminal agent" in docs and "### Web UI" in docs and "### Desktop app" in docs
    assert "Phone messengers" in (ROOT / "docs" / "messengers.md").read_text(encoding="utf-8")


def test_surfaces_strings_are_prefixed_with_the_section_id() -> None:
    keys = list(_strings())
    assert keys and all(key.startswith("surfaces.") for key in keys), keys


def test_surfaces_every_placeholder_has_a_string() -> None:
    html = SURFACES_HTML.read_text(encoding="utf-8")
    used = set(PLACEHOLDER.findall(html))
    assert used, "the section should use its strings"
    assert used <= set(_strings()), sorted(used - set(_strings()))


def test_surfaces_text_names_no_other_product() -> None:
    text = SURFACES_HTML.read_text(encoding="utf-8") + "\n".join(_strings().values())
    assert not OTHER_PRODUCTS.search(text), OTHER_PRODUCTS.findall(text)


def test_surfaces_numbers_are_digits_not_words() -> None:
    assert not NUMBER_WORDS.search("\n".join(_strings().values()))
    assert _strings()["surfaces.heading"].startswith("5 ")


def test_surfaces_picture_animations_run_1_2_to_1_6_seconds_and_stop_under_reduced_motion() -> None:
    css = SURFACES_CSS.read_text(encoding="utf-8")
    durations = [float(match) for match in ANIMATION.findall(css)]
    assert durations, css
    assert all(1.2 <= seconds <= 1.6 for seconds in durations), durations
    assert re.search(
        r"@media \(prefers-reduced-motion: reduce\)\s*\{\s*\.anim\s*\{\s*animation:\s*none;", css
    ), css


def test_surfaces_css_has_no_shadows() -> None:
    assert "box-shadow" not in SURFACES_CSS.read_text(encoding="utf-8")


def test_surfaces_built_page_carries_the_five_rows_and_their_titles(tmp_path: Path) -> None:
    builder = _load_builder().WebsiteBuilder
    builder.build_next(tmp_path)
    page = (tmp_path / "next" / "index.html").read_text(encoding="utf-8")
    assert page.count('<div class="surface-row"') == 5
    assert "<h2>5 ways to use Ragon</h2>" in page
    assert "{{surfaces." not in page
    assert "Another computer" in page
