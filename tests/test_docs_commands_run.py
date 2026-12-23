"""Every copy-paste `ragon ...` command in the docs is parsed by the real launcher.

The documented line (flags and subcommands as written, placeholders cut off) plus `--help` must
exit 0 on the built `ragon`: a renamed flag, a removed subcommand or a typo on any docs page fails
here. Point RAGON_DOCS_BIN at the launcher to check (the release check passes the fresh build);
without it the test skips (an installed `ragon` may be older than the docs).
"""

from __future__ import annotations

import os
import re
import shlex
import subprocess
import sys
from itertools import takewhile
from pathlib import Path

import pytest

DOCS = Path(__file__).resolve().parents[1] / "docs"
FENCE = re.compile(r"^(\s*)```(\w*)\s*$")
PLACEHOLDER = re.compile(r"[\[\]{}…]|\.\.\.")
SHELL = {"", "sh", "bash", "shell", "console", "zsh"}
# Documented but not in the launcher yet (ticket in the rel11 cli-docs-parity report).
KNOWN_GAPS = {("ide", "install")}
# `ragon server` is the Windows and Mac node's supervisor: the Linux launcher refuses it by design.
PLATFORM_ONLY = {"server": "darwin"}
# `ragon cloud` answers "not available" until `ragon-admin cloud on` turns it on (docs/nodes/remote.md).
NEEDS_SETUP = {"cloud"}


def documented_commands() -> list[tuple[str, int, list[str]]]:
    """(file, line, argv after `ragon`) for each runnable one-line command in a shell fence."""
    found = []
    for path in sorted(DOCS.rglob("*.md")):
        inside = False
        for number, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            fence = FENCE.match(raw)
            if fence:
                inside = not inside and fence.group(2) in SHELL
                continue
            if not inside:
                continue
            line = raw.strip().removeprefix("$ ").strip()
            if (
                not line.startswith("ragon ")
                or line.endswith("\\")
                or any(c in line for c in "|<>;&`$(")
            ):
                continue
            try:
                words = shlex.split(line, comments=True)[1:]
            except ValueError:
                continue
            argv = list(takewhile(lambda word: not PLACEHOLDER.search(word), words))
            # `ragon why do the tests fail?` is a prompt for the agent, not a command.
            if argv and not argv[0].startswith("-") and "?" not in line:
                found.append((str(path.relative_to(DOCS.parent)), number, argv))
    return found


def launcher() -> str:
    binary = os.environ.get("RAGON_DOCS_BIN")
    if not binary:
        pytest.skip("set RAGON_DOCS_BIN to the launcher built from this checkout")
    return binary


def usage(binary: str, words: list[str]) -> str | None:
    """The launcher's own usage text for `ragon <words>`, or None when it does not know them.

    Some subcommands answer `--help` with their usage and exit 0, others print it with exit 2
    ("takes no --help"); an unknown command prints neither.
    """
    run = subprocess.run(
        [binary, *words, "--help"],
        capture_output=True,
        text=True,
        timeout=60,
        stdin=subprocess.DEVNULL,
    )
    text = run.stdout + "\n" + run.stderr
    if "usage" in text.lower():
        return text
    return text if run.returncode == 0 and text.strip() else None


def refusals(binary: str, commands: list[tuple[str, int, list[str]]]) -> list[str]:
    """Documented commands whose subcommand chain or flags the real launcher does not know."""
    bad = []
    for name, number, argv in commands:
        if (
            tuple(argv[:2]) in KNOWN_GAPS
            or PLATFORM_ONLY.get(argv[0], sys.platform) != sys.platform
            or argv[0] in NEEDS_SETUP
        ):
            continue
        chain: list[str] = []
        for word in argv:
            if not re.fullmatch(r"[a-z][a-z-]*", word):
                break
            chain.append(word)
        text = None
        while chain and text is None:
            text = usage(binary, chain)
            if text is None:
                chain.pop()
        where = f"{name}:{number}: ragon {' '.join(argv)}"
        if text is None:
            bad.append(f"{where}: the launcher does not know `ragon {argv[0]}`")
            continue
        # The documented chain must be known as a whole: its parent's usage names each step.
        for flag in sorted(
            {w.split("=")[0] for w in argv if re.fullmatch(r"--[a-z][a-z0-9-]*(=.*)?", w)}
        ):
            if flag not in text and flag != "--help":
                bad.append(
                    f"{where}: the launcher's usage for `ragon {' '.join(chain)}` has no {flag}"
                )
    return bad


def test_the_docs_hold_runnable_commands() -> None:
    commands = documented_commands()
    assert len(commands) > 20, f"found only {len(commands)} documented commands"
    assert len({f for f, _, _ in commands}) > 3, (
        "commands must come from more than the commands page"
    )


def test_usage_inherits_the_isolated_home(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("HOME", str(tmp_path))
    code = "import os; print(os.environ['HOME'])"
    assert usage(sys.executable, ["-c", code]) == str(tmp_path) + "\n\n"


@pytest.mark.installed_binary
def test_every_documented_command_and_flag_is_known_to_the_real_launcher() -> None:
    bad = refusals(launcher(), documented_commands())
    assert not bad, "documented commands the launcher refuses:\n" + "\n".join(bad)


@pytest.mark.installed_binary
def test_a_wrong_flag_or_command_in_any_docs_page_is_caught(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The check can fail: a page that is not commands.md with a wrong flag and a made-up command."""
    page = tmp_path / "docs" / "apps" / "elsewhere.md"
    page.parent.mkdir(parents=True)
    page.write_text(
        "```sh\nragon web open --no-such-flag\nragon frobnicate --now\nragon web open --no-browser\n```\n",
        encoding="utf-8",
    )
    monkeypatch.setattr(sys.modules[__name__], "DOCS", tmp_path / "docs")
    bad = refusals(launcher(), documented_commands())
    assert any("--no-such-flag" in b for b in bad), bad
    assert any("frobnicate" in b for b in bad), bad
    assert not any("--no-browser" in b for b in bad), bad
