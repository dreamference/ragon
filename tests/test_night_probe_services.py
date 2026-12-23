"""Night Shift's open-session probe never counts a `ragon` that runs as a service.

Every launcher subcommand (ragon-rs/src/lib.rs) is a one-shot command, a hook or a server with no
person at a TUI, and the systemd units the launcher writes start `ragon <subcommand> serve`. A
subcommand missing from `NON_INTERACTIVE` holds every night back while its service runs: `ragon apps
serve` and `ragon chat serve` are such services.
"""

import re
from pathlib import Path

import pytest

from dreamference.night_shift.night_shift_host import NON_INTERACTIVE, NightShiftHost

RAGON_RS = Path(__file__).resolve().parent.parent / "ragon-rs"


def launcher_subcommands() -> set[str]:
    """The subcommands the launcher answers itself, read from its dispatch."""
    text = (RAGON_RS / "src" / "lib.rs").read_text(encoding="utf-8")
    return set(re.findall(r'user_args\[index\] == "([a-z-]+)"', text))


def unit_command_lines() -> list[list[str]]:
    """The `ragon …` command lines of the units the launcher's crates write, program left out.

    A file in a `tests` folder writes no unit: it only compares one.
    """
    lines = []
    for path in sorted(p for p in RAGON_RS.rglob("*.rs") if p.is_file()):
        if "tests" in path.relative_to(RAGON_RS).parts:
            continue
        for match in re.finditer(r"ExecStart=\{\}([^\\\n\"]*)", path.read_text(encoding="utf-8")):
            words = re.sub(r"\{[a-z_]*\}", "", match.group(1)).split()
            if words:
                lines.append(words)
    return lines


def test_every_launcher_subcommand_but_the_terminal_client_is_no_session():
    found = launcher_subcommands()
    assert {"app", "apps", "automations", "chat", "signal", "web", "node", "night"} <= found
    # `ragon claude` opens the user's terminal client: a person's session, which a night run waits for.
    assert sorted(found - NON_INTERACTIVE) == ["claude"]
    assert NightShiftHost.is_interactive(["claude"])


def test_the_units_command_lines_are_found():
    assert ["chat", "serve"] in unit_command_lines()
    assert ["web", "serve"] in unit_command_lines()


@pytest.mark.parametrize(
    "args",
    [
        *unit_command_lines(),
        ["automations", "serve"],
        ["chat", "serve"],
        ["web", "serve", "--lan"],
        ["web", "serve", "--lan", "--port", "3101"],
        ["apps", "serve", "gmail"],
        ["signal", "serve"],
    ],
)
def test_a_service_command_line_is_no_session(args):
    assert not NightShiftHost.is_interactive(args)


def test_the_compatibility_mode_flag_is_read_with_its_value():
    """`--compat claude` is the launcher's option with a value (ragon-rs/src/compat.rs), never a subcommand."""
    assert NightShiftHost.is_interactive(["--compat", "claude"])
    assert NightShiftHost.is_interactive(["--compat", "claude", "fix the bug"])
    assert not NightShiftHost.is_interactive(["--compat", "claude", "exec", "task"])
    assert not NightShiftHost.is_interactive(["compat", "status"])
    assert not NightShiftHost.is_interactive(["compat", "use", "claude"])
