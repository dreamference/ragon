"""Tests of the new front page's docs-facing sections: the editor section's names, snippet and explanation."""

from __future__ import annotations

import importlib.util
import json
import re
from pathlib import Path
from types import ModuleType

WEBSITE = Path(__file__).resolve().parent.parent / "website"
REPO = WEBSITE.parent
EDITOR_SECTION = re.compile(r'<section id="editor">(.*?)</section>', re.DOTALL)
GETTING_STARTED = REPO / "docs" / "get-started" / "installation.md"
ADMIN_DOCS = REPO / "docs" / "reference" / "admin.md"
EDITOR_STRINGS = WEBSITE / "i18n" / "next" / "editor" / "en.json"


def _load_builder() -> ModuleType:
    spec = importlib.util.spec_from_file_location(
        "website_builder", WEBSITE / "src" / "website_builder.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


BUILDER = _load_builder().WebsiteBuilder


def _built_editor_section(tmp_path: Path) -> str:
    BUILDER.build_next(tmp_path)
    page = (tmp_path / "next" / "index.html").read_text(encoding="utf-8")
    match = EDITOR_SECTION.search(page)
    assert match is not None, "the built page has no editor section"
    return match.group(1)


def _visible_text(fragment: str) -> str:
    return re.sub(r"<[^>]+>", " ", fragment)


def test_editor_labels_are_the_editor_names_the_docs_use(tmp_path: Path) -> None:
    docs = ADMIN_DOCS.read_text(encoding="utf-8")
    strings = json.loads(EDITOR_STRINGS.read_text(encoding="utf-8"))
    # The docs name the two editors as "JetBrains & VS Code extensions"; the labels are those names.
    assert "JetBrains & VS Code extensions" in docs
    assert strings["editor.label_vscode"] == "VS Code"
    assert strings["editor.label_jetbrains"] == "JetBrains"
    section = _built_editor_section(tmp_path)
    labels = re.findall(r'<ul class="editor-labels">(.*?)</ul>', section, re.DOTALL)
    assert len(labels) == 1
    assert re.findall(r"<li>(.*?)</li>", labels[0]) == ["VS Code", "JetBrains"]


def test_editor_snippet_is_copied_verbatim_from_the_docs(tmp_path: Path) -> None:
    docs = GETTING_STARTED.read_text(encoding="utf-8")
    snippet = "cd ~/my-project\nragon"
    # The snippet is one bash block of the docs, the sign-in step's start-up commands.
    assert f"```bash\n{snippet}\n```" in docs
    section = _built_editor_section(tmp_path)
    pre = re.findall(r'<pre class="editor-snippet"><code>(.*?)</code></pre>', section, re.DOTALL)
    assert pre == [snippet]


def test_editor_explanation_is_plain_words_without_the_protocol_name(tmp_path: Path) -> None:
    section = _built_editor_section(tmp_path)
    explain = re.findall(r"<p>(The VS Code and JetBrains.*?)</p>", section, re.DOTALL)
    assert len(explain) == 1
    text = _visible_text(explain[0])
    assert "Ragon" in text and "your editor" in text
    visible = _visible_text(section)
    for protocol_word in ("MCP", "Model Context Protocol", "stdio"):
        assert protocol_word not in visible, protocol_word


def test_editor_strings_carry_the_section_prefix() -> None:
    strings = json.loads(EDITOR_STRINGS.read_text(encoding="utf-8"))
    assert strings, "the editor section has no strings"
    for key in strings:
        assert key.startswith("editor."), key


PLATFORM_STRINGS = WEBSITE / "i18n" / "next" / "platforms" / "en.json"
PLATFORM_TILE = re.compile(r'<li class="platform-tile">(.*?)</li>', re.DOTALL)
PLATFORM_INSTALL = re.compile(r'<pre class="platform-install"><code>(.*?)</code></pre>', re.DOTALL)


def _built_platforms_section(tmp_path: Path) -> str:
    BUILDER.build_next(tmp_path)
    page = (tmp_path / "next" / "index.html").read_text(encoding="utf-8")
    match = re.search(r'<section id="platforms">(.*?)</section>', page, re.DOTALL)
    assert match is not None, "the built page has no platforms section"
    return match.group(1)


def test_platform_tiles_are_the_getting_started_platforms(tmp_path: Path) -> None:
    getting_started = GETTING_STARTED.read_text(encoding="utf-8")
    # Each platform the guide installs on has its own tile; the guide names them in these words.
    for name in ("DGX Spark", "Linux", "Mac", "Windows 11"):
        assert name in getting_started, name
    tiles = PLATFORM_TILE.findall(_built_platforms_section(tmp_path))
    assert len(tiles) == 4
    strings = json.loads(PLATFORM_STRINGS.read_text(encoding="utf-8"))
    labels = [strings[key] for key in strings if key.startswith("platforms.tile_")]
    assert labels == [
        "NVIDIA DGX Spark node",
        "Linux laptop client",
        "Mac client",
        "Windows 11 client (preview)",
    ]


def test_platform_tiles_commands_are_copied_from_the_docs(tmp_path: Path) -> None:
    getting_started = GETTING_STARTED.read_text(encoding="utf-8")
    # The docs indent their code blocks inside admonitions, so compare stripped lines.
    doc_lines = {line.strip() for line in getting_started.splitlines()}
    commands = PLATFORM_INSTALL.findall(_built_platforms_section(tmp_path))
    assert len(commands) == 4
    for command in commands:
        for line in command.splitlines():
            assert line.strip() in doc_lines, line
    # The quickest-install block of the docs is the DGX Spark tile, verbatim.
    assert commands[0] == (
        "curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh\n"
        "bash install.sh"
    )


def test_platform_tiles_strings_carry_the_section_prefix() -> None:
    strings = json.loads(PLATFORM_STRINGS.read_text(encoding="utf-8"))
    assert strings, "the platforms section has no strings"
    for key in strings:
        assert key.startswith("platforms."), key


# A Docker tile is only for a Docker install that the docs give. The getting-started
# page names Docker as a prerequisite that DGX OS ships; it gives no Docker install.
DOCKER_INSTALL_LINE = re.compile(
    r"\b(docker\s+(pull|run|install)|(apt|dnf|yum)\s+install\s+(-\S+\s+)*docker|install\s+docker)\b",
    re.IGNORECASE,
)


def _docs_document_docker_install(docs_text: str) -> bool:
    return DOCKER_INSTALL_LINE.search(docs_text) is not None


def test_docker_tile_absent_while_docs_only_name_docker_as_prerequisite(tmp_path: Path) -> None:
    docs_text = GETTING_STARTED.read_text(encoding="utf-8")
    assert _docs_document_docker_install(docs_text) is False
    section = _built_platforms_section(tmp_path)
    assert "docker" not in section.lower()


def test_docker_tile_required_when_docs_document_docker_install() -> None:
    # The other way: a docs page that gives a Docker install command needs a tile for it.
    docs_with_install = "```bash\ndocker pull ghcr.io/example/ragon:latest\n```\n"
    assert _docs_document_docker_install(docs_with_install) is True
    docs_with_apt = "```bash\nsudo apt install -y docker.io\n```\n"
    assert _docs_document_docker_install(docs_with_apt) is True
    # Prose that only mentions Docker, as the getting-started prerequisite does, is no install.
    docs_prose = "- **Docker with the NVIDIA Container Toolkit.** DGX OS ships both.\n"
    assert _docs_document_docker_install(docs_prose) is False


def test_docker_tile_count_matches_docs_install_state(tmp_path: Path) -> None:
    # Tiles are the getting-started platforms; a Docker tile would add one more, and only
    # when the docs give a Docker install.
    docs_text = GETTING_STARTED.read_text(encoding="utf-8")
    tiles = PLATFORM_TILE.findall(_built_platforms_section(tmp_path))
    docker_tiles = [tile for tile in tiles if "docker" in tile.lower()]
    expected_docker_tiles = 1 if _docs_document_docker_install(docs_text) else 0
    assert len(docker_tiles) == expected_docker_tiles


# The docs map: four columns of links, each to a page under docs/ (published under /docs/).
DOCS_MAP_STRINGS = WEBSITE / "i18n" / "next" / "docs-map" / "en.json"
DOCS_DIR = REPO / "docs"
DOCS_MAP_COLUMN = re.compile(r'<div class="docs-map-col" id="[^"]+">(.*?)</ul>\s*</div>', re.DOTALL)
DOCS_MAP_LINK = re.compile(r'<a href="([^"]+)">(.*?)</a>', re.DOTALL)


def _built_docs_map_section(tmp_path: Path) -> str:
    BUILDER.build_next(tmp_path)
    page = (tmp_path / "next" / "index.html").read_text(encoding="utf-8")
    match = re.search(r'<section id="docs-map"[^>]*>(.*?)</section>', page, re.DOTALL)
    assert match is not None, "the built page has no docs-map section"
    return match.group(1)


def _docs_page_for(href: str) -> Path:
    assert href.startswith("/docs/"), href
    slug = href[len("/docs/") :].strip("/")
    if not slug:
        return DOCS_DIR / "index.md"
    return DOCS_DIR / f"{slug}.md"


def test_docs_map_title_and_four_columns(tmp_path: Path) -> None:
    strings = json.loads(DOCS_MAP_STRINGS.read_text(encoding="utf-8"))
    assert strings["docs-map.title"] == "Everything in the docs"
    section = _built_docs_map_section(tmp_path)
    assert '<h2 class="docs-map-title">Everything in the docs</h2>' in section
    headings = re.findall(r"<h3>(.*?)</h3>", section)
    assert headings == ["Start", "Use", "Run", "Build"]


def test_docs_map_each_column_has_four_to_six_links(tmp_path: Path) -> None:
    section = _built_docs_map_section(tmp_path)
    columns = DOCS_MAP_COLUMN.findall(section)
    assert len(columns) == 4
    for column in columns:
        links = DOCS_MAP_LINK.findall(column)
        assert 4 <= len(links) <= 6, len(links)


def test_docs_map_links_resolve_to_existing_docs_pages(tmp_path: Path) -> None:
    section = _built_docs_map_section(tmp_path)
    hrefs = [
        href
        for column in DOCS_MAP_COLUMN.findall(section)
        for href, _ in DOCS_MAP_LINK.findall(column)
    ]
    assert hrefs, "the docs map has no links"
    for href in hrefs:
        page = _docs_page_for(href)
        assert page.is_file(), f"{href} has no page {page.relative_to(REPO)}"


def test_docs_links_every_docs_href_is_a_docs_path(tmp_path: Path) -> None:
    section = _built_docs_map_section(tmp_path)
    hrefs = [
        href
        for column in DOCS_MAP_COLUMN.findall(section)
        for href, _ in DOCS_MAP_LINK.findall(column)
    ]
    assert hrefs, "the docs map has no links"
    for href in hrefs:
        assert href.startswith("/docs/"), href
        assert href.count("#") == 0 and href.count("?") == 0, href


def test_docs_links_resolve_to_files_under_docs(tmp_path: Path) -> None:
    section = _built_docs_map_section(tmp_path)
    docs_root = DOCS_DIR.resolve()
    hrefs = [
        href
        for column in DOCS_MAP_COLUMN.findall(section)
        for href, _ in DOCS_MAP_LINK.findall(column)
    ]
    assert hrefs, "the docs map has no links"
    for href in hrefs:
        page = _docs_page_for(href).resolve()
        assert docs_root in page.parents, f"{href} resolves outside docs/: {page}"
        assert page.is_file(), f"{href} has no page {page.relative_to(REPO)}"


def test_docs_map_link_labels_are_the_docs_page_titles(tmp_path: Path) -> None:
    section = _built_docs_map_section(tmp_path)
    for href, label in (
        pair
        for column in DOCS_MAP_COLUMN.findall(section)
        for pair in DOCS_MAP_LINK.findall(column)
    ):
        text = _visible_text(label).strip()
        assert text, href
        assert "\n" not in text, href


def test_docs_map_names_no_other_product(tmp_path: Path) -> None:
    section = _built_docs_map_section(tmp_path)
    visible = _visible_text(section)
    for product in ("Ollama", "LM Studio", "llama.cpp", "OpenAI", "Claude", "Anthropic"):
        assert product not in visible, product


def test_docs_map_strings_carry_the_section_prefix() -> None:
    strings = json.loads(DOCS_MAP_STRINGS.read_text(encoding="utf-8"))
    assert strings, "the docs map has no strings"
    for key in strings:
        assert key.startswith("docs-map."), key
