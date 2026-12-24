"""Opt-in fleet provisioning proof with disposable OpenSSH servers."""

import os
import shutil
import subprocess
from pathlib import Path
from typing import Final

import pytest

FIXTURE: Final = Path(__file__).with_name("node_provision_ssh")
REPO: Final = FIXTURE.parent.parent


def test_node_provision_ssh_scripts_are_valid_bash() -> None:
    """Check all fixture scripts even when the container gate is off."""
    if not shutil.which("bash"):
        pytest.skip("Bash is needed for the fixture syntax check")
    for name in ("run.sh", "setup.sh", "exercise.sh"):
        subprocess.run(["bash", "-n", str(FIXTURE / name)], check=True, timeout=10)


@pytest.fixture
def require_node_provision_ssh() -> None:
    """Leave local pytest offline by default and fail on missing inputs when opted in."""
    if os.environ.get("RAGON_REQUIRE_NODE_PROVISION_SSH") != "1":
        pytest.skip("Set RAGON_REQUIRE_NODE_PROVISION_SSH=1 to run the OpenSSH fixture")
    if not os.environ.get("RAGON_NODE_PROVISION_TEST_IMAGE"):
        pytest.fail(
            "Prepare tests/node_provision_ssh/Dockerfile and set RAGON_NODE_PROVISION_TEST_IMAGE",
            pytrace=False,
        )
    if not shutil.which("docker"):
        pytest.fail("The required node provisioning test needs Docker", pytrace=False)


def _run_provision(source: Path) -> subprocess.CompletedProcess[str]:
    # The inner timeout sends TERM early enough for the fixture's EXIT trap to remove resources.
    return subprocess.run(
        ["timeout", "--kill-after=30s", "150s", "bash", str(FIXTURE / "run.sh"), str(source)],
        capture_output=True,
        text=True,
        check=False,
        timeout=195,
    )


@pytest.mark.usefixtures("require_node_provision_ssh")
def test_provision_and_update_two_nodes_over_ssh() -> None:
    """Install, prepare and pair, then update both paired nodes with --all."""
    result = _run_provision(REPO)
    assert result.returncode == 0, result.stdout + result.stderr
    assert "PASS: provisioned two nodes over OpenSSH and updated both with --all" in result.stdout


@pytest.mark.usefixtures("require_node_provision_ssh")
@pytest.mark.parametrize(
    ("command", "broken", "expected"),
    [
        (
            '{REMOTE_ADMIN} node prepare", self.passwords',
            '{REMOTE_ADMIN} node prepare-broken", self.passwords',
            ": node prepare:",
        ),
        ('["node", "enable", "--no-web"]', '["node", "enable-broken", "--no-web"]', ": advertise:"),
        ('["searxng", "start"]', '["searxng", "start-broken"]', ": start SearXNG:"),
        (
            '["main-model", "set", self.model]',
            '["main-model", "set-broken", self.model]',
            ": assign the model:",
        ),
        (
            "records = NodePairing.paired()",
            "records = []",
            "No paired nodes: provision new machines by name first.",
        ),
    ],
    ids=["prepare", "advertise", "search", "assign", "all"],
)
def test_provisioning_fixture_rejects_broken_commands(
    tmp_path: Path, command: str, broken: str, expected: str
) -> None:
    """Run the same proof against a mutation confined to a disposable source copy."""
    shutil.copytree(
        REPO / "dreamference",
        tmp_path / "dreamference",
        ignore=shutil.ignore_patterns("__pycache__"),
    )
    provisioner = tmp_path / "dreamference" / "node" / "node_provisioner.py"
    source = provisioner.read_text()
    assert source.count(command) == 1, command
    provisioner.write_text(source.replace(command, broken))
    result = _run_provision(tmp_path)
    output = result.stdout + result.stderr
    assert result.returncode == 1, output
    assert expected in output, output
