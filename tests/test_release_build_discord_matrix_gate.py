"""The release build runs the Discord and Matrix cases for real; a skip there is a failure.

Tracker #6860 and #6923.
"""

import os
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = ROOT / ".github" / "workflows" / "release-build.yml"
# Each step of the release build: its test file, and how that ends when all is well, without a built ragon
# and without one under the release gate.
STEPS = {
    "Discord round trip against the built ragon": (
        "tests/test_messenger_discord_round_trip.py",
        ("1 passed", "1 skipped", "1 failed"),
    ),
    "Matrix round trip on a real homeserver": (
        "tests/test_messenger_matrix_homeserver.py",
        ("1 passed", "1 skipped", "1 failed"),
    ),
}


def _steps() -> list[dict[str, Any]]:
    steps = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]["ragon"]["steps"]
    assert isinstance(steps, list)
    return steps


@pytest.mark.parametrize("name", STEPS)
def test_the_step_runs_between_the_build_and_the_package(name: str) -> None:
    steps = _steps()
    names = [step.get("name") for step in steps]
    assert names.count(name) == 1
    assert names.index("Build ragon") < names.index(name) < names.index("Package")
    step = steps[names.index(name)]
    assert "if" not in step and "continue-on-error" not in step


@pytest.mark.parametrize(("path", "ends"), STEPS.values())
def test_without_a_binary_the_cases_skip_and_fail_under_the_gate(
    path: str, ends: tuple[str, str, str]
) -> None:
    unset = {"PYTEST_ADDOPTS", "RAGON_MESSENGER_BIN", "RAGON_RELEASE_GATE"}
    env = {k: v for k, v in os.environ.items() if k not in unset}
    for gate, end in (({}, ends[1]), ({"RAGON_RELEASE_GATE": "1"}, ends[2])):
        run = subprocess.run(
            [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", path],
            cwd=ROOT,
            env={**env, **gate},
            capture_output=True,
            text=True,
            timeout=120,
        )
        assert run.stdout.strip().splitlines()[-1].startswith(f"{end} in ")


@pytest.mark.skipif(sys.platform == "win32", reason="a shell stand-in for python")
@pytest.mark.parametrize("name", STEPS)
def test_the_step_needs_every_case_passed(tmp_path: Path, name: str) -> None:
    path, (passed, skipped, failed) = STEPS[name]
    script = next(step for step in _steps() if step.get("name") == name)["run"]
    python, sudo = tmp_path / "python", tmp_path / "sudo"
    sudo.write_text("#!/bin/sh\n")
    sudo.chmod(0o755)

    def ends(summary: str, status: int = 0, binary: str = "/bin/sh") -> int:
        python.write_text(
            "#!/bin/sh\n"
            f'[ "$1" = -c ] && {{ echo {binary}; exit 0; }}\n'
            '[ "$RAGON_RELEASE_GATE" = 1 ] && [ -x "$RAGON_MESSENGER_BIN" ] || exit 9\n'
            f'case "$*" in *"{path}"*) echo "{summary}"; exit {status};; esac\nexit 9\n'
        )
        python.chmod(0o755)
        env = {"RUNNER_TEMP": str(tmp_path), "PATH": f"{tmp_path}:{os.environ['PATH']}"}
        # GitHub runs a step without `shell:` as `bash -e`.
        run = ["bash", "-e", "-c", script]
        return subprocess.run(
            run, cwd=tmp_path, env=env, capture_output=True, timeout=60
        ).returncode

    assert ends(f"{passed} in 9.00s") == 0
    assert ends(f"{skipped} in 0.14s") != 0
    assert ends(f"{failed} in 9.00s", status=1) != 0
    assert ends(f"{passed} in 9.00s", status=1) != 0
    assert ends(f"{passed} in 9.00s", binary="/nonexistent") != 0


def test_the_provisioned_homeserver_is_a_required_job_on_a_machine_of_its_own() -> None:
    jobs = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]
    assert jobs["matrix-bridge"] == {
        "needs": ["ragon"],
        "uses": "./.github/workflows/matrix-bridge.yml",
        "with": {
            "runner": jobs["ragon"]["runs-on"],
            "artifact_id": "${{ needs.ragon.outputs.artifact_id }}",
        },
    }
    assert "matrix-bridge" in jobs["required-jobs"]["needs"]
    bridge = yaml.safe_load(WORKFLOW.with_name("matrix-bridge.yml").read_text(encoding="utf-8"))
    job = bridge["jobs"]["provisioned-homeserver"]
    fresh = "${{ endsWith(inputs.runner, '-arm') && 'ubuntu-24.04-arm' || 'ubuntu-24.04' }}"
    assert job["runs-on"] == fresh
    for part in (job, *job["steps"]):
        assert {"if", "continue-on-error"}.isdisjoint(part)
    supervised = job["steps"][-2]
    assert "pytest -q -rs tests/test_messenger_matrix_supervised.py " in supervised["run"]
    assert "grep -q '^2 passed in '" in supervised["run"]
    assert supervised["env"]["RAGON_RELEASE_GATE"] == "1"
    last = job["steps"][-1]
    assert last["run"] == "bash scripts/messenger_live/matrix_bridge.sh"
    assert last["env"]["RAGON_MATRIX_DISPOSABLE"] == "1"


@pytest.mark.skipif(sys.platform == "win32", reason="shell stand-ins")
@pytest.mark.parametrize(
    ("given", "interface", "proof", "ends"),
    [
        ({}, "1", "0", 0),
        ({}, "1", "3", 3),
        ({}, "0", "0", 1),
        ({"RAGON_MATRIX_DISPOSABLE": ""}, "1", "0", 1),
        ({"RAGON_MESSENGER_BIN": "/nonexistent"}, "1", "0", 1),
    ],
)
def test_the_machine_is_prepared_only_when_disposable_and_a_failed_proof_fails(
    tmp_path: Path, given: dict[str, str], interface: str, proof: str, ends: int
) -> None:
    programs = tmp_path / "programs"
    programs.mkdir()
    calls = tmp_path / "calls"
    # `ip` is only asked whether wt0 is there; it is made through sudo.
    ends_of = {"ip": interface, "python3": proof}
    for name in ("sudo", "docker", "socat", "systemctl", "journalctl", "ip", "python3"):
        program = programs / name
        status = ends_of.get(name, "0")
        program.write_text(f'#!/bin/sh\necho "{name} $*" >> "{calls}"\nexit {status}\n')
        program.chmod(0o755)
    env = {"PATH": f"{programs}:{os.defpath}", "RAGON_MATRIX_DISPOSABLE": "1"}
    script = ROOT / "scripts" / "messenger_live" / "matrix_bridge.sh"
    run = subprocess.run(
        ["bash", str(script)],
        cwd=tmp_path,
        env=env | {"RAGON_MESSENGER_BIN": "/bin/sh"} | given,
        capture_output=True,
        timeout=60,
    )
    assert run.returncode == ends
    called = calls.read_text() if calls.exists() else ""
    refused = bool(given) or interface == "0"
    assert ("sudo" in called) is not refused
    assert ("python3 tests/integration/matrix_bridge_smoke.py" in called) is not refused
    assert ("sudo -n ip link delete wt0" in called) is not refused
