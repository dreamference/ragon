"""Tests of the new front page's hero headline: the h1, its one sentence, its clamp and its strings."""

from __future__ import annotations

import importlib.util
import json
import re
import shutil
import subprocess
from pathlib import Path
from types import ModuleType

import pytest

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


def test_hero_lede_describes_local_use_and_cost() -> None:
    intro = _load_builder().WebsiteBuilder.next_strings("en")["hero.intro"]
    assert "own machine" in intro and "No account, no bill per use" in intro
    assert "{{hero.intro}}" in HERO_HTML.read_text(encoding="utf-8")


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
    assert "No account, no bill per use." in page


def test_hero_star_precedes_title_and_demo_follows_install() -> None:
    html = HERO_HTML.read_text(encoding="utf-8")
    assert html.index('class="pill" href="https://github.com/dreamference/ragon"') < html.index(
        "<h1>"
    )
    assert html.index("hero.install_cmd") < html.index('href="#hero-demo"')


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


def test_machines_strip_caption_is_runs_on_dgx_spark_and_compatible_machines() -> None:
    assert (
        _machines_strings()["hero-machines.caption"] == "Runs on DGX Spark and compatible machines"
    )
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
    assert "Runs on DGX Spark and compatible machines" in page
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
DEMO_JS = NEXT_SOURCES / "js" / "workspace.js"


def _demo_section(page: str) -> str:
    start = page.index('<section id="hero-demo"')
    return page[start : page.index("</section>", start) + len("</section>")]


def test_demo_slot_is_a_local_work_and_ask_window(tmp_path: Path) -> None:
    section = _demo_section(_built_next_page(tmp_path))
    assert 'class="demo-titlebar"' in section and 'class="demo-window"' in section
    assert "localhost/ragon" in section
    assert re.findall(r'data-mode="([^"]+)"', section) == ["work", "ask"]
    assert re.findall(r'data-thread="([^"]+)"', section) == ["test", "code", "night"]
    assert "Both parser tests pass." in section and "2 passed" in section
    assert DEMO_JS.read_text(encoding="utf-8").strip() in (tmp_path / "next" / "next.js").read_text(
        encoding="utf-8"
    )


def test_demo_slot_has_no_iframe_video_or_hosted_demo(tmp_path: Path) -> None:
    for path in (DEMO_HTML, DEMO_CSS, DEMO_JS):
        text = path.read_text(encoding="utf-8").lower()
        assert "<iframe" not in text and "<video" not in text, path.name
        assert "http://" not in text and "https://" not in text, path.name
    source = DEMO_JS.read_text(encoding="utf-8")
    for api in (
        "fetch(",
        "XMLHttpRequest",
        "sendBeacon",
        "localStorage",
        "sessionStorage",
        "cookie",
    ):
        assert api not in source
    section = _demo_section(_built_next_page(tmp_path)).lower()
    assert "<iframe" not in section and "<video" not in section, section


def test_demo_workspace_in_headless_browser(tmp_path: Path) -> None:
    """Exercise the rendered section with a real mouse, keyboard and touch, in an isolated profile."""
    chrome = shutil.which("google-chrome") or shutil.which("chromium")
    node = shutil.which("node")
    if not chrome or not node:
        pytest.skip("the browser integration test needs Chrome and Node")
    section = _demo_section(_built_next_page(tmp_path))
    # Exercise the actual built styles and section with just its script: no other
    # page interactions, browser extensions or live services run in this fixture.
    css = (tmp_path / "next" / "next.css").read_text(encoding="utf-8")
    script = DEMO_JS.read_text(encoding="utf-8")
    fixture = tmp_path / "workspace.html"
    fixture.write_text(
        '<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1">'
        f"<style>{css}</style><main>{section}</main><script>{script}</script>",
        encoding="utf-8",
    )
    subprocess.run(
        [
            str(Path(node).resolve()),
            str(ROOT / "tests" / "fixtures" / "site_demo_browser.mjs"),
            chrome,
            str(tmp_path / "profile"),
            str(fixture),
        ],
        check=True,
        timeout=45,
    )


@pytest.mark.parametrize("check", ["pictures", "live-controls"])
def test_product_picture_rules_and_live_controls(tmp_path: Path, check: str) -> None:
    """Check all built preview pages and walk the additional product controls in Chromium."""
    chrome = shutil.which("google-chrome") or shutil.which("chromium")
    node = shutil.which("node")
    if not chrome or not node:
        pytest.skip("the browser integration test needs Chrome and Node")
    page = _built_next_page(tmp_path)
    # Use the built bundles through file URLs so a test never needs a listening server.
    for path in ("/next/next.js", "/next/next.css"):
        page = page.replace(f'"{path}"', f'".{path}"')
    fixture = tmp_path / "live.html"
    fixture.write_text(page, encoding="utf-8")
    subprocess.run(
        [
            str(Path(node).resolve()),
            str(ROOT / "tests" / "fixtures" / "site_demo_browser.mjs"),
            chrome,
            str(tmp_path / "profile"),
            str(fixture),
            check,
        ],
        check=True,
        timeout=45,
    )
