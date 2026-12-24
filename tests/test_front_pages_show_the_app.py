"""README.md and the website's front page show the desktop app, and name a switched feature as such."""

from __future__ import annotations

import hashlib
import json
import re
import struct
from pathlib import Path
from typing import Final

import pytest

REPO: Final[Path] = Path(__file__).resolve().parents[1]
WEBSITE: Final[Path] = REPO / "website"
# `desktop/electron/e2e/docs-pictures.e2e.ts` takes this picture from the packaged app.
PICTURE: Final[str] = "docs/assets/desktop/review.png"
# The site's smaller copy of it (64 colours, lossless WebP), and the picture it was made from. When the picture
# in the docs is taken again, make the copy again and put the new digest here.
SITE_PICTURE: Final[str] = "/assets/desktop/review.webp"
SITE_PICTURE_SOURCE: Final[str] = "a7b90cb069bee31dc99f955adfed2118ae9f646e7b9e614a95fbea7b10c32236"
LANGUAGES: Final[tuple[str, ...]] = tuple(
    language["code"]
    for language in json.loads((WEBSITE / "src" / "languages.json").read_text(encoding="utf-8"))
)
# Features that are off until a [features] switch is set, by a name a reader would see, and the code that reads it.
SWITCHED: Final[tuple[tuple[str, str, str], ...]] = (
    (r"JetBrains", "jetbrains_plugin", "ragon-rs/web/src/ide_bridge.rs"),
    (r"Claude API", "claude_api", "dreamference"),
    (r"node pairing", "node_pairing_v2", "ragon-rs/src/auth/mod.rs"),
    (r"remote sessions", "remote_sessions", "ragon-rs/src/lib.rs"),
    (r"native diff", "ide_native_diffs", "ide/vscode/src/diff.ts"),
    (r"messenger groups", "messenger_groups", "ragon-rs/chat/src/cli.rs"),
)
OFF: Final[re.Pattern[str]] = re.compile(r"\boff by default\b", re.IGNORECASE)


def page(code: str) -> str:
    return (WEBSITE / code / "index.html").read_text(encoding="utf-8")


def strings(section: str, code: str) -> dict[str, str]:
    path = WEBSITE / "i18n" / "next" / section / f"{code}.json"
    return json.loads(path.read_text(encoding="utf-8"))


def unmarked(text: str) -> list[str]:
    """The switched features this text presents without saying they are off by default."""
    return [
        name
        for name, _, _ in SWITCHED
        if re.search(name, text, re.IGNORECASE) and not OFF.search(text)
    ]


def test_the_readme_shows_the_app() -> None:
    """The README has the picture, described in words, at the size the file really has."""
    text = (REPO / "README.md").read_text(encoding="utf-8")
    shown = re.search(
        rf'<img src="{re.escape(PICTURE)}" alt="([^"]+)" width="(\d+)" height="(\d+)">', text
    )

    assert shown is not None
    assert len(shown[1].split()) >= 8
    head = (REPO / PICTURE).read_bytes()[:24]
    assert head[:8] == b"\x89PNG\r\n\x1a\n"
    assert struct.unpack(">II", head[16:24]) == (int(shown[2]), int(shown[3]))


@pytest.mark.parametrize("code", ["", *LANGUAGES])
def test_the_front_page_shows_the_app(code: str) -> None:
    """Every language's front page has the picture, described in that language, at its real size."""
    shown = re.search(
        rf'<img src="{re.escape(SITE_PICTURE)}" alt="([^"]+)" width="(\d+)" height="(\d+)" loading="lazy">',
        page(code),
    )

    assert shown is not None
    assert shown[1] == strings("desktop-app", code or "en")["desktop-app.alt"]
    head = (WEBSITE / SITE_PICTURE.lstrip("/")).read_bytes()[:25]
    assert (head[:4], head[8:16], head[20]) == (b"RIFF", b"WEBPVP8L", 0x2F)
    bits = int.from_bytes(head[21:25], "little")
    assert ((bits & 0x3FFF) + 1, (bits >> 14 & 0x3FFF) + 1) == (int(shown[2]), int(shown[3]))


def test_the_site_picture_is_made_from_the_picture_in_the_docs() -> None:
    """A new picture in the docs asks for a new copy on the site."""
    assert hashlib.sha256((REPO / PICTURE).read_bytes()).hexdigest() == SITE_PICTURE_SOURCE


def test_the_readme_names_a_switched_feature_as_such() -> None:
    """A README paragraph or table row about a feature behind a switch says it is off by default."""
    text = (REPO / "README.md").read_text(encoding="utf-8")
    parts = [part for block in text.split("\n\n") for part in re.split(r"\n(?=\|)", block)]

    assert {part: found for part in parts if (found := unmarked(part))} == {}


def test_the_front_page_names_a_switched_feature_as_such() -> None:
    """A section of the front page about a feature behind a switch says it is off by default."""
    sections = re.findall(r"<section id=\"([^\"]+)\".*?</section>", page(""), re.DOTALL)
    bodies = re.findall(r"<section id=\".*?</section>", page(""), re.DOTALL)

    assert len(sections) > 10
    assert {
        name: found
        for name, body in zip(sections, bodies, strict=True)
        if (found := unmarked(body))
    } == {}


@pytest.mark.parametrize("code", LANGUAGES)
def test_every_language_says_the_jetbrains_plugin_is_off(code: str) -> None:
    """The sentence is on the page of each language, in that language."""
    sentence = strings("editor", code)["editor.jetbrains_off"]

    assert "JetBrains" in sentence
    assert f'<p>{sentence} <a href="/docs/ide-jetbrains/">' in page(code)
    assert code == "en" or sentence != strings("editor", "en")["editor.jetbrains_off"]


@pytest.mark.parametrize(("name", "switch", "source"), SWITCHED)
def test_the_switches_are_real_and_the_check_sees_them(name: str, switch: str, source: str) -> None:
    """The code reads each switch, and a text that names the feature without it being off is reported."""
    path = REPO / source
    files = [path] if path.is_file() else sorted(path.rglob("*.py"))

    assert any(switch in file.read_text(encoding="utf-8") for file in files)
    assert unmarked(f"Try {name} today.") == [name]
    assert unmarked(f"Try {name}, off by default.") == []
