"""Release feature guides stay in the site navigation and long enough to help a newcomer."""

from __future__ import annotations

import json
import re
import struct
from collections.abc import Iterator
from pathlib import Path
from typing import Final

import pytest
import yaml

REPO: Final[Path] = Path(__file__).resolve().parents[1]
PAGES: Final[tuple[str, ...]] = (
    "apps/desktop/automations.md",
    "apps/desktop/browser.md",
    "apps/desktop/desk.md",
    "apps/desktop/review.md",
    "compare/claude-code.md",
    "compare/codex.md",
    "compare/llama-cpp.md",
    "compare/lm-studio.md",
    "compare/ollama.md",
    "compare/overview.md",
    "extend/mcp-and-plugins.md",
    "extend/overview.md",
    "extend/subagents.md",
    "get-started/first-task.md",
    "get-started/quickstart.md",
    "get-started/updating.md",
    "get-started/will-it-run.md",
    "ide-jetbrains.md",
    "ide.md",
    "models/changing-models.md",
    "reference/privacy.md",
    "terminal/advisor.md",
    "terminal/commands.md",
    "terminal/configuration.md",
    "terminal/hooks.md",
    "terminal/permissions.md",
    "terminal/scripts.md",
    "terminal/shortcuts.md",
    "terminal/troubleshooting.md",
)
# Pages kept out of the site's navigation on purpose: maintainers' notes and the theme (mkdocs.yml excludes them),
# the translated release notes (releases/index.md links them) and one landing page for search engines.
OUTSIDE_NAV: Final[tuple[str, ...]] = ("dev/", "overrides/", "local-coding-agent.md")
RELEASE_NOTES: Final[re.Pattern[str]] = re.compile(r"releases/\d[\d.]*/")
# A page about a feature that is off by default names its switch, and the app reads that switch.
SWITCHES: Final[tuple[tuple[str, str, str], ...]] = (
    ("apps/desktop/automations.md", "scheduled_view", "desktop/ui/src/automations.ts"),
    ("apps/desktop/desk.md", "desk_work", "desktop/ui/src/desk-approvals.ts"),
    ("ide.md", "ide_native_diffs", "ide/vscode/src/diff.ts"),
)
# A page about a window or a screen shows it. `desktop/electron/e2e/docs-pictures.e2e.ts` takes the pictures from
# the packaged app, and those of the web page from the `ragon web` of the same build.
PICTURES: Final[tuple[str, ...]] = (
    "apps/admin.md",
    "apps/ask.md",
    "apps/desktop/automations.md",
    "apps/desktop/browser.md",
    "apps/desktop/desk.md",
    "apps/desktop/install.md",
    "apps/desktop/review.md",
    "apps/desktop/use.md",
    "apps/web.md",
    "get-started/first-task.md",
)
# The editors' pictures are taken by hand from VS Code and IntelliJ IDEA with Ragon in them.
EDITOR_PICTURES: Final[tuple[tuple[str, str], ...]] = (
    ("ide.md", "vscode"),
    ("ide.md", "vscode-diff"),
    ("ide-jetbrains.md", "jetbrains"),
)


def _nav_pages(node: object) -> Iterator[str]:
    """Yield the page paths below MkDocs navigation groups."""
    if isinstance(node, str):
        yield node
    elif isinstance(node, list):
        for entry in node:
            yield from _nav_pages(entry)
    elif isinstance(node, dict):
        for entry in node.values():
            yield from _nav_pages(entry)


@pytest.fixture(scope="module")
def nav_pages() -> set[str]:
    """Read the actual MkDocs navigation once for the feature-page checks."""
    config = yaml.safe_load((REPO / "mkdocs.yml").read_text(encoding="utf-8"))
    return set(_nav_pages(config["nav"]))


@pytest.mark.parametrize("page", PAGES)
def test_page_is_listed_and_not_thin(page: str, nav_pages: set[str]) -> None:
    """A page is linked from the navigation and has 250 words or more."""
    assert page in nav_pages
    assert len((REPO / "docs" / page).read_text(encoding="utf-8").split()) >= 250


@pytest.mark.parametrize(("page", "switch", "source"), SWITCHES)
def test_page_about_a_switched_feature_says_so(page: str, switch: str, source: str) -> None:
    """The page says the feature is off by default and shows the switch the app reads."""
    text = (REPO / "docs" / page).read_text(encoding="utf-8")

    assert "switched off by default" in text
    assert f"[features]\n{switch} = true\n" in text.replace("    ", "")
    assert f"{switch} === true" in (REPO / source).read_text(encoding="utf-8")


def test_every_page_on_disk_is_in_the_navigation(nav_pages: set[str]) -> None:
    """A page cannot drop out of the navigation and stay unnoticed."""
    docs = REPO / "docs"
    pages = (path.relative_to(docs).as_posix() for path in docs.rglob("*.md"))
    missing = sorted(
        page
        for page in pages
        if page not in nav_pages
        and not page.startswith(OUTSIDE_NAV)
        and not RELEASE_NOTES.match(page)
    )

    assert missing == []


def assert_shows(page: str, link: str) -> None:
    """The page has the picture, described in words, at the size the file really has."""
    source = REPO / "docs" / page
    shown = re.search(
        rf"^!\[([^\]]+)\]\({re.escape(link)}\)"
        r'\{ width="(\d+)" height="(\d+)" loading="lazy" \}$',
        source.read_text(encoding="utf-8"),
        re.MULTILINE,
    )

    assert shown is not None
    assert len(shown[1].split()) >= 8
    head = (source.parent / link).read_bytes()[:24]
    assert head[:8] == b"\x89PNG\r\n\x1a\n"
    assert struct.unpack(">II", head[16:24]) == (int(shown[2]), int(shown[3]))


@pytest.mark.parametrize("page", PICTURES)
def test_desktop_page_shows_the_app(page: str) -> None:
    """The page has the picture of its view, and the app's own run takes that picture."""
    name = Path(page).stem
    assert_shows(page, "../" * page.count("/") + f"assets/desktop/{name}.png")
    source = REPO / "desktop" / "electron" / "e2e" / "docs-pictures.e2e.ts"
    assert f'save(page, "{name}")' in source.read_text(encoding="utf-8")


@pytest.mark.parametrize(("page", "name"), EDITOR_PICTURES)
def test_editor_page_shows_ragon_in_the_editor(page: str, name: str) -> None:
    """The page has the picture of Ragon in that editor."""
    assert_shows(page, f"assets/ide/{name}.png")


def test_jetbrains_page_names_what_the_plugin_reads_and_shows() -> None:
    """The page gives the switch the bridge reads, and only names of buttons the plugin has."""
    text = (REPO / "docs" / "ide-jetbrains.md").read_text(encoding="utf-8")
    bridge = (REPO / "ragon-rs" / "web" / "src" / "ide_bridge.rs").read_text(encoding="utf-8")
    core = REPO / "ide/jetbrains/core/src/main/resources/ai/dreamference/ragon/ide/i18n/en.json"
    labels = json.loads(core.read_text(encoding="utf-8"))

    assert "switched off by default" in text
    assert "[features]\njetbrains_plugin = true\n" in text
    assert 'get("features")?.get("jetbrains_plugin")?.as_bool()' in bridge
    for key in (
        "accept",
        "decline",
        "editorContext",
        "notInstalled",
        "openDiff",
        "restart",
        "reviewChanges",
        "send",
        "undoTurn",
    ):
        assert f"**{labels[key]}" in text, key
