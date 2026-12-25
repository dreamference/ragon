"""The product site: docs canonical links carry /docs/, and the site root has robots.txt and sitemap.xml."""

from __future__ import annotations

import importlib.util
import re
import subprocess
import sys
from pathlib import Path
from types import ModuleType

import pytest

ROOT = Path(__file__).resolve().parent.parent
WEBSITE = ROOT / "website"
SITE = "https://ragon.dreamference.ai"
DOCS = f"{SITE}/docs/"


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
CODES = [lang["code"] for lang in LANGUAGES]


@pytest.fixture(scope="module")
def built_docs(tmp_path_factory: pytest.TempPathFactory) -> Path:
    """Build the MkDocs site (strict, as the workflow does) into a temporary folder."""
    for module in ("mkdocs", "material", "mkdocs_redirects"):
        if importlib.util.find_spec(module) is None:
            pytest.skip(f"{module} is not installed here; the docs workflow builds the site")
    out = tmp_path_factory.mktemp("docs") / "site"
    result = subprocess.run(
        [sys.executable, "-m", "mkdocs", "build", "--strict", "--site-dir", str(out)],
        cwd=ROOT,
        capture_output=True,
        text=True,
        timeout=600,
        check=False,
    )
    assert result.returncode == 0, result.stderr[-2000:]
    return out


def test_mkdocs_site_url_carries_the_docs_path() -> None:
    match = re.search(
        r"^site_url:\s*(\S+)\s*$", (ROOT / "mkdocs.yml").read_text(encoding="utf-8"), re.M
    )
    assert match is not None
    assert match.group(1) == DOCS


def test_built_docs_canonical_links_start_with_the_docs_path(built_docs: Path) -> None:
    pages = sorted(built_docs.rglob("*.html"))
    pages = [page for page in pages if page.name != "404.html"]  # the error page has no canonical
    # An old address is a redirect stub whose canonical is its new page, relative to it.
    pages = [page for page in pages if "<title>Redirecting...</title>" not in page.read_text()]
    # A raw example page (an .html file under docs/) is copied as it is, with no theme and so no canonical link.
    pages = [page for page in pages if not (ROOT / "docs" / page.relative_to(built_docs)).is_file()]
    assert len(pages) > 5
    for page in pages:
        found = re.findall(
            r'<link rel="canonical" href="([^"]+)"', page.read_text(encoding="utf-8")
        )
        assert found, page
        assert all(href.startswith(DOCS) for href in found), (page, found)
    start = (built_docs / "index.html").read_text(encoding="utf-8")
    assert f'<link rel="canonical" href="{DOCS}"' in start


def test_built_docs_sitemap_lists_only_docs_addresses(built_docs: Path) -> None:
    locs = re.findall(
        r"<loc>([^<]+)</loc>", (built_docs / "sitemap.xml").read_text(encoding="utf-8")
    )
    assert locs
    assert all(loc.startswith(DOCS) for loc in locs), locs


def test_site_root_has_robots_txt_that_allows_all_and_names_both_sitemaps() -> None:
    robots = (WEBSITE / "robots.txt").read_text(encoding="utf-8")
    assert robots == BUILDER.robots()
    assert "User-agent: *\nAllow: /\n" in robots
    assert "Disallow" not in robots
    assert f"Sitemap: {SITE}/sitemap.xml\n" in robots
    assert f"Sitemap: {DOCS}sitemap.xml\n" in robots


def test_site_root_sitemap_lists_every_language_front_page() -> None:
    sitemap = (WEBSITE / "sitemap.xml").read_text(encoding="utf-8")
    assert sitemap == BUILDER.sitemap(LANGUAGES, privacy=True)
    found = re.findall(r"<loc>([^<]+)</loc>", sitemap)
    assert sum(loc.endswith("/companies/") for loc in found) == len(CODES)
    locs = [loc for loc in found if "/privacy/" not in loc and "/companies/" not in loc]
    assert sorted(locs) == sorted(f"{SITE}{BUILDER.page_path(code)}" for code in CODES)
    assert len(set(locs)) == len(CODES) == 20
    assert f"{SITE}/" in locs


def test_build_writes_robots_and_sitemap_into_the_root(tmp_path: Path) -> None:
    BUILDER.build(out_dir=tmp_path)
    assert (tmp_path / "robots.txt").read_text(encoding="utf-8") == BUILDER.robots()
    assert (tmp_path / "sitemap.xml").read_text(encoding="utf-8") == BUILDER.sitemap(
        LANGUAGES, privacy=True
    )


def test_docs_ship_the_product_stylesheet_tokens(built_docs: Path) -> None:
    """The browser loads the exact same token declarations as the product page."""
    tokens = WEBSITE / "src/next/css/tokens.css"
    assert (built_docs / "stylesheets/tokens.css").read_bytes() == tokens.read_bytes()
    assert 'href="stylesheets/tokens.css"' in (built_docs / "index.html").read_text(
        encoding="utf-8"
    )
    assert tokens.read_text(encoding="utf-8").strip() in BUILDER.concat_files(tokens.parent, ".css")


def test_architecture_diagrams_render_without_a_remote_script(built_docs: Path) -> None:
    """The documentation ships diagrams that can be read with scripting disabled."""
    page = (built_docs / "reference/architecture/index.html").read_text(encoding="utf-8")
    assert 'class="mermaid"' not in page
    for name in ("service-routes.svg", "build-route.svg"):
        assert f'src="../../assets/{name}"' in page
        assert (built_docs / "assets" / name).is_file()


@pytest.mark.parametrize("language", LANGUAGES, ids=lambda language: language["code"])
def test_the_privacy_page_names_itself_in_every_other_language(language: dict[str, str]) -> None:
    page = (WEBSITE / language["code"] / "privacy" / "index.html").read_text(encoding="utf-8")
    alternates = re.findall(r'<link rel="alternate" hreflang="[^"]+" href="([^"]+)">', page)
    expected = [SITE + BUILDER.privacy_path(other["code"]) for other in LANGUAGES]
    assert sorted(alternates) == sorted([*expected, SITE + BUILDER.privacy_path("en")])
