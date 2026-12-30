"""The first-steps pages are in the site navigation and long enough to help a newcomer."""

from __future__ import annotations

import re
from pathlib import Path
from typing import Final

import pytest

REPO: Final[Path] = Path(__file__).resolve().parents[1]
PAGES: Final[tuple[str, ...]] = (
    "get-started/quickstart.md",
    "get-started/first-task.md",
    "get-started/will-it-run.md",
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


def test_the_first_steps_say_when_ragon_asks_about_a_primary_and_when_to_sign_in() -> None:
    """A new client asks once about the primary it finds, and signs in only where accounts exist."""
    strings = (REPO / "ragon-rs" / "src" / "auth" / "strings.rs").read_text(encoding="utf-8")
    assert "FirstTrustAsk => [" in strings, "the first question changed: read the pages again"

    installation = _page("installation.md")
    assert "asks once whether to trust it, with its name and fingerprint" in installation
    assert "its primary decides which node serves you" in installation
    assert "`ragon login --primary <name or address>`" in installation
    assert "ragon node use" not in installation and "RAGON_NODE=" not in installation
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
    assert "below 64 GB on every platform, except a 48 GB Mac with an M2 or later chip" in text


@pytest.mark.xfail(strict=True, reason="bug #5690: use separate Windows PowerShell first-launch commands")
def test_windows_client_first_launch_parses_in_powershell_51() -> None:
    page = (REPO / "docs" / "get-started" / "installation.md").read_text(encoding="utf-8")
    windows = page.split("{#install-windows}", 1)[1].split("{#install-coming}", 1)[0]
    launch = windows.split("2. Then run", 1)[1]
    # Windows PowerShell 5.1 has no pipeline-chain operators.
    assert "&&" not in launch and "||" not in launch
    assert re.search(r"```powershell\n[ \t]*(?:Set-Location|cd) [^\n]+\n[ \t]*ragon\n[ \t]*```", launch)
