"""Every copy-paste `ragon ...` command in the docs and in README.md is parsed by the real launcher.

The launcher's help must describe the documented command path and flags. The release check sets
RAGON_LAUNCHER_UNDER_TEST to the fresh build; without it the launcher checks skip, or fail where a
workflow step sets RAGON_RELEASE_GATE=1.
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
import yaml

DOCS = Path(__file__).resolve().parents[1] / "docs"
README = DOCS.parent / "README.md"
FENCE = re.compile(r"^(\s*)```(\w*)\s*$")
PLACEHOLDER = re.compile(r"[\[\]{}…]|\.\.\.")
SHELL = {"", "sh", "bash", "shell", "console", "zsh"}
# Documented but not in the launcher yet (ticket in the rel11 cli-docs-parity report).
KNOWN_GAPS = {("ide", "install")}
# These work, but no usage text names them yet: `ragon login --help` lists only `status`.
NO_USAGE = "bug #1504"
UNLISTED = [
    ("login", "sessions"),
    ("login", "status"),
    ("login", "--reset-pin"),
    ("ide-bridge", "--features"),
]
# `ragon login` looks for a node before it prints its help: this address spares it the search.
NODE = {"DREAMFERENCE_VLLM_HOST": "http://127.0.0.1:9"}
# `ragon server` is the Windows and Mac node's supervisor: the Linux launcher refuses it by design.
PLATFORM_ONLY = {"server": "darwin"}
# `ragon cloud` answers "not available" until `ragon-admin cloud on` turns it on (docs/nodes/remote.md).
NEEDS_SETUP = {"cloud"}


def _shown_lines(path: Path):
    """(line number, text) of each line in a shell fence; of the README also each `code span`.

    The README names most of its commands in running text, not in a fence.
    """
    inside = shell = False
    for number, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        fence = FENCE.match(raw)
        if fence:
            inside, shell = not inside, not inside and fence.group(2) in SHELL
        elif shell:
            yield number, raw
        elif not inside and path == README:
            yield from ((number, span) for span in re.findall(r"`([^`]+)`", raw))


def documented_commands() -> list[tuple[str, int, list[str]]]:
    """(file, line, argv after `ragon`) for each runnable one-line command the pages show."""
    found = []
    for path in [README, *sorted(DOCS.rglob("*.md"))]:
        for number, raw in _shown_lines(path):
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
                found.append((os.path.relpath(path, DOCS.parent), number, argv))
    return found


def launcher() -> str:
    binary = os.environ.get("RAGON_LAUNCHER_UNDER_TEST")
    if not binary:
        missing = "set RAGON_LAUNCHER_UNDER_TEST to the launcher built from this checkout"
        # A gate step exists to run these checks: there a skip would read as a pass.
        (pytest.fail if os.environ.get("RAGON_RELEASE_GATE") == "1" else pytest.skip)(missing)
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
        env={k: v for k, v in os.environ.items() if k != "RAGON_LAUNCHER_UNDER_TEST"} | NODE,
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
        elif not line.strip():
            break
        elif re.match(r"\s*ragon(?:-docs)?\s", line):
            lines.append(line)
    return "\n".join(lines)


def _options(text: str, heading: str) -> str:
    """Return flag spellings from the specified help section, excluding descriptions."""
    flags: list[str] = []
    inside = False
    for line in text.splitlines():
        if line == heading:
            inside = True
        elif inside and line and not line[:1].isspace():
            break  # clap's long help puts blank lines between options; only the next heading ends them.
        elif inside:
            spelling = re.split(r"\s{2,}", line.strip(), maxsplit=1)[0]
            if spelling.startswith("-"):
                flags.append(spelling)
    return " ".join(flags)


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


def _takes_args(synopsis: str) -> bool:
    """Whether the synopsis has a placeholder positional (`<COMMAND>`, `[TARGET]`, `[OPTIONS]`)."""
    return re.search(r"<[A-Za-z_.|-]+>|\[[A-Z_.]{2,}\]|\b[A-Z]{3,}\b", synopsis) is not None


def _alternatives(synopsis: str, prefix: list[str]) -> dict[str, list[str]]:
    """The synopsis split into its alternatives, keyed by the word each starts with, prefix cut.

    A family usage ("ragon web start [--lan] | stop | open [--no-browser | --print-url]") lists
    every subcommand on one line, separated by `|` outside brackets, or on its own line. A word can
    start several ("telegram serve [--port <port>] | telegram setup").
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
    found: dict[str, list[str]] = {}
    for part in parts:
        part = re.sub(r"^[^\w\[]*(usage:)?\s*(ragon(-docs)?\s+)?", "", part.strip(), flags=re.I)
        for word in prefix:
            part = re.sub(rf"^{re.escape(word)}(?![\w-])\s*", "", part)
        # `[list [--json]]`: an optional subcommand, brackets cut as a pair.
        opened = len(part) - len(part.lstrip("["))
        if opened and part.endswith("]" * opened):
            part = part[opened:-opened]
        key = re.match(r"[a-z][a-z-]*", part)
        if key:  # `telegram serve | telegram setup`: every form of a word is kept.
            found.setdefault(key.group(0), []).append(part)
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
    syn = _synopsis(text)
    scope = f"{syn} {_options(text, 'Options:')}"
    listed, depth = _listed(text), 1
    while depth < len(path):
        alternatives = _alternatives(syn, path[:depth])
        word = path[depth]
        shown = f"ragon {' '.join(path[:depth])}"
        if word in alternatives or word in listed:
            named = alternatives.get(word, [])
            scope = " ".join(named)
            child_help = usage(binary, path[: depth + 1]) or ""
            deeper = _synopsis(child_help)
            if deeper and deeper != syn:
                text = child_help
                syn, depth, listed = deeper, depth + 1, _listed(text)
                scope = f"{syn} {_options(text, 'Options:')}"
                continue
            if named:
                rest = path[depth + 1 :]
                extra = [_extra_gaps(_tail(one), rest) for one in named]
                gaps += [f"the usage for `{shown} {word}` {g}" for g in min(extra, key=len)]
                # The flags are those of the alternatives the words fit, not of their neighbours.
                fits = [one for one, bad in zip(named, extra, strict=True) if not bad]
                scope = " ".join(fits or named)
            elif depth + 1 < len(path):
                return [f"the usage for `{shown} {word}` has no `{path[depth + 1]}` command"]
            scope += " " + _options(child_help or text, f"{word.capitalize()} options:")
            break
        # `[COMMAND]` beside a `Commands:` list: only the listed words, also when there is one.
        chosen = listed and re.search(r"[\[<]COMMAND[\]>]", syn)
        if chosen or len(alternatives) + len(listed) > 1:
            return [f"the usage for `{shown}` has no `{word}` command"]
        if _takes_args(syn):
            # A placeholder positional (`[TARGET]`, `<COMMAND>`): the word is its argument.
            break
        scope = next(iter(alternatives.values()), [syn])[0]
        tail = (
            _tail(scope)
            if alternatives
            else re.sub(r"^\s*usage:\s*(ragon(-docs)?\s+)?", "", scope, flags=re.I)
        )
        for w in path[:depth]:
            tail = re.sub(rf"^{re.escape(w)}(?![\w-])\s*", "", tail)
        gaps += [f"the usage for `{shown}` {g}" for g in _extra_gaps(tail, path[depth:])]
        break
    # What follows a bare `--` belongs to the command it hands over (`ragon mcp add x -- server --stdio`).
    own = takewhile(lambda word: word != "--", argv)
    flags = {w.split("=")[0] for w in own if re.fullmatch(r"--[a-z][a-z0-9-]*(=.*)?", w)}
    shown = f"ragon {' '.join(path)}"
    gaps += [
        f"the launcher's usage for `{shown}` has no {f}"
        for f in sorted(flags)
        if f != "--help" and not _names(scope, f)
    ]
    return gaps


