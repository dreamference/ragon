"""Tests of the new front page's hero buttons: the command, its Copy button and the link to the demo."""

from __future__ import annotations

import importlib.util
import json
import re
from pathlib import Path
from types import ModuleType

WEBSITE = Path(__file__).resolve().parent.parent / "website"
INSTALL_COMMAND = (
    "curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash"
)
INSTALL_BUTTON = re.compile(r'<a class="hero-install-btn" id="install" href="([^"]*)">Install</a>')
DOCS_INSTALL_PAGE = "/docs/get-started/installation/"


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
ENGLISH = next(lang for lang in LANGUAGES if lang["code"] == "en")


def _english_page() -> str:
    return BUILDER.render_next(ENGLISH, LANGUAGES)


def _english_strings() -> dict[str, str]:
    return json.loads((WEBSITE / "i18n" / "en.json").read_text(encoding="utf-8"))


def test_install_button_is_one_link_to_the_docs_install_page() -> None:
    hero = _english_page().split('<section id="hero">', 1)[1].split("</section>", 1)[0]
    match = INSTALL_BUTTON.search(hero)
    assert match is not None
    assert match.group(1) == DOCS_INSTALL_PAGE
    assert hero.count("<button") == 0 and hero.count("<a ") == hero.count("</a>")


def test_front_page_has_no_install_command_and_no_copy_button() -> None:
    page = _english_page()
    without_fit = re.sub(r'<section id="fit"[^>]*>.*?</section>', "", page, flags=re.DOTALL)
    assert "download/install.sh" not in page and "download/install.ps1" not in page
    assert "curl -fsSL" not in without_fit and "irm https" not in without_fit
    assert "data-copy" not in without_fit and "/copy.js" not in page
    assert 'id="install"' in page and 'id="install-' not in page.replace('id="install"', "")


def test_install_button_is_the_only_button_beside_the_demo_link() -> None:
    hero = _english_page().split('<section id="hero">', 1)[1].split("</section>", 1)[0]
    assert hero.count("hero-install-btn") == 1
    assert hero.count('href="#hero-demo"') == 1
    assert hero.index("hero-install-btn") < hero.index('href="#hero-demo"')


def test_every_install_link_on_the_front_page_lands_on_the_install_page() -> None:
    page = _english_page()
    for match in re.finditer(r'<a [^>]*href="([^"]*)"[^>]*>Install</a>', page):
        assert match.group(1).startswith(DOCS_INSTALL_PAGE), match.group(1)
    assert page.count(">Install</a>") >= 3


def test_old_install_anchors_are_forwarded_to_the_install_page() -> None:
    script = (WEBSITE / "src" / "next" / "js" / "legacy-anchors.js").read_text(encoding="utf-8")
    for old in (
        "#install",
        "#install-linux-node",
        "#install-linux-client",
        "#install-macos",
        "#install-windows",
    ):
        assert f'"{old}"' in script, old
    assert DOCS_INSTALL_PAGE in script


def test_install_button_strings_are_under_hero_keys_only() -> None:
    english = json.loads(
        (WEBSITE / "i18n" / "next" / "hero" / "en.json").read_text(encoding="utf-8")
    )
    assert english["hero.install"] == "Install" and english["hero.docs"] == "Docs"
    assert all(key.startswith("hero.") for key in english)
    section = (WEBSITE / "src" / "next" / "sections" / "hero.html").read_text(encoding="utf-8")
    assert "Install</button>" not in section and ">Docs<" not in section
