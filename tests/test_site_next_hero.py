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
from site_browser import site_browser

ROOT = Path(__file__).resolve().parent.parent
WEBSITE = ROOT / "website"
HERO_HTML = WEBSITE / "src" / "next" / "sections" / "hero.html"
HERO_CSS = WEBSITE / "src" / "next" / "css" / "hero.css"
HERO_EN = WEBSITE / "i18n" / "next" / "hero" / "en.json"
OLD_EN = WEBSITE / "i18n" / "en.json"
LABEL = "A turnkey local AI engine. Fully compatible with Claude and Codex."
HEADLINE = "Match Anthropic and OpenAI on hardware you own."
PLATFORMS = "Runs entirely on your DGX Spark, Apple silicon Mac or AMD Ryzen AI Max PC."
DEFINITION = WEBSITE / "src" / "definition.json"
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


def test_the_first_screen_reads_as_the_product_sentence_in_every_language() -> None:
    """Label, headline and platforms line together are the sentence that search engines are given.

    A language left behind on an older headline or an older sentence is named.
    """
    definitions = json.loads(DEFINITION.read_text(encoding="utf-8"))
    assert len(definitions) == 20, sorted(definitions)
    assert definitions["en"] == f"{LABEL} {HEADLINE} {PLATFORMS}"
    wrong = []
    for language, sentence in definitions.items():
        hero = json.loads((HERO_EN.parent / f"{language}.json").read_text(encoding="utf-8"))
        page = json.loads((OLD_EN.parent / f"{language}.json").read_text(encoding="utf-8"))
        shown = "".join(hero[f"hero.{part}"] for part in ("label", "title", "platforms"))
        # Chinese and Japanese put no space between sentences.
        if shown.replace(" ", "") != sentence.replace(" ", ""):
            wrong.append(f"{language}: the first screen")
        wrong += [
            f"{language}: {key}"
            for key in ("meta.description", "meta.og_description")
            if page[key] != sentence
        ]
        wrong += [
            f"{language}: {key} has no {name}"
            for key in ("meta.og_title", "install.h101")
            for name in ("Anthropic", "OpenAI")
            if name not in page[key]
        ]
    assert not wrong, wrong


# Words of the informal address. The two requests in the demo are what a person tells Ragon.
INFORMAL = {
    "de": r"\b(du|dich|dir|dein(e[mnrs]?)?)\b"
    r"|(^|[.:;] |\()(Aktiviere|Bitte|Frage|Führe|Nutze|Öffne|Prüfe|Schalte|Sende|Starte|Stelle|Wähle)\b",
    "es": r"\b(tú|tus?|te|ti|contigo|tuy[oa]s?|puedes|usas|\w*[áéíó]\w{1,3}te)\b"
    r"|(^|[.:;] |\(| o )(Abre|Activa|Busca|Comprueba|Ejecuta [4<]|Elige|Haz|Informa|Inspecciona|Pide|Pon|Revisa"
    r"|Selecciona|Usa(?! el ragon))\b",
}
ASKED_OF_RAGON = {"hero-demo.test_prompt", "hero-demo.night_prompt"}


@pytest.mark.parametrize("language", sorted(INFORMAL))
def test_the_page_addresses_its_reader_formally_throughout(language: str) -> None:
    """The approved headline says "Ihnen" and "usted": the texts below it do not change to "du"."""
    found = [
        f"{key}: {text}"
        for file in sorted((WEBSITE / "i18n" / "next").glob(f"*/{language}.json"))
        for key, text in json.loads(file.read_text(encoding="utf-8")).items()
        if key not in ASKED_OF_RAGON and re.search(INFORMAL[language], text, re.IGNORECASE)
    ]

    assert found == []


def test_hero_headline_h1_uses_the_title_key_and_is_the_only_h1() -> None:
    html = HERO_HTML.read_text(encoding="utf-8")
    assert html.count("<h1>") == 1
    assert "<h1>{{hero.title}}</h1>" in html


def test_hero_lede_describes_local_use_and_names_no_cost() -> None:
    intro = _load_builder().WebsiteBuilder.next_strings("en")["hero.intro"]
    assert "own machine" in intro and "no cloud account" in intro
    assert (
        "bill" not in intro.lower() and "cost" not in intro.lower()
    )  # cost is only in the FAQ (ruling 24)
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
    label = page.index(f'<p class="hero-label">{LABEL}</p>')
    headline = page.index(f"<h1>{HEADLINE}</h1>")
    assert label < headline < page.index(f'<p class="hero-platforms">{PLATFORMS}</p>')
    assert "with no cloud account." in page


