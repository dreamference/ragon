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


def _names(text: str, token: str) -> bool:
    """Whether `token` stands in `text` as a whole word, not inside a longer one."""
    return re.search(rf"(?<![\w-]){re.escape(token)}(?![\w-])", text) is not None


def _answering_usage(binary: str, words: list[str]) -> tuple[list[str], str, list[str]] | None:
    """(the longest known prefix, its usage text, the words stripped after it), or None."""
    chain = list(words)
    while chain:
        text = usage(binary, chain)
        if text is not None:
            return chain, text, words[len(chain) :]
        chain.pop()
    return None


def _alternatives(text: str, family: str) -> dict[str, str]:
    """The usage text split into its alternatives, keyed by the word each one starts with.

    A family usage ("ragon web start [--lan] | stop | open [--no-browser | --print-url]") lists
    every subcommand on one line, separated by `|` outside brackets, or on its own line.
    """
    parts: list[str] = []
    for line in text.splitlines():
        depth, current = 0, ""
        for ch in line:
            depth += ch in "[<"
            depth -= ch in "]>"
            if ch == "|" and depth <= 0:
                parts.append(current)
                current = ""
            else:
                current += ch
        parts.append(current)
    found: dict[str, str] = {}
    for part in parts:
        part = re.sub(
            rf"^\W*(usage:)?\s*(ragon\s+)?({re.escape(family)}\s+)?", "", part, flags=re.I
        )
        word = re.match(r"[a-z][a-z-]*", part)
        if word and word.group(0) not in found:
            found[word.group(0)] = part
    return found


def _usage_gaps(chain: list[str], text: str, stripped: list[str], argv: list[str]) -> list[str]:
    """What the answering usage does not name: each stripped word, subcommand and documented flag."""
    shown = f"ragon {' '.join(chain)}"
    gaps = [f"the usage for `{shown}` does not name `{w}`" for w in stripped if not _names(text, w)]
    scope = text
    if len(chain) > 1:
        # A launcher answers an unknown subcommand, or a refused flag, with its family usage:
        # the subcommand must head one alternative and the flags must stand in that alternative.
        alternatives = _alternatives(text, chain[0])
        if chain[1] in alternatives:
            scope = alternatives[chain[1]]
        elif len(alternatives) > 1:
            gaps.append(f"the usage for `ragon {chain[0]}` has no `{chain[1]}` command")
            return gaps
    flags = {w.split("=")[0] for w in argv if re.fullmatch(r"--[a-z][a-z0-9-]*(=.*)?", w)}
    gaps += [
        f"the launcher's usage for `{shown}` has no {f}"
        for f in sorted(flags)
        if f != "--help" and not _names(scope, f)
    ]
    return gaps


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
        found = _answering_usage(binary, chain)
        where = f"{name}:{number}: ragon {' '.join(argv)}"
        if found is None:
            bad.append(f"{where}: the launcher does not know `ragon {argv[0]}`")
            continue
        bad += [f"{where}: {why}" for why in _usage_gaps(*found, argv)]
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
        "```sh\nragon web open --no-such-flag\nragon frobnicate --now\nragon web open --no-browser\n"
        "ragon web nonexistent\nragon web open --port 1\n```\n",
        encoding="utf-8",
    )
    monkeypatch.setattr(sys.modules[__name__], "DOCS", tmp_path / "docs")
    bad = refusals(launcher(), documented_commands())
    assert any("--no-such-flag" in b for b in bad), bad
    assert any("frobnicate" in b for b in bad), bad
    assert any("nonexistent" in b for b in bad), bad
    assert any("web open" in b and "--port" in b for b in bad), bad
    assert not any("--no-browser" in b for b in bad), bad


def test_parent_usage_alone_does_not_accept_an_unknown_nested_command_or_flag(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A launcher answering with the family usage (as `ragon web` does, exit 2) refuses what it omits."""
    family = (
        "`ragon web nope` takes no `--help`\n"
        "Usage: ragon web start [--lan] [--port N] | stop | open [--no-browser | --print-url] | pair"
    )
    monkeypatch.setattr(
        sys.modules[__name__], "usage", lambda binary, words: family if words[0] == "web" else None
    )
    commands = [
        ("a.md", 1, ["web", "open", "--no-browser"]),
        ("a.md", 2, ["web", "nonexistent", "--port", "1"]),
        ("a.md", 3, ["web", "open", "--port", "1"]),
        ("a.md", 4, ["web", "start", "--port", "1"]),
    ]
    bad = refusals("ragon", commands)
    assert len(bad) == 2, bad
    assert "a.md:2" in bad[0] and "nonexistent" in bad[0]
    assert "a.md:3" in bad[1] and "--port" in bad[1]
