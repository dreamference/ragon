"""The front page names the latest release in its first screen, linked to that release."""

from __future__ import annotations

import importlib.util
import re
from pathlib import Path

import pytest

WEBSITE = Path(__file__).resolve().parent.parent / "website"
BADGE = re.compile(
    r'<a class="release-badge" href="https://github\.com/dreamference/ragon/releases/tag/(v\d+\.\d+\.\d+(?:\.\d+)?)">(v\d+\.\d+\.\d+(?:\.\d+)?)</a>'
)


def _builder():
    spec = importlib.util.spec_from_file_location(
        "website_builder", WEBSITE / "src" / "website_builder.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.WebsiteBuilder


BUILDER = _builder()


def test_release_file_holds_a_plain_tag() -> None:
    assert re.fullmatch(r"v\d+\.\d+\.\d+(?:\.\d+)?", BUILDER.latest_release())


def test_every_language_page_names_the_release_in_the_hero_and_links_it() -> None:
    tag = BUILDER.latest_release()
    languages = BUILDER.languages()
    for language in languages:
        page = BUILDER.render_next(language, languages)
        match = BADGE.search(page)
        assert match is not None, language["code"]
        assert match.group(1) == match.group(2) == tag
        assert page.index("release-badge") < page.index('id="hero-demo"')


def test_committed_front_page_matches_the_release_file() -> None:
    page = (WEBSITE / "index.html").read_text(encoding="utf-8")
    match = BADGE.search(page)
    assert match is not None and match.group(2) == BUILDER.latest_release()


def test_a_bad_release_file_is_refused(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    bad = tmp_path / "release.txt"
    bad.write_text("latest\n", encoding="utf-8")
    monkeypatch.setitem(BUILDER.latest_release.__func__.__globals__, "RELEASE_FILE", bad)
    with pytest.raises(ValueError):
        BUILDER.latest_release()


def test_a_four_part_patch_tag_is_accepted(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    good = tmp_path / "release.txt"
    good.write_text("v0.9.9.1\n", encoding="utf-8")
    monkeypatch.setitem(BUILDER.latest_release.__func__.__globals__, "RELEASE_FILE", good)
    assert BUILDER.latest_release() == "v0.9.9.1"
