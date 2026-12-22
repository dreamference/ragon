"""Row 143: every shell command a node-role provision sends is valid shell.

`tests/test_node_role_provisioner.py` drives the provisioner against stand-in machines that
answer by matching substrings, so a script with a syntax error still passes there. This replays
the same runs and feeds every generated command to `bash -n`.
"""

from __future__ import annotations

import shutil
import subprocess
import sys

import pytest

from tests.test_fleet_provision import FakeSession, StandIn, fleet  # noqa: F401
from tests.test_node_role_provisioner import provision, role_fleet  # noqa: F401

pytestmark = pytest.mark.skipif(
    sys.platform == "win32" or shutil.which("bash") is None, reason="POSIX bash scripts"
)

NOT_SCRIPTS = {"key login"}


def _scripts(machine: StandIn) -> list[str]:
    out = []
    for command in machine.commands:
        text = command[len("sudo ") :] if command.startswith("sudo ") else command
        if text not in NOT_SCRIPTS and text.strip():
            out.append(text)
    return out


def _syntax_errors(scripts: list[str]) -> list[str]:
    bad = []
    for script in scripts:
        check = subprocess.run(
            ["bash", "-n"], input=script, capture_output=True, text=True, check=False
        )
        if check.returncode != 0:
            bad.append(f"{script[:120]!r}: {check.stderr.strip()[:160]}")
    return bad


@pytest.mark.parametrize("role", ["night", "engine"])
def test_every_generated_provisioning_command_parses_as_bash(role_fleet, role):  # noqa: F811
    machine = FakeSession.machines["new-node"] = StandIn()
    assert provision(role) == 0
    scripts = _scripts(machine)
    assert len(scripts) > 10  # the run really sent its steps
    assert _syntax_errors(scripts) == []