def test_hero_star_precedes_title_and_demo_follows_install() -> None:
    html = HERO_HTML.read_text(encoding="utf-8")
    assert html.index('class="pill" href="https://github.com/dreamference/ragon"') < html.index(
        "<h1>"
    )
    assert html.index("hero.install") < html.index('href="#hero-demo"')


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


def test_hero_requirements_button_links_to_the_docs_in_each_language(tmp_path: Path) -> None:
    builder = _load_builder().WebsiteBuilder
    builder.build_next(tmp_path)
    assert (ROOT / "docs" / "get-started" / "system-requirements.md").is_file()
    target = "/docs/get-started/system-requirements/"
    assert _hero_strings()["hero.requirements"] == "Check if your machine can run Ragon"

    for language in builder.languages():
        code = language["code"]
        strings = json.loads((HERO_EN.parent / f"{code}.json").read_text(encoding="utf-8"))
        page = (tmp_path / "next" / code / "index.html").read_text(encoding="utf-8")
        link = (
            f'<a class="hero-requirements-btn" href="{target}">{strings["hero.requirements"]}</a>'
        )
        assert page.index(link) > page.index('<p class="hero-hardware">'), code


MACHINES_HTML = WEBSITE / "src" / "next" / "sections" / "hero-machines.html"
MACHINES_CSS = WEBSITE / "src" / "next" / "css" / "hero-machines.css"
MACHINES_EN = WEBSITE / "i18n" / "next" / "hero-machines" / "en.json"
MAKERS = ["NVIDIA", "ASUS", "Dell", "Acer", "Gigabyte", "HP", "Lenovo", "MSI"]
MAKERS += ["ACEMAGIC", "BOSGAME"]  # Apple and AMD are also platform names in running text


def _machines_strings() -> dict[str, str]:
    return json.loads(MACHINES_EN.read_text(encoding="utf-8"))


def _media_block(css: str, width: str) -> str:
    match = re.search(r"@media \(max-width: " + width + r"\) \{(.*?)\n\}", css, re.S)
    assert match is not None, width
    return match.group(1)


def test_machines_strip_caption_names_the_host_and_client_platforms() -> None:
    assert _machines_strings()["hero-machines.caption"] == (
        "Runs on DGX Spark, Linux and Windows 11 on AMD Ryzen AI Max, and Apple silicon Mac. "
        "Connect from Mac, Windows or Linux."
    )
    assert "{{hero-machines.caption}}" in MACHINES_HTML.read_text(encoding="utf-8")


def test_machines_strings_are_prefixed_with_the_section_id() -> None:
    keys = list(_machines_strings())
    assert keys and all(key.startswith("hero-machines.") for key in keys), keys


NEXT_SOURCES = WEBSITE / "src" / "next"
PICTURE_SUFFIXES = (".svg", ".png", ".jpg", ".jpeg", ".gif", ".webp", ".avif")
PARTNERSHIP = re.compile(
    r"partner|official|certified|endorse|sponsor|affiliat|authori[sz]|licen[cs]ed|approved|in association",
    re.IGNORECASE,
)


def _built_next_page(tmp_path: Path) -> str:
    _load_builder().WebsiteBuilder.build_next(tmp_path)
    return (tmp_path / "next" / "index.html").read_text(encoding="utf-8")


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
    chrome = site_browser()
    node = shutil.which("node")
    if not node:
        pytest.skip("the browser integration test needs Node")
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
    chrome = site_browser()
    node = shutil.which("node")
    if not node:
        pytest.skip("the browser integration test needs Node")
    page = _built_next_page(tmp_path)
    # Use the built bundles through file URLs so a test never needs a listening server.
    for path in ("/next/next.js", "/next/next.css"):
        page = page.replace(f'"{path}"', f'".{path}"')
    # Chromium may request the favicon after load. The file fixture has no asset root.
    page = page.replace('<link rel="icon" href="/assets/favicon.svg" type="image/svg+xml">', "")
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


