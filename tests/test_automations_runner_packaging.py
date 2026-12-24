"""The runner of scheduled automations is in the Linux and Mac clients (tracker #1350)."""

import importlib.util
import re
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
RUNNER = "ragon-automation-run-one"


@pytest.mark.parametrize(("system", "built"), [("linux", True), ("darwin", True), ("win32", False)])
def test_a_build_makes_the_runner_where_a_run_can_be_held_to_its_limits(system, built):
    script = (
        "import importlib, sys; import dreamference.runner.codex_branded_builder as builder\n"
        f"sys.platform = {system!r}; builder = importlib.reload(builder)\n"
        "print(builder.BUILDS_AUTOMATIONS_RUNNER, builder.BUILDS_AUTOMATIONS_CLI)"
    )
    done = subprocess.run(
        [sys.executable, "-c", script], cwd=ROOT, check=True, capture_output=True, text=True
    )
    assert done.stdout.split() == [str(built), str(system == "linux")]


def test_a_mac_build_fails_without_the_runner_and_signs_it():
    clients = (ROOT / ".github" / "workflows" / "build-clients.yml").read_text(encoding="utf-8")
    smoke = clients.split("- name: Smoke test\n")[1].split("\n      - ")[0]
    everywhere = smoke.split("if [[")[0]
    assert f'test -x "$RAGON_BIN/{RUNNER}"' in everywhere
    listed = re.search(r"for name in (ragon codex-code-mode-host ragon-search [^;]*);", clients)
    assert listed and RUNNER in listed.group(1).split()


def test_a_staged_mac_client_has_the_runner_from_the_version_that_brings_it():
    spec = importlib.util.spec_from_file_location("stage", ROOT / "scripts/mac_clients_stage.py")
    stage = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(stage)
    assert RUNNER not in stage.binaries("0.9.11.1")
    assert RUNNER in stage.binaries("0.9.12-beta.1") and RUNNER in stage.binaries("0.9.12")
