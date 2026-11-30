"""Tests of the new front page's design tokens (spec §1), read from its base stylesheet."""

from __future__ import annotations

import re
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
BASE_CSS = REPO / "website" / "src" / "next" / "css" / "base.css"
OLD_STYLE = REPO / "website" / "style.css"


def _block(css: str, selector: str) -> dict[str, str]:
    """Return the custom properties declared in the first block for ``selector``."""
    match = re.search(re.escape(selector) + r"\s*\{([^}]*)\}", css)
    assert match, f"no {selector} block in base.css"
    return dict(re.findall(r"(--[\w-]+)\s*:\s*([^;]+);", match.group(1)))


def _root() -> dict[str, str]:
    return _block(BASE_CSS.read_text(encoding="utf-8"), ":root")


def _light() -> dict[str, str]:
    return _block(BASE_CSS.read_text(encoding="utf-8"), "[data-theme=light]")


def test_tokens_header_height_and_blur() -> None:
    root = _root()
    assert root["--header-height"].strip() == "57px"
    assert root["--header-blur"].strip() == "8px"


def test_tokens_header_background_is_95_percent() -> None:
    for block in (_root(), _light()):
        match = re.fullmatch(
            r"rgba\(\s*[\d\s,]+,\s*0?\.95\s*\)", block["--color-header-bg"].strip()
        )
        assert match, block["--color-header-bg"]


def test_tokens_radii_are_6_and_8_with_full_pills() -> None:
    root = _root()
    assert root["--radius-button"].strip() == "6px"
    assert root["--radius-card"].strip() == "8px"
    assert root["--radius-pill"].strip() == "9999px"


def test_tokens_transitions_are_150_200_and_300_ms() -> None:
    root = _root()
    assert root["--transition-fast"].strip() == "150ms"
    assert root["--transition-base"].strip() == "200ms"
    assert root["--transition-slow"].strip() == "300ms"


def test_tokens_no_shadows() -> None:
    assert _root()["--shadow"].strip() == "none"
    assert "box-shadow" not in BASE_CSS.read_text(encoding="utf-8")


def test_tokens_dark_is_the_default_and_light_overrides_colours() -> None:
    root, light = _root(), _light()
    assert root["--color-bg"].strip() == "#0f141c"
    assert root["--color-ink"].strip() == "#eef2f7"
    assert light["--color-bg"].strip() == "#ffffff"
    assert light["--color-ink"].strip() == "#242a32"
    # The light block only overrides colours; geometry and timing stay in :root.
    assert not any(name.startswith(("--radius", "--transition", "--header")) for name in light)


def test_tokens_accent_is_the_old_ragon_orange() -> None:
    old = OLD_STYLE.read_text(encoding="utf-8")
    old_accent = re.search(r"--accent:\s*(#[0-9a-fA-F]{6})\s*;", old)
    assert old_accent, "old style.css no longer names --accent"
    assert _root()["--color-accent"].strip().lower() == old_accent.group(1).lower()
    assert _light()["--color-accent"].strip().lower() == old_accent.group(1).lower()
