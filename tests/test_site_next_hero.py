"""Tests of the new front page's hero headline: the h1, its one sentence, its clamp and its strings."""

from __future__ import annotations

import importlib.util
import json
import re
from pathlib import Path
from types import ModuleType

ROOT = Path(__file__).resolve().parent.parent
WEBSITE = ROOT / "website"
HERO_HTML = WEBSITE / "src" / "next" / "sections" / "hero.html"
HERO_CSS = WEBSITE / "src" / "next" / "css" / "hero.css"
HERO_EN = WEBSITE / "i18n" / "next" / "hero" / "en.json"
OLD_EN = WEBSITE / "i18n" / "en.json"
HEADLINE = "A coding helper that runs on your own machine."
CLAMP = re.compile(r"font-size:\s*clamp\(\s*48px,\s*5\.25vw,\s*75\.6px\s*\);")


def _load_builder() -> ModuleType:
    spec = importlib.util.spec_from_file_location(
        "website_builder", WEBSITE / "src" / "website_builder.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _hero_strings() -> dict[str, str]:
    return json.loads(HERO_EN.read_text(encoding="utf-8"))


def test_hero_headline_is_the_old_page_headline_under_a_new_key() -> None:
    old = json.loads(OLD_EN.read_text(encoding="utf-8"))
    assert _hero_strings()["hero.title"] == old["install.h101"] == HEADLINE


def test_hero_headline_h1_uses_the_title_key_and_is_the_only_h1() -> None:
    html = HERO_HTML.read_text(encoding="utf-8")
    assert html.count("<h1>") == 1
    assert "<h1>{{hero.title}}</h1>" in html


def test_hero_headline_lede_is_one_sentence_saying_nothing_leaves_the_machine() -> None:
    lede = _hero_strings()["hero.lede"]
    assert lede == "Nothing leaves the machine."
    assert len(re.findall(r"[.!?](\s|$)", lede)) == 1
    assert "{{hero.lede}}" in HERO_HTML.read_text(encoding="utf-8")


def test_hero_headline_clamp_gives_75_6_px_at_1440_and_48_px_at_390() -> None:
    css = HERO_CSS.read_text(encoding="utf-8")
    assert CLAMP.search(css), css
    assert "#hero h1" in css

    def size(viewport: float) -> float:
        return min(max(48.0, 0.0525 * viewport), 75.6)

    assert round(size(1440), 1) == 75.6
    assert size(390) == 48.0


def test_hero_headline_line_height_is_0_96() -> None:
    css = HERO_CSS.read_text(encoding="utf-8")
    assert re.search(r"line-height:\s*0\.96\s*;", css)


def test_hero_headline_strings_are_prefixed_with_the_section_id() -> None:
    keys = list(_hero_strings())
    assert keys and all(key.startswith("hero.") for key in keys), keys


def test_hero_headline_built_page_carries_the_h1(tmp_path: Path) -> None:
    builder = _load_builder().WebsiteBuilder
    builder.build_next(tmp_path)
    page = (tmp_path / "next" / "index.html").read_text(encoding="utf-8")
    assert f"<h1>{HEADLINE}</h1>" in page
    assert "Nothing leaves the machine." in page


def test_demo_pill_is_a_link_to_hero_demo_placed_above_the_headline() -> None:
    html = HERO_HTML.read_text(encoding="utf-8")
    pill = '<a class="pill" href="#hero-demo">{{hero.demo_pill}}</a>'
    assert html.count(pill) == 1
    assert html.index(pill) < html.index("<h1>")


def test_demo_pill_label_is_live_demo_under_the_section_prefix() -> None:
    strings = _hero_strings()
    assert strings["hero.demo_pill"] == "Live demo"
    assert all(key.startswith("hero.") for key in strings), strings


def test_demo_pill_target_section_is_on_the_built_page(tmp_path: Path) -> None:
    builder = _load_builder().WebsiteBuilder
    builder.build_next(tmp_path)
    page = (tmp_path / "next" / "index.html").read_text(encoding="utf-8")
    assert 'href="#hero-demo"' in page
    assert 'id="hero-demo"' in page
    assert ">Live demo</a>" in page
