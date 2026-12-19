"""Every `ragon <command>` named in docs/terminal/commands.md is a command the launcher or Codex has."""

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DOC = ROOT / "docs" / "terminal" / "commands.md"
LIB = ROOT / "ragon-rs" / "src" / "lib.rs"
# Codex's own subcommands (`ragon --help`) that the launcher passes through.
CODEX = {
    "agents", "exec", "review", "login", "logout", "mcp", "plugin", "completion", "update", "doctor",
    "sandbox", "apply", "resume", "queue", "archive", "delete", "unarchive", "fork",
}
# Documented but not in the launcher yet: `ragon ide install` (ticket in the rel11 cli-docs-parity report).
KNOWN_GAPS = {"ide"}


def _launcher_subcommands() -> set[str]:
    text = LIB.read_text(encoding="utf-8")
    block = text.split("pub const LAUNCHER_SUBCOMMANDS", 1)[1].split("];", 1)[0]
    return set(re.findall(r'"([a-z-]+)"', block))


def test_every_documented_ragon_command_exists() -> None:
    known = _launcher_subcommands() | CODEX | KNOWN_GAPS
    named = set(re.findall(r"`ragon ([a-z][a-z-]*)", DOC.read_text(encoding="utf-8")))
    assert named, "no commands found in commands.md"
    assert not named - known, f"commands.md names unknown commands: {sorted(named - known)}"
