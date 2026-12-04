"""Cross-links between the product site, the README and the docs site stay valid.

No website page and no README link points to a docs/*.md file view on GitHub, every link into
/docs/ names a page of the built MkDocs site (not a redirect left for an old address) and, when it
carries one, an anchor of that page, and every https://ragon.dreamference.ai/#... fragment in docs/
names an id in website/index.html.
"""

from __future__ import annotations

import importlib.util
import re
import subprocess
import sys
from html.parser import HTMLParser
from pathlib import Path
from types import ModuleType
from urllib.parse import urlparse

import pytest

ROOT = Path(__file__).resolve().parent.parent
WEBSITE = ROOT / "website"
DOCS = ROOT / "docs"
README = ROOT / "README.md"
DOCS_URL = "https://ragon.dreamference.ai/docs/"
DOCS_WEBSITE_FRAGMENT = re.compile(r"https://ragon\.dreamference\.ai/?#([^\s\"')>]+)")
FILE_VIEW = re.compile(
    r"github\.com/dreamference/ragon/(?:blob|tree)/[^\s\"')]*?docs/[^\s\"')#]*\.md"
)
README_LOCAL_DOC = re.compile(r"\]\((docs/(?!dev/)[^)\s]*\.md)[^)]*\)")
README_DOCS_LINK = re.compile(r"\]\((" + re.escape(DOCS_URL) + r"[^)\s]*)\)")
REDIRECT_STUB = "<title>Redirecting...</title>"


def _load_builder() -> ModuleType:
    spec = importlib.util.spec_from_file_location(
        "website_builder", WEBSITE / "src" / "website_builder.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


MODULE = _load_builder()
BUILDER = MODULE.WebsiteBuilder


class _Page(HTMLParser):
    """Collects the hrefs and the element ids of one HTML page."""

    def __init__(self) -> None:
        super().__init__()
        self.hrefs: list[str] = []
        self.ids: set[str] = set()

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        values = dict(attrs)
        if values.get("id"):
            self.ids.add(str(values["id"]))
        if tag == "a" and values.get("href"):
            self.hrefs.append(str(values["href"]))


def _parse(path: Path) -> _Page:
    page = _Page()
    page.feed(path.read_text(encoding="utf-8"))
    return page


@pytest.fixture(scope="module")
def built_docs(tmp_path_factory: pytest.TempPathFactory) -> Path:
    """Build the MkDocs site (strict, as the docs workflow does) into a temporary folder."""
    for module in ("mkdocs", "material", "mkdocs_redirects"):
        if importlib.util.find_spec(module) is None:
            pytest.skip(f"{module} is not installed here; the docs workflow runs this test")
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


@pytest.fixture(scope="module")
def website_pages(tmp_path_factory: pytest.TempPathFactory) -> list[Path]:
    """The old page in every language and the new page, built from the sources."""
    out = tmp_path_factory.mktemp("website")
    with pytest.MonkeyPatch.context() as patch:
        patch.delenv(MODULE.FRONT_SWITCH, raising=False)
        patch.delenv(MODULE.NEXT_SWITCH, raising=False)
        BUILDER.build(out_dir=out)
        BUILDER.build_next(out)
    pages = sorted(out.rglob("*.html"))
    assert len(pages) > 20
    return pages


def _website_docs_links(pages: list[Path]) -> list[tuple[str, str]]:
    links = []
    for page in pages:
        for href in _parse(page).hrefs:
            parsed = urlparse(href)
            if parsed.netloc in ("", "ragon.dreamference.ai") and parsed.path.startswith("/docs/"):
                links.append((page.name, href))
    return links


def test_no_website_page_links_to_a_docs_file_view(website_pages: list[Path]) -> None:
    committed = sorted(WEBSITE.glob("*.html")) + sorted(WEBSITE.glob("*/index.html"))
    for page in [*website_pages, *committed]:
        found = FILE_VIEW.findall(page.read_text(encoding="utf-8"))
        assert not found, (page, found)


def test_readme_links_docs_pages_on_the_site_not_files() -> None:
    text = README.read_text(encoding="utf-8")
    assert not FILE_VIEW.findall(text)
    assert not README_LOCAL_DOC.findall(text)
    assert README_DOCS_LINK.findall(text), "the README has no link into the docs site"


def test_website_has_docs_links(website_pages: list[Path]) -> None:
    hrefs = {href for _, href in _website_docs_links(website_pages)}
    assert any(href != "/docs/" for href in hrefs), hrefs


def test_every_docs_link_resolves_to_a_built_docs_page(
    website_pages: list[Path], built_docs: Path
) -> None:
    links = _website_docs_links(website_pages)
    links += [
        ("README.md", url[len("https://ragon.dreamference.ai") :])
        for url in README_DOCS_LINK.findall(README.read_text(encoding="utf-8"))
    ]
    assert links
    for source, href in links:
        parsed = urlparse(href)
        rel = parsed.path[len("/docs/") :]
        target = (
            built_docs / rel / "index.html" if rel == "" or rel.endswith("/") else built_docs / rel
        )
        assert target.is_file(), (source, href, "no such page in the built docs")
        text = target.read_text(encoding="utf-8")
        assert REDIRECT_STUB not in text, (source, href, "an old address; link the new page")
        if parsed.fragment:
            assert parsed.fragment in _parse(target).ids, (source, href, "no such anchor")


def _docs_website_fragments(docs_dir: Path) -> list[tuple[str, str]]:
    return [
        (doc.relative_to(docs_dir).as_posix(), fragment)
        for doc in sorted(docs_dir.rglob("*.md"))
        for fragment in DOCS_WEBSITE_FRAGMENT.findall(doc.read_text(encoding="utf-8"))
    ]


def test_every_docs_website_fragment_resolves_to_website_index(tmp_path: Path) -> None:
    """Every https://ragon.dreamference.ai/#... link in docs/ names an id in website/index.html."""
    anchors = _parse(WEBSITE / "index.html").ids
    links = _docs_website_fragments(DOCS)
    assert links, "docs/ has no fragment link to https://ragon.dreamference.ai/#..."
    for source, fragment in links:
        assert fragment in anchors, (source, fragment, "no such id in website/index.html")

    probe = tmp_path / "broken.md"
    probe.write_text(
        "See [missing](https://ragon.dreamference.ai/#no-such-section).\n", encoding="utf-8"
    )
    assert _docs_website_fragments(tmp_path) == [("broken.md", "no-such-section")]
    assert "no-such-section" not in anchors
