"""The Linux release lane runs the code index tests with its indexers, or fails (tracker #4083)."""

import subprocess
import sys
from pathlib import Path

import pytest
import yaml

WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/release-build.yml"


def _steps() -> list[dict]:
    return yaml.safe_load(WORKFLOW.read_text())["jobs"]["ragon"]["steps"]


def test_the_indexers_are_installed_before_the_router_tests() -> None:
    names = [step.get("name") for step in _steps()]
    install = names.index("Install the code indexers and their sandbox")
    assert install < names.index("Test the code index router")
    step = _steps()[install]
    assert step["if"] == "${{ runner.os == 'Linux' }}"
    for needed in ("bubblewrap", "rust-analyzer", "gradle", "JAVA_HOME", "ragon-admin code setup"):
        assert needed in step["run"], needed


def test_a_missing_indexer_fails_the_router_tests_on_linux() -> None:
    step = next(s for s in _steps() if s.get("name") == "Test the code index router")
    run = step["run"]
    linux = run[run.index('if [ "$RUNNER_OS" = Linux ]') : run.index("\nfi")]
    assert "export RAGON_REQUIRE_INDEXERS=1" in linux
    assert "loginctl enable-linger" in linux
    assert "if" not in step and "continue-on-error" not in step


def _run_install(
    tmp_path: Path, machine: str, env: dict[str, str], script: str | None = None
) -> tuple[subprocess.CompletedProcess, Path]:
    """The install step's own script, or `script`, with every command that would change the machine replaced."""
    bin_dir, home, setup = tmp_path / "bin", tmp_path / "home", tmp_path / "setup.txt"
    (home / ".cargo/bin").mkdir(parents=True)
    bin_dir.mkdir()
    # Sandbox setup is exercised by test_ci_bubblewrap_permission.py.
    helper = tmp_path / "scripts/ci/userns_profiles.sh"
    helper.parent.mkdir(parents=True)
    helper.write_text("exit 0\n")
    stubs = {bin_dir / "curl": "true"}
    # Both take piped text: one that ends unread breaks the pipe, and the step stops there with 141 (tracker #4471).
    stubs |= {bin_dir / name: "cat >/dev/null" for name in ("sudo", "sha256sum")}
    stubs[bin_dir / "uname"] = f"echo {machine}"
    stubs[bin_dir / "ragon-admin"] = f'echo "$JAVA_HOME $*" >"{setup}"'
    stubs[home / ".cargo/bin/rustup"] = "true"
    for path, body in stubs.items():
        path.write_text(f"#!/bin/sh\n{body}\n")
        path.chmod(0o755)
    run = next(
        s for s in _steps() if s.get("name") == "Install the code indexers and their sandbox"
    )["run"]
    done = subprocess.run(
        ["bash", "-e", "-c", script or run],
        cwd=tmp_path,
        stdin=subprocess.DEVNULL,
        env={
            "PATH": f"{bin_dir}:/usr/bin:/bin",
            "HOME": str(home),
            "RUNNER_TEMP": str(tmp_path),
            **env,
        },
        capture_output=True,
        text=True,
        timeout=30,
    )
    return done, setup


@pytest.mark.skipif(sys.platform != "linux", reason="the step runs on Linux only")
@pytest.mark.parametrize("machine", ["aarch64", "x86_64"])
def test_the_install_step_finds_the_jdk_of_the_runner_image(tmp_path: Path, machine: str) -> None:
    """The image names its JDK 17 JAVA_HOME_17_X64 on arm64 too (tracker #4141)."""
    jdk = tmp_path / "jdk"
    (jdk / "bin").mkdir(parents=True)
    (jdk / "bin/java").write_text("#!/bin/sh\n")
    (jdk / "bin/java").chmod(0o755)
    done, setup = _run_install(tmp_path, machine, {"JAVA_HOME_17_X64": str(jdk)})
    assert done.returncode == 0, done.stderr
    assert setup.read_text() == f"{jdk} code setup\n"


@pytest.mark.skipif(sys.platform != "linux", reason="the step runs on Linux only")
def test_the_install_step_stops_without_a_jdk(tmp_path: Path) -> None:
    done, setup = _run_install(tmp_path, "aarch64", {})
    assert done.returncode != 0
    assert "JAVA_HOME_17_X64" in done.stderr
    assert not setup.exists()


@pytest.mark.skipif(sys.platform == "win32", reason="the bash pipe fixture requires a Unix shell")
def test_the_stand_in_for_sudo_reads_what_is_piped_to_it(tmp_path: Path) -> None:
    """The step pipes into sudo under pipefail; a stand-in that is gone before the text comes ends it with 141."""
    late = "set -euo pipefail\n{ sleep 0.3; echo text; } | sudo tee /etc/x >/dev/null"
    done, _ = _run_install(tmp_path, "aarch64", {}, script=late)
    assert done.returncode == 0, done.stderr


@pytest.mark.parametrize("issue", [4841, 4842, 4843, 4846, 4847, 4848, 4849])
def test_code_index_issue_runner_receipts_a_failed_check(tmp_path: Path, issue: int) -> None:
    import os

    repo = WORKFLOW.parents[2]
    tools, called = tmp_path / "tools", tmp_path / "called"
    tools.mkdir()
    # Every declared tool is a stand-in, so a machine without one still reaches the failing check.
    for tool in ("cargo", "rustup", "curl", "bwrap"):
        (tools / tool).write_text(f'#!/bin/sh\necho {tool} >> "{called}"\nexit 1\n')
        (tools / tool).chmod(0o755)
    head = "0" * 40
    runner = repo / "runs" / f"{issue}.sh"
    assert runner.is_file() and os.access(runner, os.X_OK)
    result = subprocess.run(
        [str(runner)],
        env={
            **os.environ,
            "PATH": f"{tools}:{os.environ['PATH']}",
            "RUN_REPO": str(repo),
            "RUN_ISSUE": str(issue),
            "RUN_EVIDENCE": str(tmp_path / "evidence"),
            "RUN_HEAD": head,
            "RUN_PLATFORM": "linux",
        },
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 1
    assert result.stdout.splitlines()[-1] == (
        f"RUN-RESULT issue={issue} result=FAIL platform=linux head={head} needs=none"
    )
    assert called.read_text() == "cargo\n"
