"""Every copy-paste `ragon ...` command in the docs is parsed by the real launcher.

The documented line (flags and subcommands as written, placeholders cut off) plus `--help` must
exit 0 on the built `ragon`: a renamed flag, a removed subcommand or a typo on any docs page fails
here. Point RAGON_LAUNCHER_UNDER_TEST at the launcher to check (the release check passes the fresh build);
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
    binary = os.environ.get("RAGON_LAUNCHER_UNDER_TEST")
    if not binary:
        pytest.skip("set RAGON_LAUNCHER_UNDER_TEST to the launcher built from this checkout")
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
        env={k: v for k, v in os.environ.items() if k != "RAGON_LAUNCHER_UNDER_TEST"},
    )
    text = run.stdout + "\n" + run.stderr
    if "usage" in text.lower():
        return text
    return text if run.returncode == 0 and text.strip() else None


def _names(text: str, token: str) -> bool:
    """Whether `token` stands in `text` as a whole word, not inside a longer one."""
    return re.search(rf"(?<![\w-]){re.escape(token)}(?![\w-])", text) is not None


def _synopsis(text: str) -> str:
    """The usage lines only: from the first `usage:` line, with its indented or `ragon` continuations.

    A diagnostic that precedes it ("`ragon web open` takes no `--help`") or prose that follows it
    is not a synopsis and must not be read as an alternative.
    """
    lines: list[str] = []
    for line in text.splitlines():
        if not lines:
            if re.match(r"\s*usage:", line, flags=re.I):
                lines.append(line)
        elif line[:1].isspace() or line.lstrip().startswith("ragon "):
            lines.append(line)
        else:
            break
    return "\n".join(lines)


def _listed(text: str) -> set[str]:
    """The subcommand names a clap-style `Commands:` section lists (after a blank line)."""
    names: set[str] = set()
    inside = False
    for line in text.splitlines():
        if re.match(r"commands:\s*$", line.strip(), flags=re.I) and not line[:1].isspace():
            inside = True
        elif inside and line[:1].isspace() and line.strip():
            if match := re.match(r"\s+([a-z][a-z0-9-]*)(?:\s|,|$)", line):
                names.add(match.group(1))
        elif inside and not line.strip():
            continue
        else:
            inside = False
    names.discard("help")
    return names


def _option_lines(text: str, word: str = "") -> str:
    """The indented flag lines of a help's `Options:` sections (`<word> options:` when `word` is given).

    Clap and the hand-written usages list a command's flags after the synopsis and a blank line.
    """
    header = re.compile(rf"{re.escape(word + ' ') if word else ''}options:", flags=re.I)
    lines: list[str] = []
    inside = False
    for line in text.splitlines():
        if not line[:1].isspace() and line.strip():
            inside = header.fullmatch(line.strip()) is not None
        elif inside and line.lstrip().startswith("-"):
            lines.append(line)
    return "\n".join(lines)


def _takes_args(synopsis: str) -> bool:
    """Whether the synopsis has a placeholder positional (`<COMMAND>`, `[TARGET]`, `[OPTIONS]`)."""
    return re.search(r"<[A-Za-z_.|-]+>|\[[A-Z_.]{2,}\]|\b[A-Z]{3,}\b", synopsis) is not None


def _alternatives(synopsis: str, prefix: list[str]) -> dict[str, str]:
    """The synopsis split into its alternatives, keyed by the word each starts with, prefix cut.

    A family usage ("ragon web start [--lan] | stop | open [--no-browser | --print-url]") lists
    every subcommand on one line, separated by `|` outside brackets, or on its own line.
    """
    parts: list[str] = []
    for line in synopsis.splitlines():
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
        part = re.sub(r"^[^\w\[]*(usage:)?\s*(ragon(-docs)?\s+)?", "", part.strip(), flags=re.I)
        for word in prefix:
            part = re.sub(rf"^{re.escape(word)}(?![\w-])\s*", "", part)
        # `[list [--json]]`: an optional subcommand, brackets cut as a pair.
        opened = len(part) - len(part.lstrip("["))
        if opened and part.endswith("]" * opened):
            part = part[opened:-opened]
        key = re.match(r"[a-z][a-z-]*", part)
        if key and key.group(0) not in found:
            found[key.group(0)] = part
    return found


def _extra_gaps(tail: str, words: list[str]) -> list[str]:
    """Words after the subcommand against the alternative's positional tokens (optional groups cut)."""
    while (cut := re.sub(r"\[[^\[\]]*\]", " ", tail)) != tail:
        tail = cut
    tokens = tail.split()
    gaps = []
    for index, word in enumerate(words):
        token = tokens[index] if index < len(tokens) else None
        if token is None:
            gaps.append(f"takes no `{word}`")
        elif token.startswith("<"):
            choices = token.strip("<>.").split("|")
            if len(choices) > 1 and word not in choices:
                gaps.append(f"takes no `{word}` ({token})")
        elif token != word:
            gaps.append(f"takes no `{word}` (expected `{token}`)")
    return gaps


