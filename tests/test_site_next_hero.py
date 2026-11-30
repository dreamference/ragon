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
HEADLINE = "Frontier AI on hardware you own."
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


MACHINES_HTML = WEBSITE / "src" / "next" / "sections" / "hero-machines.html"
MACHINES_CSS = WEBSITE / "src" / "next" / "css" / "hero-machines.css"
MACHINES_EN = WEBSITE / "i18n" / "next" / "hero-machines" / "en.json"
MAKERS = ["NVIDIA", "ASUS", "Dell", "Acer", "Gigabyte", "HP", "Lenovo", "MSI"]


def _machines_strings() -> dict[str, str]:
    return json.loads(MACHINES_EN.read_text(encoding="utf-8"))


def _media_block(css: str, width: str) -> str:
    match = re.search(r"@media \(max-width: " + width + r"\) \{(.*?)\n\}", css, re.S)
    assert match is not None, width
    return match.group(1)


def test_machines_strip_names_the_eight_makers_as_plain_text_in_order() -> None:
    html = MACHINES_HTML.read_text(encoding="utf-8")
    items = re.findall(r"<li>([^<]*)</li>", html)
    assert items == MAKERS
    assert "<img" not in html and "<svg" not in html


def test_machines_strip_caption_is_runs_on_every_gb10() -> None:
    assert _machines_strings()["hero-machines.caption"] == "Runs on every GB10"
    assert "{{hero-machines.caption}}" in MACHINES_HTML.read_text(encoding="utf-8")


def test_machines_strings_are_prefixed_with_the_section_id() -> None:
    keys = list(_machines_strings())
    assert keys and all(key.startswith("hero-machines.") for key in keys), keys


def test_machines_row_is_eight_columns_on_desktop() -> None:
    css = MACHINES_CSS.read_text(encoding="utf-8")
    assert re.search(r"\.machines-names \{[^}]*grid-template-columns:\s*repeat\(8,", css)


def test_machines_row_is_four_columns_under_1024_px_and_two_under_600_px() -> None:
    css = MACHINES_CSS.read_text(encoding="utf-8")
    assert re.search(r"grid-template-columns:\s*repeat\(4,", _media_block(css, "1023px"))
    assert re.search(r"grid-template-columns:\s*repeat\(2,", _media_block(css, "599px"))


def test_machines_built_page_carries_the_strip(tmp_path: Path) -> None:
    builder = _load_builder().WebsiteBuilder
    builder.build_next(tmp_path)
    page = (tmp_path / "next" / "index.html").read_text(encoding="utf-8")
    assert "Runs on every GB10" in page
    assert "<li>NVIDIA</li>" in page and "<li>MSI</li>" in page


NEXT_SOURCES = WEBSITE / "src" / "next"
PICTURE_SUFFIXES = (".svg", ".png", ".jpg", ".jpeg", ".gif", ".webp", ".avif")
PARTNERSHIP = re.compile(
    r"partner|official|certified|endorse|sponsor|affiliat|authori[sz]|licen[cs]ed|approved|in association",
    re.IGNORECASE,
)


def _built_next_page(tmp_path: Path) -> str:
    _load_builder().WebsiteBuilder.build_next(tmp_path)
    return (tmp_path / "next" / "index.html").read_text(encoding="utf-8")


def test_maker_names_no_logo_file_in_the_new_page_sources() -> None:
    files = [path for path in NEXT_SOURCES.rglob("*") if path.is_file()]
    assert files, "the new page has sources"
    assert [path.name for path in files if "logo" in path.name.lower()] == []
    assert [path.name for path in files if path.suffix.lower() in PICTURE_SUFFIXES] == []


def test_maker_names_no_logo_file_named_for_any_maker() -> None:
    names = [path.name.lower() for path in NEXT_SOURCES.rglob("*") if path.is_file()]
    for maker in MAKERS:
        assert not any(maker.lower() in name for name in names), maker


def test_maker_names_machines_section_has_no_img_svg_or_picture() -> None:
    html = MACHINES_HTML.read_text(encoding="utf-8").lower()
    for tag in ("<img", "<svg", "<picture", "<image", "background-image", "url("):
        assert tag not in html, tag


def test_maker_names_built_machines_section_has_no_img_or_svg(tmp_path: Path) -> None:
    page = _built_next_page(tmp_path)
    start = page.find('id="hero-machines"')
    assert start != -1, "the machines section is on the built page"
    section = page[start : page.index("</section>", start)].lower()
    for tag in ("<img", "<svg", "<picture", "<image"):
        assert tag not in section, tag


def test_maker_names_built_page_has_no_logo_image_for_any_maker(tmp_path: Path) -> None:
    page = _built_next_page(tmp_path)
    for maker in MAKERS:
        for match in re.finditer(r"<(img|svg|picture)\b[^>]*>", page, re.IGNORECASE):
            assert maker.lower() not in match.group(0).lower(), (maker, match.group(0)[:120])


def test_maker_names_no_partnership_wording_near_a_maker_name(tmp_path: Path) -> None:
    page = _built_next_page(tmp_path)
    text = re.sub(r"<script.*?</script>|<style.*?</style>|<[^>]+>", " ", page, flags=re.S | re.I)
    for maker in MAKERS:
        for match in re.finditer(re.escape(maker), text):
            window = text[max(0, match.start() - 80) : match.end() + 80]
            assert not PARTNERSHIP.search(window), (maker, " ".join(window.split()))


DEMO_HTML = NEXT_SOURCES / "sections" / "hero-demo.html"
DEMO_CSS = NEXT_SOURCES / "css" / "hero-demo.css"
DEMO_PLAYER = WEBSITE / "demo" / "player.js"


def _demo_section(page: str) -> str:
    start = page.find('id="hero-demo"')
    assert start != -1, "the demo section is on the built page"
    return page[start : page.index("</section>", start)]


def test_demo_slot_is_a_terminal_frame_with_a_screen_area() -> None:
    html = DEMO_HTML.read_text(encoding="utf-8")
    assert 'class="demo-window"' in html
    assert 'class="demo-titlebar"' in html
    assert re.search(r"<pre[^>]*\bdata-demo-screen\b", html), html
    assert re.search(r"\.demo-window \{", DEMO_CSS.read_text(encoding="utf-8"))


def test_demo_slot_reads_the_recording_and_loads_the_player() -> None:
    html = DEMO_HTML.read_text(encoding="utf-8")
    assert 'data-src="/demo/session.json"' in html
    assert 'src="/demo/player.js"' in html
    if DEMO_PLAYER.is_file():
        player = DEMO_PLAYER.read_text(encoding="utf-8")
        assert "data-demo-screen" in player and '"hero-demo"' in player


def test_demo_slot_has_no_iframe_video_or_hosted_demo(tmp_path: Path) -> None:
    for path in (DEMO_HTML, DEMO_CSS):
        text = path.read_text(encoding="utf-8").lower()
        assert "<iframe" not in text and "<video" not in text, path.name
        assert "http://" not in text and "https://" not in text, path.name
    section = _demo_section(_built_next_page(tmp_path)).lower()
    assert "<iframe" not in section and "<video" not in section, section


def test_demo_slot_built_page_carries_the_frame_and_its_label(tmp_path: Path) -> None:
    section = _demo_section(_built_next_page(tmp_path))
    assert 'data-src="/demo/session.json"' in section
    assert "data-demo-screen" in section and 'class="demo-window"' in section
    assert 'src="/demo/player.js"' in section
