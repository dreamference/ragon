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
# A run of a downloaded script: a path to it, or its bare name with a flag behind it.
PS1_RUN: Final[re.Pattern[str]] = re.compile(
    r"\.[\\/](?:install|fit)\.ps1\b|^(?:install|fit)\.ps1\s+-|-File\s+\S*\.ps1\b"
)
# The host's options end at -File: what follows the script's path goes to the script.
VALID_PS1_RUN: Final[re.Pattern[str]] = re.compile(
    r"^powershell -ExecutionPolicy Bypass -File \.\\(?P<script>install|fit)\.ps1(?P<flags>(?: -\w+(?: node)?)*)$"
)
# "Run `fit.ps1`" tells a reader to type a name that PowerShell does not find.
RUN_BY_NAME: Final[re.Pattern[str]] = re.compile(
    r"\b[Rr]un (?:`[^`\n]+` or )?`(?:install|fit)\.ps1`"
)
PS1_ENTRY_POINTS: Final[dict[str, list[str]]] = {
    "docs/dev/install-modes.md": ["install -Role node"],
    "docs/get-started/installation.md": ["install -Role node"],
    "docs/get-started/system-requirements.md": ["fit"],
    "docs/get-started/will-it-run.md": ["fit"],
    "docs/nodes/connect.md": ["install -Role node -UndoSsh"],
    "docs/nodes/windows.md": [
        "install -Role node",
        "fit",
        "install -Role node -HostSetup",
        "install -Role node -Uninstall",
        "install -Role node -UndoSsh",
    ],
}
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
    runs: dict[str, list[str]] = {}
    bare: list[str] = []
    raw_backticks: list[str] = []
    for path in pages:
        rel = path.relative_to(REPO).as_posix()
        if rel.startswith("docs/releases/"):  # the notes of past releases stay as published
            continue
        snippets, page_raw = _page_snippets(path)
        raw_backticks.extend(page_raw)
        bare.extend(
            f"{rel}: {line.strip()}"
            for line in path.read_text(encoding="utf-8").splitlines()
            if RUN_BY_NAME.search(line)
        )
        for lineno, text in snippets:
            # `irm <address>/install.ps1 -OutFile install.ps1` downloads and runs nothing.
            if text.startswith("irm ") or not PS1_RUN.search(text):
                continue
            if match := VALID_PS1_RUN.search(text):
                run = match["script"] + match["flags"]
                runs.setdefault(rel, []).append(run)
            else:
                bare.append(f"{rel}:{lineno}: {text}")

    assert bare == []
    assert runs == PS1_ENTRY_POINTS
    assert raw_backticks == []
    rendered = markdown.markdown(
        (REPO / "docs" / "get-started" / "will-it-run.md").read_text(encoding="utf-8"),
        extensions=["fenced_code", "tables"],
    )
    assert "<code>fit.sh</code>" in rendered and "<code>fit.ps1</code>" in rendered
    assert "`fit.sh`" not in rendered and "`fit.ps1`" not in rendered


def test_the_windows_commands_say_where_the_script_comes_from() -> None:
    """A new window has no `install.ps1` beside it unless the page says how to get one (#4882)."""
    release = "https://github.com/dreamference/ragon/releases/latest/download"
    fences = 0
    for name in ("nodes/windows.md", "get-started/installation.md"):
        page = (REPO / "docs" / name).read_text(encoding="utf-8")
        for block in re.findall(r"```powershell\n(.*?)```", page, re.DOTALL):
            lines = [line.strip() for line in block.splitlines()]
            runs = [
                (index, run[1])
                for index, line in enumerate(lines)
                if (run := re.search(r"-File \.\\(\w+\.ps1)", line))
            ]
            for index, script in runs:
                download = f"irm {release}/{script} -OutFile {script}"
                assert download in lines[:index], f"{name}: {lines[index]}"
            fences += len(runs)
    assert fences == 6

    requirements = (REPO / "docs" / "get-started" / "system-requirements.md").read_text(
        encoding="utf-8"
    )
    windows = next(line for line in requirements.splitlines() if line.startswith("- **Windows**"))
    assert f"`irm {release}/fit.ps1 -OutFile fit.ps1`" in windows
    connect = (REPO / "docs" / "nodes" / "connect.md").read_text(encoding="utf-8")
    row = next(line for line in connect.splitlines() if "-UndoSsh" in line)
    assert "in the folder that holds `install.ps1`" in row
    assert "(windows.md#ssh-for-pairing)" in row.rsplit("|", 2)[1]


def test_windows_client_first_launch_parses_in_powershell_51() -> None:
    page = (REPO / "docs" / "get-started" / "installation.md").read_text(encoding="utf-8")
    windows = page.split("{#install-windows}", 1)[1].split("{#install-coming}", 1)[0]
    launch = windows.split("2. Then run", 1)[1]
    # Windows PowerShell 5.1 has no pipeline-chain operators.
    assert "&&" not in launch and "||" not in launch
    assert re.search(r"```powershell\n[ \t]*(?:Set-Location|cd) [^\n]+\n[ \t]*ragon\n[ \t]*```", launch)


@pytest.mark.xfail(strict=True, reason="bug #5551: macOS release nodes lack the setup command")
def test_public_page_guide_matches_release_node_prerequisites() -> None:
    """The public-page setup commands are documented for Linux primary nodes."""
    page = (REPO / "docs/nodes/public-page.md").read_text(encoding="utf-8")
    prerequisites = page.split("## Before you start", 1)[1].split("## Turn it on", 1)[0]
    assert "**A node that runs Linux.**" in prerequisites
    assert "macOS comes later" in prerequisites
    assert "Linux or macOS" not in prerequisites