def refusals(
    binary: str,
    commands: list[tuple[str, int, list[str]]],
    gaps: set[tuple[str, ...]] | None = None,
) -> list[str]:
    """Documented commands whose subcommand path or flags the real launcher does not know."""
    bad = []
    gaps = KNOWN_GAPS | set(UNLISTED) if gaps is None else gaps
    for name, number, argv in commands:
        if (
            tuple(argv[:2]) in gaps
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
        answer = usage(binary, path[:1])
        # An unknown word is a prompt to the launcher: it answers with its own top-level help.
        top_level = "ragon [OPTIONS] [PROMPT]" in (answer or "")
        if answer is None or (path and top_level and path[0] not in _listed(answer)):
            bad.append(f"{where}: the launcher does not know `ragon {argv[0]}`")
            continue
        bad += [f"{where}: {why}" for why in _usage_gaps(binary, path, argv)]
    return bad


def test_a_missing_launcher_fails_a_gate_step_instead_of_skipping(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setenv("RAGON_LAUNCHER_UNDER_TEST", "")
    monkeypatch.delenv("RAGON_RELEASE_GATE", raising=False)
    with pytest.raises(pytest.skip.Exception):
        launcher()
    monkeypatch.setenv("RAGON_RELEASE_GATE", "1")
    with pytest.raises(pytest.fail.Exception, match="RAGON_LAUNCHER_UNDER_TEST"):
        launcher()


def test_the_docs_hold_runnable_commands() -> None:
    commands = documented_commands()
    assert len(commands) > 20, f"found only {len(commands)} documented commands"
    assert len({f for f, _, _ in commands}) > 3, (
        "commands must come from more than the commands page"
    )
    readme = [argv for page, _, argv in commands if page == "README.md"]
    assert ["update"] in readme
    assert ["airgapped", "default", "on"] in readme


def test_usage_inherits_the_isolated_home(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("HOME", str(tmp_path))
    code = "import os; print(os.environ['HOME'])"
    assert usage(sys.executable, ["-c", code]) == str(tmp_path) + "\n\n"


@pytest.mark.installed_binary
def test_every_documented_command_and_flag_is_known_to_the_real_launcher() -> None:
    bad = refusals(launcher(), documented_commands())
    assert not bad, "documented commands the launcher refuses:\n" + "\n".join(bad)


@pytest.mark.installed_binary
@pytest.mark.xfail(strict=True, raises=AssertionError, reason=NO_USAGE)
@pytest.mark.parametrize("start", UNLISTED, ids=" ".join)
def test_the_usage_names_the_documented_command(start: tuple[str, str]) -> None:
    """When one passes, take it out of UNLISTED: the documented commands are then checked again."""
    shown = [c for c in documented_commands() if tuple(c[2][:2]) == start]
    if not shown:
        raise LookupError(f"no page shows `ragon {' '.join(start)}`")
    bad = refusals(launcher(), shown, gaps=set())
    assert not bad, bad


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


@pytest.mark.installed_binary
def test_a_wrong_flag_or_command_in_the_readme_is_caught(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The same for the README, in a fence and in running text."""
    copy = tmp_path / "README.md"
    copy.write_text(
        README.read_text(encoding="utf-8")
        + "\nRun `ragon frobnicate` or `ragon update --no-such-flag`.\n"
        "```bash\nragon web nonexistent\n```\n",
        encoding="utf-8",
    )
    monkeypatch.setattr(sys.modules[__name__], "README", copy)
    bad = refusals(launcher(), [c for c in documented_commands() if c[0].endswith("README.md")])
    assert len(bad) == 3, bad
    for wrong in ("frobnicate", "--no-such-flag", "nonexistent"):
        assert any(wrong in b for b in bad), bad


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


def test_every_form_of_a_word_and_every_long_help_option_is_read(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    family = "usage: ragon chat serve | telegram serve [--port <port>] | telegram setup"
    resume = "Usage: ragon resume [OPTIONS]\n\nOptions:\n  -c <v>\n          Set.\n\n      --last\n"

    def fake(_binary: str, words: list[str]) -> str:
        return resume if words[0] == "resume" else family

    monkeypatch.setitem(globals(), "usage", fake)
    for argv in (["chat", "telegram", "setup"], ["resume", "--last"]):
        assert refusals("ragon", [("page.md", 1, argv)]) == []
    for argv in (["chat", "telegram", "erase"], ["resume", "--first"]):
        assert len(refusals("ragon", [("page.md", 1, argv)])) == 1, argv


def test_clap_style_usage_lists_and_placeholders_are_read(monkeypatch: pytest.MonkeyPatch) -> None:
    """Multi-section --help (Commands: after a blank line), bracketed optionals, positional args."""
    top = (
        "Usage: ragon delegate [OPTIONS] <COMMAND>\n\nCommands:\n  run-test  Run one test\n"
        "  watch  Wait\n  help  Print help\n\nOptions:\n  -h, --help  Print help\n"
        "\nWatch options:\n  --target <target>  Wait for target\n"
    )
    node = "Usage: ragon node [list [--json]] | stop | status"
    docs = "Usage: ragon-docs <COMMAND>\n\nCommands:\n  reindex  Rebuild\n  search  Find\n"
    reindex = "Usage: ragon-docs reindex [OPTIONS] [TARGET]\n\nOptions:\n  --force  Redo\n"

    def answer(binary: str, words: list[str]) -> str | None:
        return {
            ("delegate",): top,
            ("delegate", "watch"): top,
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
        ("a.md", 8, ["docs", "reindex", "--force"]),
        ("a.md", 9, ["delegate", "watch", "--target", "example"]),
        ("a.md", 10, ["delegate", "watch", "nonexistent"]),
        ("a.md", 11, ["delegate", "watch", "--helpful"]),
    ]
    bad = refusals("ragon", commands)
    assert sorted(b.split(":")[1] for b in bad) == ["10", "11", "2", "7"], bad
    assert refusals("ragon", [("a.md", 8, ["docs", "reindex", "--bogus"])]), "flag"


def test_a_word_can_start_several_alternatives(monkeypatch: pytest.MonkeyPatch) -> None:
    """As `ragon chat telegram --help` answers: every messenger's commands, spelled out in one line."""
    chat = (
        "Usage: ragon chat start | stop | telegram serve [--port <port>] | telegram setup"
        " | telegram remove <id> | kakao setup"
    )
    monkeypatch.setattr(sys.modules[__name__], "usage", lambda _binary, _words: chat)
    commands = [
        ("a.md", 1, ["chat", "telegram", "setup"]),
        ("a.md", 2, ["chat", "telegram", "serve", "--port", "1"]),
        ("a.md", 3, ["chat", "telegram", "setup", "--port", "1"]),
        ("a.md", 4, ["chat", "telegram", "nonexistent"]),
        ("a.md", 5, ["chat", "kakao", "serve"]),
        ("a.md", 6, ["chat", "telegram", "remove", "7"]),
    ]
    assert [item.split(":")[1] for item in refusals("ragon", commands)] == ["3", "4", "5"]


def test_flags_after_a_bare_double_dash_belong_to_the_other_command(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    family = "Usage: ragon mcp <COMMAND>\n\nCommands:\n  add  Add a server\n"
    add = (
        "Usage: ragon mcp add [OPTIONS] <NAME>\n\nOptions:\n      --env <KEY=VALUE>  Environment\n"
    )
    monkeypatch.setattr(
        sys.modules[__name__], "usage", lambda _binary, words: add if words[1:] else family
    )
    argv = ["mcp", "add", "my-server", "--env", "A=b", "--", "my-command", "--stdio"]
    assert not refusals("ragon", [("a.md", 1, argv)])
    argv = ["mcp", "add", "my-server", "--stdio", "--", "my-command"]
    bad = refusals("ragon", [("a.md", 1, argv)])
    assert len(bad) == 1, bad
    assert "has no --stdio" in bad[0]


def test_remote_help_lists_commands_after_prose(monkeypatch: pytest.MonkeyPatch) -> None:
    help_text = (
        "Usage: ragon node remote join --code <code>\n"
        "Windows node on this LAN: ragon node remote code\n"
        "    ragon node remote place [<node> | --auto | --clear]"
    )

    def answer(_binary: str, words: list[str]) -> str:
        return "Usage: ragon node remote <COMMAND> | list" if words == ["node"] else help_text

    monkeypatch.setattr(sys.modules[__name__], "usage", answer)
    commands = [
        ("a.md", 1, ["node", "remote", "place", "--auto"]),
        ("a.md", 2, ["node", "remote", "place", "--clear"]),
        ("a.md", 3, ["node", "remote", "code"]),
    ]
    assert [item.split(":")[1] for item in refusals("ragon", commands)] == ["3"]


def test_options_separated_by_blank_lines_are_all_read() -> None:
    """Clap's long help puts a blank line between options; the section ends at the next heading."""
    text = (
        "Options:\n  -c <v>\n          Set.\n\n      --last\n          Newest.\n\nNotes:\n  --no\n"
    )
    assert _options(text, "Options:") == "-c <v> --last"


def test_the_release_step_keeps_the_docs_binary_variable_for_ragon_docs() -> None:
    workflow = (DOCS.parent / ".github/workflows/release-build.yml").read_text(encoding="utf-8")
    (jobs,) = (value for key, value in yaml.compose(workflow).value if key.value == "jobs")
    names = [key.value for key, _value in jobs.value]
    assert len(names) == len(set(names)), names
    steps = yaml.safe_load(workflow)["jobs"]["ragon"]["steps"]
    (step,) = (
        item
        for item in steps
        if item.get("name") == "Check the documented commands against the built launcher"
    )
    assert 'RAGON_LAUNCHER_UNDER_TEST="$launcher"' in step["run"]
    assert 'RAGON_DOCS_BIN="$(dirname "$launcher")/ragon-docs"' in step["run"]
    assert "python -m pytest -q tests/test_docs_commands_run.py" in step["run"]


def _workflow_steps(workflow: Path):
    document = yaml.safe_load(workflow.read_text(encoding="utf-8"))
    for job in document.get("jobs", {}).values():
        for step in job.get("steps", []):
            env = {**document.get("env", {}), **job.get("env", {}), **step.get("env", {})}
            yield step.get("name"), str(step.get("run", "")), env


def test_workflow_docs_binary_callers_also_set_the_launcher() -> None:
    for workflow in sorted((DOCS.parent / ".github/workflows").glob("*.y*ml")):
        for name, command, env in _workflow_steps(workflow):
            docs_binary = "RAGON_DOCS_BIN=" in command or "RAGON_DOCS_BIN" in env
            if "tests/test_docs_commands_run.py" in command and docs_binary:
                has_launcher = (
                    "RAGON_LAUNCHER_UNDER_TEST=" in command or "RAGON_LAUNCHER_UNDER_TEST" in env
                )
                assert has_launcher, (workflow.name, name)
            if "tests/test_docs_commands_run.py" in command:
                gated = "RAGON_RELEASE_GATE=1" in command or env.get("RAGON_RELEASE_GATE") == "1"
                assert gated, (workflow.name, name)
