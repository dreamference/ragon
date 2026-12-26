"""The 2026-12-01 site answers: the trust line, the privacy page's two sections, Copy as Markdown, comparison."""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
SITE = ROOT / "website"
LANGUAGES = [
    lang["code"]
    for lang in json.loads((SITE / "src" / "languages.json").read_text(encoding="utf-8"))
]


def test_the_every_page_line_names_what_ragon_does_not_send_and_never_no_cookies():
    for code in LANGUAGES:
        strings = json.loads(
            (SITE / "i18n" / "next" / "footer" / f"{code}.json").read_text(encoding="utf-8")
        )
        assert "cookie" not in strings["footer.trust"].lower(), code
        assert "Ragon" in strings["footer.trust"], code
    for page in (
        SITE / "index.html",
        SITE / "en" / "index.html",
        SITE / "en" / "privacy" / "index.html",
    ):
        text = page.read_text(encoding="utf-8")
        assert "no telemetry, no cookies" not in text.lower(), page
        assert (
            'class="footer-trust"><a href="/en/privacy/">'
            "Ragon sends no analytics or crash reports, and no telemetry by default</a>"
            in text
        ), page


def test_the_privacy_page_has_both_sections_and_lists_the_planned_networks():
    text = (SITE / "en" / "privacy" / "index.html").read_text(encoding="utf-8")
    assert "What Ragon does not send" in text and "What this website sets" in text
    for needle in ("Reddit", "Google", "Global Privacy Control", "Do Not Track", "opt out"):
        assert needle in text, needle


def test_nothing_loads_from_other_hosts_and_no_cookie_code_is_on():
    for page in (SITE / "en" / "index.html", SITE / "en" / "privacy" / "index.html"):
        text = page.read_text(encoding="utf-8")
        for host in (
            "reddit.com",
            "redditstatic",
            "googletagmanager",
            "google-analytics",
            "googleadservices",
        ):
            assert host not in text, (page, host)
        assert "document.cookie" not in text


def test_the_docs_footer_line_is_the_new_one():
    assert "Ragon sends no analytics or crash reports, and no telemetry by default" in (
        ROOT / "mkdocs.yml"
    ).read_text(encoding="utf-8")
    assert "no cookies" not in (ROOT / "mkdocs.yml").read_text(encoding="utf-8").lower()


def test_the_docs_publish_each_page_markdown_for_the_copy_button(tmp_path):
    # The hook imports mkdocs, a docs-build tool and not a package dependency.
    pytest.importorskip("mkdocs")
    spec = importlib.util.spec_from_file_location(
        "brand_hook", ROOT / "docs" / "overrides" / "brand.py"
    )
    brand = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(brand)

    class File:
        dest_uri = "compare/ollama/index.html"

    class Page:
        file = File()

    brand.on_page_markdown("# Hello\n", Page(), {}, None)
    brand.on_post_build({"site_dir": str(tmp_path)})
    assert (tmp_path / "compare" / "ollama" / "index.md").read_text(encoding="utf-8") == "# Hello\n"
    script = (ROOT / "docs" / "javascripts" / "copy-markdown.js").read_text(encoding="utf-8")
    assert "Copy as Markdown" in script and "index.md" in script and "http" not in script
    assert "javascripts/copy-markdown.js" in (ROOT / "mkdocs.yml").read_text(encoding="utf-8")


def test_the_comparison_page_says_what_the_other_tool_does_well_and_who_should_pick_it():
    text = (ROOT / "docs" / "compare" / "ollama.md").read_text(encoding="utf-8")
    assert "## What Ollama does well" in text and "## Which should you pick" in text
    assert "which builds Ragon" in text
    for line in text.split("## What Ollama does well")[1].splitlines():
        if line.startswith("- "):
            assert "](https://" in line, line
