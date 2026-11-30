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
INSTALL_BUTTON = re.compile(
    r'<button class="copy hero-btn-solid" data-done="([^"]*)" data-copy="([^"]*)">Copy</button>'
)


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


def test_install_button_is_solid_and_copies_the_old_pages_install_command() -> None:
    old_page = (WEBSITE / "src" / "index.template.html").read_text(encoding="utf-8")
    assert f'data-copy="{INSTALL_COMMAND}"' in old_page
    match = INSTALL_BUTTON.search(_english_page())
    assert match is not None
    done_label, command = match.groups()
    assert command == INSTALL_COMMAND
    assert done_label == _english_strings()["ui.copied"]


def test_install_button_loads_copy_js_once_from_the_site_root() -> None:
    page = _english_page()
    assert page.count('<script src="/copy.js"></script>') == 1
    assert "/style.css" not in page and "/init.js" not in page


def test_install_button_install_line_sits_beside_the_button() -> None:
    joined = re.search(r'<div class="hero-cmd">(.*?)</div>', _english_page(), re.S)
    assert joined and INSTALL_BUTTON.search(joined.group(1))
    assert f">{INSTALL_COMMAND}</code>" in joined.group(1)
    assert joined.group(1).index("<code") < joined.group(1).index("<button")


def test_hero_has_one_accent_button_and_one_demo_link() -> None:
    hero = _english_page().split('<section id="hero">', 1)[1].split("</section>", 1)[0]
    assert hero.count("hero-btn-solid") == 1
    assert hero.count('href="#hero-demo"') == 1


def test_install_button_strings_are_under_hero_keys_only() -> None:
    english = json.loads(
        (WEBSITE / "i18n" / "next" / "hero" / "en.json").read_text(encoding="utf-8")
    )
    assert english["hero.install"] == "Install" and english["hero.docs"] == "Docs"
    assert all(key.startswith("hero.") for key in english)
    section = (WEBSITE / "src" / "next" / "sections" / "hero.html").read_text(encoding="utf-8")
    assert "Install</button>" not in section and ">Docs<" not in section