def test_live_controls_settle_page_assets_and_fail_on_control_requests(tmp_path: Path) -> None:
    """Deferred page assets and browser icons pass; a control network request fails."""
    chrome = site_browser()
    node = shutil.which("node")
    if not node:
        pytest.skip("the browser integration test needs Node")
    page = _built_next_page(tmp_path)
    for path in ("/next/next.js", "/next/next.css"):
        page = page.replace(f'"{path}"', f'".{path}"')
    script = str(ROOT / "tests" / "fixtures" / "site_demo_browser.mjs")
    runner = [str(Path(node).resolve()), script]

    assert '<img class="mark-light" ' in page
    lazy_asset_page = page.replace(
        '<img class="mark-light" ',
        '<img class="mark-light" loading="lazy" ',
        1,
    )
    lazy_fixture = tmp_path / "live_lazy_asset.html"
    lazy_fixture.write_text(lazy_asset_page, encoding="utf-8")
    subprocess.run(
        [*runner, chrome, str(tmp_path / "profile_lazy"), str(lazy_fixture), "live-controls"],
        check=True,
        timeout=45,
    )

    target_control = "data-airgap><code"
    assert target_control in page
    broken_page = page.replace(
        target_control,
        "data-airgap onclick=\"fetch('./next/next.css').catch(()=>{})\"><code",
        1,
    )
    broken_fixture = tmp_path / "live_broken_control.html"
    broken_fixture.write_text(broken_page, encoding="utf-8")
    failed = subprocess.run(
        [*runner, chrome, str(tmp_path / "profile_broken"), str(broken_fixture), "live-controls"],
        capture_output=True,
        text=True,
        timeout=45,
    )
    assert failed.returncode != 0
    assert "product controls must operate offline" in failed.stderr


def test_live_controls_detect_page_requests_to_the_icon(tmp_path: Path) -> None:
    """A stylesheet activated by a control cannot borrow the browser's icon exemption."""
    chrome = site_browser()
    node = shutil.which("node")
    if not node:
        pytest.skip("the browser integration test needs Node")
    page = _built_next_page(tmp_path)
    for path in ("/next/next.js", "/next/next.css"):
        page = page.replace(f'"{path}"', f'".{path}"')
    icon = tmp_path / "control-icon.svg"
    icon.write_text(
        '<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>',
        encoding="utf-8",
    )
    icon_link = '<link rel="icon" href="/assets/favicon.svg"'
    assert icon_link in page
    page = page.replace(icon_link, f'<link rel="icon" href="./{icon.name}"', 1)
    fixture = tmp_path / "live_icon.html"
    runner = [
        str(Path(node).resolve()),
        str(ROOT / "tests" / "fixtures" / "site_demo_browser.mjs"),
        chrome,
    ]
    fixture.write_text(page, encoding="utf-8")
    subprocess.run(
        [*runner, str(tmp_path / "profile_icon"), str(fixture), "live-controls"],
        check=True,
        timeout=45,
    )

    style = (
        "<style>#feature-2 [data-airgap][aria-checked=true] "
        f'{{background-image:url("./{icon.name}")}}</style>'
    )
    assert "</head>" in page
    fixture.write_text(page.replace("</head>", f"{style}</head>", 1), encoding="utf-8")
    failed = subprocess.run(
        [*runner, str(tmp_path / "profile_icon_control"), str(fixture), "live-controls"],
        capture_output=True,
        text=True,
        timeout=45,
    )
    assert failed.returncode != 0, "the offline check accepted a page request to the favicon URL"
    assert "product controls must operate offline" in failed.stderr
    assert icon.as_uri() in failed.stderr


def test_live_controls_only_exempt_browser_icon_events() -> None:
    """A delayed browser icon request is exempt, while page requests to its URL still count."""
    node = shutil.which("node")
    if not node:
        pytest.skip("the browser integration test needs Node")
    fixture = ROOT / "tests" / "fixtures" / "site_live_browser.mjs"
    script = """
import assert from "node:assert/strict";
const { controlRequestUrls } = await import(process.argv[1]);
const icon = "file:///site/icon.svg";
const event = (type, initiator, url = icon) => ({type, initiator: {type: initiator}, request: {url}});
const icons = new Set([icon]);
const early = event("Image", "parser", "file:///site/initial.svg");
const browserIcon = event("Other", "other");
const pageRequests = [
  event("Image", "parser"),
  event("Image", "other"),
  event("Fetch", "script"),
  event("Other", "parser"),
];
assert.deepEqual(controlRequestUrls([early, browserIcon], 1, icons), []);
for (const request of pageRequests) {
  assert.deepEqual(controlRequestUrls([early, browserIcon, request], 1, icons), [icon]);
}
"""
    subprocess.run(
        [str(Path(node).resolve()), "--input-type=module", "-e", script, fixture.as_uri()],
        check=True,
        timeout=10,
    )
