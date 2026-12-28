"""The first-steps pages are in the site navigation and long enough to help a newcomer."""

from __future__ import annotations

import re
from pathlib import Path
from typing import Final

import markdown
import pytest

REPO: Final[Path] = Path(__file__).resolve().parents[1]
PAGES: Final[tuple[str, ...]] = (
    "get-started/quickstart.md",
    "get-started/first-task.md",
    "get-started/will-it-run.md",
)
DOWNLOADED_PS1: Final[re.Pattern[str]] = re.compile(r"(?:^|\s)\.[\\/]\S+\.ps1(?:\s|$)")
VALID_PS1_RUN: Final[re.Pattern[str]] = re.compile(
    r"^powershell(?:\.exe)?\b(?=.*-ExecutionPolicy\s+Bypass\b)(?=.*-File\s+\.[\\/]\S+\.ps1(?:\s|$))",
    re.IGNORECASE,
)
RAW_HTML_BACKTICK: Final[re.Pattern[str]] = re.compile(
    r"<(?:p|div|span|li|td|th)\b[^>]*>[^<]*`[^`\n]+`"
)


@pytest.mark.parametrize("page", PAGES)
def test_first_steps_page_is_listed_and_not_thin(page: str) -> None:
    """A first-steps page is linked from the navigation and has 250 words or more."""
    nav = (REPO / "mkdocs.yml").read_text(encoding="utf-8")

    assert f": {page}\n" in nav
    assert len((REPO / "docs" / page).read_text(encoding="utf-8").split()) >= 250


def _page(name: str) -> str:
    return " ".join((REPO / "docs" / "get-started" / name).read_text(encoding="utf-8").split())


def test_the_linux_client_steps_name_the_programs_a_fresh_ubuntu_lacks() -> None:
    """Ubuntu Desktop comes without curl and git, Ubuntu Server without bubblewrap (the walk of #933)."""
    page = _page("installation.md")
    section = page.split("{#install-linux}")[1].split("{#install-macos}")[0]

    before, after = section.split("install.sh | bash", 1)
    assert "sudo apt install curl git bubblewrap ripgrep" in before
    assert "is not on your PATH" in (REPO / "install.sh").read_text(encoding="utf-8")
    assert "`~/.local/bin` is not on your `PATH`" in after.split("cd ~/project && ragon")[0]


def test_the_first_steps_say_when_ragon_asks_about_a_node_and_when_to_sign_in() -> None:
    """A new client uses the node it finds without a question, and signs in only where accounts exist."""
    node = (REPO / "ragon-rs" / "src" / "node.rs").read_text(encoding="utf-8")
    assert "one node is used and remembered" in node, (
        "the choice of a node changed: read the pages again"
    )

    installation = _page("installation.md")
    assert "asks before it uses a node it has not used before" not in installation
    assert "it asks before it leaves a node it remembers" in installation
    assert "the desktop app, and finds your node" not in installation, (
        "`ragon` looks for the node, not the installer"
    )
    quickstart = _page("quickstart.md")
    assert "On a client, you sign in if the node has accounts" in quickstart
    assert "a client has no `ragon-admin`" in quickstart


@pytest.mark.parametrize("page", ["will-it-run", "system-requirements"])
def test_the_memory_pages_offer_a_mac_by_hand_only_where_the_installer_does(page: str) -> None:
    """The by-hand range is the installer's, not "anything below 48 GB" (#2815)."""
    installer = (REPO / "install.sh").read_text(encoding="utf-8")
    low, high = (
        re.search(rf"^{name}=(\d+)", installer, re.MULTILINE).group(1)
        for name in ("MAC_BY_HAND_MIN_GB", "MAC_TIGHT_GB")
    )
    text = (REPO / "docs" / "get-started" / f"{page}.md").read_text(encoding="utf-8")
    assert f"From {low} GB to below {high} GB" in text
    assert "from 16 GB up" not in text
    assert f"below {high} GB says that the fit check counts" not in text


def test_the_requirements_page_names_the_mac_that_is_a_node_below_64_gb() -> None:
    """The fit check calls a 48 GB Mac an entry node (#3012)."""
    text = (REPO / "docs" / "get-started" / "system-requirements.md").read_text(encoding="utf-8")
    assert "below 64 GB on every platform, except a 48 GB Mac with an M3 or later chip" in text


def _page_snippets(path: Path) -> tuple[list[tuple[int, str]], list[str]]:
    rel = path.relative_to(REPO).as_posix()
    snippets: list[tuple[int, str]] = []
    raw_backticks: list[str] = []
    in_fence = False
    for lineno, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if line.lstrip().startswith("```"):
            in_fence = not in_fence
            continue
        if in_fence:
            stripped = line.strip()
            if stripped and not stripped.startswith("#"):
                snippets.append((lineno, stripped.lstrip("$> ").strip()))
            continue
        if RAW_HTML_BACKTICK.search(line):
            raw_backticks.append(f"{rel}:{lineno}: {line.strip()}")
        snippets.extend((lineno, m.group(1).strip()) for m in re.finditer(r"`([^`\n]+)`", line))
    return snippets, raw_backticks


def test_downloaded_powershell_scripts_name_the_policy() -> None:
    """Every documented run of a downloaded .ps1 bypasses Restricted, with no raw HTML backticks (#4882)."""
    pages = [REPO / "README.md", *sorted((REPO / "docs").rglob("*.md"))]
    checked = 0
    bare: list[str] = []
    raw_backticks: list[str] = []
    for path in pages:
        rel = path.relative_to(REPO).as_posix()
        snippets, page_raw = _page_snippets(path)
        raw_backticks.extend(page_raw)
        ps1_runs = [(lineno, text) for lineno, text in snippets if DOWNLOADED_PS1.search(text)]
        checked += len(ps1_runs)
        bare.extend(
            f"{rel}:{lineno}: {text}" for lineno, text in ps1_runs if not VALID_PS1_RUN.search(text)
        )

    assert checked >= 7
    assert bare == []
    assert raw_backticks == []
    rendered = markdown.markdown(
        (REPO / "docs" / "get-started" / "will-it-run.md").read_text(encoding="utf-8"),
        extensions=["fenced_code", "tables"],
    )
    assert "<code>fit.sh</code>" in rendered and "<code>fit.ps1</code>" in rendered
    assert "`fit.sh`" not in rendered and "`fit.ps1`" not in rendered