def _tail(alternative: str) -> str:
    return re.sub(r"^[a-z][a-z-]*\s*", "", alternative)


def _usage_gaps(binary: str, path: list[str], argv: list[str]) -> list[str]:
    """What the launcher's usage does not name: the full command path, then each documented flag."""
    gaps: list[str] = []
    text = usage(binary, path[:1]) or ""
    scope = syn = _synopsis(text)
    listed, depth = _listed(text), 1
    # The flags of the command whose help `text` is; a parent's repeated help lends only `<word> options:`.
    options = _option_lines(text)
    while depth < len(path):
        alternatives = _alternatives(syn, path[:depth])
        word = path[depth]
        shown = f"ragon {' '.join(path[:depth])}"
        if word in alternatives or word in listed:
            scope = alternatives.get(word, "")
            text = usage(binary, path[: depth + 1]) or ""
            deeper = _synopsis(text)
            if deeper and deeper != syn:
                syn, depth, listed = deeper, depth + 1, _listed(text)
                scope = syn
                options = _option_lines(text)
                continue
            options = _option_lines(text, word)
            if word in alternatives:
                gaps += [
                    f"the usage for `{shown} {word}` {g}"
                    for g in _extra_gaps(_tail(scope), path[depth + 1 :])
                ]
            break
        if len(alternatives) + len(listed) > 1:
            return [f"the usage for `{shown}` has no `{word}` command"]
        if _takes_args(syn):
            # A placeholder positional (`[TARGET]`, `<COMMAND>`): the word is its argument.
            break
        scope = next(iter(alternatives.values()), syn)
        tail = (
            _tail(scope)
            if alternatives
            else re.sub(r"^\s*usage:\s*(ragon(-docs)?\s+)?", "", scope, flags=re.I)
        )
        for w in path[:depth]:
            tail = re.sub(rf"^{re.escape(w)}(?![\w-])\s*", "", tail)
        gaps += [f"the usage for `{shown}` {g}" for g in _extra_gaps(tail, path[depth:])]
        break
    flags = {w.split("=")[0] for w in argv if re.fullmatch(r"--[a-z][a-z0-9-]*(=.*)?", w)}
    shown = f"ragon {' '.join(path)}"
    gaps += [
        f"the launcher's usage for `{shown}` has no {f}"
        for f in sorted(flags)
        if f != "--help" and not _names(f"{scope}\n{options}", f)
    ]
    return gaps


def refusals(binary: str, commands: list[tuple[str, int, list[str]]]) -> list[str]:
    """Documented commands whose subcommand path or flags the real launcher does not know."""
    bad = []
    for name, number, argv in commands:
        if (
            tuple(argv[:2]) in KNOWN_GAPS
            or PLATFORM_ONLY.get(argv[0], sys.platform) != sys.platform
            or argv[0] in NEEDS_SETUP
        ):
            continue
        path: list[str] = []
        for word in argv:
            if not re.fullmatch(r"[a-z][a-z-]*", word):
                break
            path.append(word)
        where = f"{name}:{number}: ragon {' '.join(argv)}"
        if usage(binary, path[:1]) is None:
            bad.append(f"{where}: the launcher does not know `ragon {argv[0]}`")
            continue
        bad += [f"{where}: {why}" for why in _usage_gaps(binary, path, argv)]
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
        "ragon web nonexistent\nragon web open --port 1\nragon web owner-pairing nonexistent\n"
        "ragon web open nonexistent\n```\n",
        encoding="utf-8",
    )
    monkeypatch.setattr(sys.modules[__name__], "DOCS", tmp_path / "docs")
    bad = refusals(launcher(), documented_commands())
    assert any("--no-such-flag" in b for b in bad), bad
    assert any("frobnicate" in b for b in bad), bad
    assert any("nonexistent" in b for b in bad), bad
    assert any("web open" in b and "--port" in b for b in bad), bad
    assert any("owner-pairing" in b and "nonexistent" in b for b in bad), bad
    assert any("web open nonexistent" in b for b in bad), bad
    assert not any("--no-browser" in b for b in bad), bad


