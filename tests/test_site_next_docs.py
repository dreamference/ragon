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
GETTING_STARTED = REPO / "docs" / "getting-started.md"
ADMIN_DOCS = REPO / "docs" / "admin.md"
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
    for name in ("GB10", "Linux", "Mac", "Windows 11"):
        assert name in getting_started, name
    tiles = PLATFORM_TILE.findall(_built_platforms_section(tmp_path))
    assert len(tiles) == 4
    strings = json.loads(PLATFORM_STRINGS.read_text(encoding="utf-8"))
    labels = [strings[key] for key in strings if key.startswith("platforms.tile_")]
    assert labels == [
        "NVIDIA GB10 node",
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
    # The quickest-install block of the docs is the GB10 tile, verbatim.
    assert commands[0] == (
        "curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh\n"
        "bash install.sh"
    )


def test_platform_tiles_strings_carry_the_section_prefix() -> None:
    strings = json.loads(PLATFORM_STRINGS.read_text(encoding="utf-8"))
    assert strings, "the platforms section has no strings"
    for key in strings:
        assert key.startswith("platforms."), key
