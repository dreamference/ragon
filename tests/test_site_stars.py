"""The star count is written into the front page at build time; no visitor request leaves the page for it."""

from __future__ import annotations

import importlib.util
import re
from html.parser import HTMLParser
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
WEBSITE = ROOT / "website"
WORKFLOW = ROOT / ".github" / "workflows" / "docs.yml"
COUNT = re.compile(r'<span class="star-count">([^<]+)</span>')


def _builder():
    spec = importlib.util.spec_from_file_location(
        "website_builder", WEBSITE / "src" / "website_builder.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.WebsiteBuilder


BUILDER = _builder()


class _Requests(HTMLParser):
    """Collect every address a page makes the browser load by itself (not links the visitor follows)."""

    def __init__(self) -> None:
        super().__init__()
        self.loads: list[str] = []

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        values = dict(attrs)
        if tag in {"script", "img", "iframe", "source", "video", "audio", "embed"}:
            self.loads += [v for k, v in values.items() if k in {"src", "srcset"} and v]
        if (
            tag == "link"
            and values.get("href")
            and values.get("rel") not in {"canonical", "alternate"}
        ):
            self.loads.append(values["href"] or "")
        if tag == "form" and values.get("action"):
            self.loads.append(values["action"] or "")


@pytest.mark.parametrize(
    ("count", "shown"),
    [
        (1, "1"),
        (41, "41"),
        (999, "999"),
        (1000, "1k"),
        (1099, "1k"),
        (1234, "1.2k"),
        (1999, "1.9k"),
        (12345, "12.3k"),
        (100000, "100k"),
    ],
)
def test_the_count_is_written_short_above_999(count: int, shown: str) -> None:
    assert BUILDER.format_stars(count) == shown


def test_the_count_shows_from_the_first_star_and_not_before(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    stars = tmp_path / "stars.txt"
    monkeypatch.setitem(BUILDER.star_count.__func__.__globals__, "STARS_FILE", stars)
    stars.write_text("1\n", encoding="utf-8")
    assert BUILDER.star_badge() == '<span class="star-count">1</span>'
    stars.write_text("0\n", encoding="utf-8")
    assert BUILDER.star_badge() == ""


@pytest.mark.parametrize("bad", ["", "many", "-3", "1.2k", "12 34"])
def test_a_bad_star_file_is_refused(
    bad: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    stars = tmp_path / "stars.txt"
    stars.write_text(bad, encoding="utf-8")
    monkeypatch.setitem(BUILDER.star_count.__func__.__globals__, "STARS_FILE", stars)
    with pytest.raises(ValueError, match="whole number"):
        BUILDER.star_count()


def test_every_language_page_shows_the_count_in_the_github_button_and_the_star_button() -> None:
    languages = BUILDER.languages()
    shown = BUILDER.format_stars(BUILDER.star_count())
    for language in languages:
        page = BUILDER.render_next(language, languages)
        assert COUNT.findall(page) == [shown, shown], language["code"]
        hero = page[page.index('class="pill"') : page.index('class="release-badge"')]
        assert f'<span class="star-count">{shown}</span>' in hero
        star = page[page.index('class="top-btn top-star"') :]
        assert f'<span class="star-count">{shown}</span></a>' in star.split("</nav>")[0]


def test_the_committed_pages_carry_the_count_of_the_star_file() -> None:
    shown = BUILDER.format_stars(BUILDER.star_count())
    for page in [WEBSITE / "index.html", *sorted(WEBSITE.glob("*/index.html"))]:
        if page.parent.name in {"old", "demo", "join", "next", "assets"}:
            continue
        assert COUNT.findall(page.read_text(encoding="utf-8")) == [shown, shown], page


def test_the_built_page_makes_no_request_to_another_party_for_the_count() -> None:
    languages = BUILDER.languages()
    for language in languages:
        page = BUILDER.render_next(language, languages)
        parser = _Requests()
        parser.feed(page)
        for address in parser.loads:
            assert not re.match(r"(?:https?:)?//", address.strip()), (language["code"], address)
        # The count is text in the page, not something a script or a badge picture fetches.
        for forbidden in ("api.github.com", "shields.io", "stargazers_count", "img.shields"):
            assert forbidden not in page, (language["code"], forbidden)
    for script in (WEBSITE / "src" / "next" / "js").glob("*.js"):
        text = script.read_text(encoding="utf-8")
        for forbidden in ("api.github.com", "shields.io", "stargazers_count"):
            assert forbidden not in text, (script.name, forbidden)


def test_the_docs_workflow_writes_the_count_and_runs_daily() -> None:
    workflow = WORKFLOW.read_text(encoding="utf-8")
    assert "schedule:" in workflow and "cron:" in workflow
    assert "website/src/stars.txt" in workflow and ".stargazers_count" in workflow
    # The count is written before the pages are assembled and checked.
    assert workflow.index("stargazers_count") < workflow.index("Assemble the site")


def test_a_release_publish_starts_the_site_build_on_main_and_deploys_nothing_from_the_tag() -> None:
    """#1672: a release run has the tag's facts and may not deploy to github-pages, so it dispatches."""
    text = WORKFLOW.read_text(encoding="utf-8")
    jobs = dict(
        re.findall(r"(?m)^  ([a-z-]+):\n((?:    .*\n|\s*\n)+)", text.split("\njobs:\n", 1)[1])
    )

    assert "if: github.event_name != 'release'" in jobs["build"]
    assert "needs: build" in jobs["deploy"] and "needs: deploy" in jobs["verify"]
    dispatch = jobs["dispatch-release"]
    assert "if: github.event_name == 'release'" in dispatch
    assert "actions: write" in dispatch
    assert "gh workflow run docs.yml" in dispatch and "--ref main" in dispatch
    assert "always()" not in jobs["deploy"] and "always()" not in jobs["verify"].split("steps:")[0]
