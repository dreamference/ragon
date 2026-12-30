"""Every `ragon <command>` named in docs/terminal/commands.md is a command the launcher or Codex has."""

import re
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
DOC = ROOT / "docs" / "terminal" / "commands.md"
LIB = ROOT / "ragon-rs" / "src" / "lib.rs"
# Codex's own subcommands (`ragon --help`) that the launcher passes through.
CODEX = {
    "agents",
    "exec",
    "review",
    "login",
    "logout",
    "mcp",
    "plugin",
    "completion",
    "update",
    "doctor",
    "sandbox",
    "apply",
    "resume",
    "queue",
    "archive",
    "delete",
    "unarchive",
    "fork",
}
# Documented but not in the launcher yet: `ragon ide install` (ticket in the rel11 cli-docs-parity report).
KNOWN_GAPS = {"ide"}
# Documented flags only Codex's sources define; a checkout without them (the release's test job) cannot look them up.
CODEX_FLAGS = {("mcp", "bearer-token-env-var")}


def _launcher_subcommands() -> set[str]:
    text = LIB.read_text(encoding="utf-8")
    block = text.split("pub const LAUNCHER_SUBCOMMANDS", 1)[1].split("];", 1)[0]
    return set(re.findall(r'"([a-z-]+)"', block))


def test_every_documented_ragon_command_exists() -> None:
    known = _launcher_subcommands() | CODEX | KNOWN_GAPS
    named = set(re.findall(r"`ragon ([a-z][a-z-]*)", DOC.read_text(encoding="utf-8")))
    assert named, "no commands found in commands.md"
    assert not named - known, f"commands.md names unknown commands: {sorted(named - known)}"


# Commands a user needs that the page once left out.
REQUIRED = {
    "agents",
    "queue",
    "archive",
    "unarchive",
    "delete",
    "plugin",
    "app",
    "update",
    "uninstall",
    "doctor",
    "skill",
    "prompt",
    "worktree",
}


def test_commands_page_lists_the_everyday_commands() -> None:
    text = DOC.read_text(encoding="utf-8")
    named = set(re.findall(r"`ragon ([a-z][a-z-]*)", text))
    assert not REQUIRED - named, f"commands.md omits: {sorted(REQUIRED - named)}"
    assert "`ragon browser clear`" in text
    server = next(line for line in text.splitlines() if "`ragon server" in line)
    assert "Mac" in server, "ragon server runs on the Mac node too"


@pytest.mark.xfail(strict=True, raises=AssertionError, reason="bug #6423: explicit worktree management is undocumented")
def test_explicit_worktree_flag_explains_how_to_find_the_checkout() -> None:
    text = DOC.read_text(encoding="utf-8")
    options = text.split("## Choose where and how a task runs", 1)[1].split("\n## ", 1)[0]
    flag_row = next(line for line in options.splitlines() if line.startswith("| `--worktree`"))
    assert "`git worktree list`" in flag_row
    assert "`ragon worktree list`" in flag_row
    assert "`ragon worktree on`" in flag_row


def _launcher_source() -> str:
    parts = [
        p.read_text(encoding="utf-8", errors="ignore")
        for p in (ROOT / "ragon-rs").rglob("*.rs")
        if p.is_file()
    ]
    codex = ROOT / "codex"
    if codex.is_dir():
        parts += [
            p.read_text(encoding="utf-8", errors="ignore")
            for p in codex.rglob("*.rs")
            if p.is_file()
        ]
    return "\n".join(parts)


def _doc_command_matches(pattern):
    """Yield (page, line number, match) for every `ragon <command>` match in every docs page."""
    for page in sorted((ROOT / "docs").rglob("*.md")):
        for number, text in enumerate(page.read_text(encoding="utf-8").splitlines(), 1):
            for match in pattern.finditer(text):
                yield page, number, match


def test_every_flag_a_doc_gives_a_ragon_command_is_defined_in_the_sources() -> None:
    """A flag renamed in a clap definition must change in every docs page that shows it.

    Static (the built launcher's `--help` is the fresh-machine check's job), but not limited to
    commands.md: any docs page, any `ragon <command> ... --flag` line.
    """
    source = _launcher_source()
    unknowable = set() if (ROOT / "codex" / "codex-rs").is_dir() else CODEX_FLAGS
    line = re.compile(r"(?<![\w-])ragon ([a-z][a-z-]*)(?: [a-z][a-z-]*)*([^`\n]*)")
    checked, missing = 0, []
    for page, number, match in _doc_command_matches(line):
        rest = re.split(r"[`|;]|&&", match.group(2))[0]
        flags = re.findall(r"(?<![\w-])--([a-z][a-z0-9-]*)", rest)
        checked += len(flags)
        missing += [
            f"{page.relative_to(ROOT)}:{number}: ragon {match.group(1)} --{flag}"
            for flag in flags
            if flag not in {"help", "version"}
            and (match.group(1), flag) not in unknowable
            and not re.search(rf'"{flag}"|--{flag}\b', source)
        ]
    assert checked > 50
    assert not missing, missing