def test_usage_must_name_the_whole_command_path_and_only_the_synopsis_counts(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """As the launcher answers: a diagnostic before the synopsis, and a family usage for any unknown word."""
    family = (
        "Usage: ragon web start [--lan] [--port N] | stop | open [--no-browser | --print-url] | pair"
        " | owner-pairing <issue|register|remove> | ask [--port N] <question>"
    )
    pairing = (
        "Usage: ragon web owner-pairing issue <name> <device-cookie-file>\n"
        "       ragon web owner-pairing register <owner> <node-id> <https-url> <cookie> <ca> [id]\n"
        "       ragon web owner-pairing remove <owner>\n"
        "The 0600 cookie file contains a dedicated member credential."
    )

    def answer(binary: str, words: list[str]) -> str | None:
        if words[:2] == ["web", "owner-pairing"]:
            return pairing
        if words[:2] == ["web", "open"]:
            return "`ragon web open` takes no `--help`\n" + family
        if words[0] == "web":
            return "`ragon web` takes no `--help`\n" + family
        return None

    monkeypatch.setattr(sys.modules[__name__], "usage", answer)
    commands = [
        ("a.md", 1, ["web", "open", "--no-browser"]),
        ("a.md", 2, ["web", "nonexistent", "--port", "1"]),
        ("a.md", 3, ["web", "open", "--port", "1"]),
        ("a.md", 4, ["web", "start", "--port", "1"]),
        ("a.md", 5, ["web", "owner-pairing", "nonexistent"]),
        ("a.md", 6, ["web", "open", "nonexistent"]),
        ("a.md", 7, ["web", "owner-pairing", "issue"]),
        ("a.md", 8, ["web", "owner-pairing", "issue", "bob"]),
        ("a.md", 9, ["web", "ask", "hello"]),
    ]
    bad = refusals("ragon", commands)
    assert sorted(b.split(":")[1] for b in bad) == ["2", "3", "5", "6"], bad


def test_clap_style_usage_lists_and_placeholders_are_read(monkeypatch: pytest.MonkeyPatch) -> None:
    """Multi-section --help (Commands: after a blank line), bracketed optionals, positional args."""
    top = (
        "Usage: ragon delegate [OPTIONS] <COMMAND>\n\nCommands:\n  run-test  Run one test\n"
        "  watch  Wait\n  help  Print help\n\nOptions:\n  -h, --help  Print help\n"
    )
    node = "Usage: ragon node [list [--json]] | stop | status"
    docs = "Usage: ragon-docs <COMMAND>\n\nCommands:\n  reindex  Rebuild\n  search  Find\n"
    reindex = "Usage: ragon-docs reindex [OPTIONS] [TARGET]\n\nOptions:\n  --force  Redo\n"

    def answer(binary: str, words: list[str]) -> str | None:
        return {
            ("delegate",): top,
            ("node",): node,
            ("docs",): docs,
            ("docs", "reindex"): reindex,
        }.get(tuple(words))

    monkeypatch.setattr(sys.modules[__name__], "usage", answer)
    commands = [
        ("a.md", 1, ["delegate", "watch"]),
        ("a.md", 2, ["delegate", "nonexistent"]),
        ("a.md", 3, ["node", "list", "--json"]),
        ("a.md", 4, ["node", "status"]),
        ("a.md", 5, ["docs", "reindex", "contracts"]),
        ("a.md", 6, ["docs", "search"]),
        ("a.md", 7, ["docs", "nonexistent"]),
    ]
    bad = refusals("ragon", commands)
    assert sorted(b.split(":")[1] for b in bad) == ["2", "7"], bad
    assert refusals("ragon", [("a.md", 8, ["docs", "reindex", "--bogus"])]), "flag"


def test_flags_listed_under_a_commands_own_options_are_known(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Clap's `Options:` and a parent's `<word> options:` section name flags; other sections do not."""
    resume = "Usage: ragon resume [OPTIONS] [ID]\n\nOptions:\n      --last\n          Newest\n"
    delegate = (
        "Usage: ragon delegate <command> [options]\n\nCommands:\n  watch  Wait\n  classes  Show\n\n"
        "Watch options:\n  --kind <kind>   Condition\n\nOptions:\n  --parent  Of delegate\n"
    )

    def answer(binary: str, words: list[str]) -> str | None:
        return {"resume": resume, "delegate": delegate}.get(words[0])

    monkeypatch.setattr(sys.modules[__name__], "usage", answer)
    commands = [
        ("a.md", 1, ["resume", "--last"]),
        ("a.md", 2, ["resume", "--bogus"]),
        ("a.md", 3, ["delegate", "watch", "--kind", "timeout"]),
        ("a.md", 4, ["delegate", "watch", "--parent"]),
        ("a.md", 5, ["delegate", "classes", "--kind", "timeout"]),
    ]
    bad = refusals("ragon", commands)
    assert sorted(b.split(":")[1] for b in bad) == ["2", "4", "5"], bad


def test_the_release_step_keeps_the_docs_binary_variable_for_ragon_docs() -> None:
    step = (
        (DOCS.parent / ".github/workflows/release-build.yml")
        .read_text()
        .split("Check the documented commands against the built launcher", 1)[1]
        .split("- name:", 1)[0]
    )
    assert 'RAGON_LAUNCHER_UNDER_TEST="$launcher"' in step
    assert 'RAGON_DOCS_BIN="$(dirname "$launcher")/ragon-docs"' in step
