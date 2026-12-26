"""The CI steps that refuse a skipped test are green only for tests that ran (trackers #4124, #4312)."""

import subprocess
import sys
from pathlib import Path

import pytest
import yaml

WORKFLOWS = Path(__file__).resolve().parents[1] / ".github" / "workflows"

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="the steps run on Linux only")


def _run(folder: Path, workflow: str, job: str, name: str, *, pytest_exit: int = 0) -> int:
    """The step's own script with GitHub's options for a step that names no shell; pytest is a stand-in."""
    jobs = yaml.safe_load((WORKFLOWS / workflow).read_text(encoding="utf-8"))["jobs"]
    [step] = [step for step in jobs[job]["steps"] if step.get("name") == name]
    assert "shell" not in step
    python = folder / "python"
    python.write_text(
        '#!/bin/sh\ncase "$*" in\n'
        "    *test_adapter_binary*) cat said; exit " + str(pytest_exit) + " ;;\n"
        "esac\n",
        encoding="utf-8",
    )
    python.chmod(0o755)
    return subprocess.run(
        ["bash", "-e", "-c", step["run"]],
        cwd=folder,
        env={"PATH": f"{folder}:/usr/bin:/bin"},
        capture_output=True,
        timeout=30,
        check=False,
    ).returncode


def test_the_forge_guard_is_green_only_for_a_log_it_read(tmp_path: Path) -> None:
    guard = ("forge-container.yml", "forge-container", "No skipped container test")
    assert _run(tmp_path, *guard) != 0, "no log"
    log = tmp_path / "pytest.log"
    log.write_text("3 passed, 1 skipped in 2.00s\n", encoding="utf-8")
    assert _run(tmp_path, *guard) != 0
    log.write_text("4 passed in 2.00s\n", encoding="utf-8")
    assert _run(tmp_path, *guard) == 0


ADAPTERS = ("release-build.yml", "ragon", "Test adapters against the built ragon")


def test_the_adapter_step_is_green_only_without_a_skip(tmp_path: Path) -> None:
    said = tmp_path / "said"
    said.write_text("4 passed in 2.00s\n", encoding="utf-8")
    assert _run(tmp_path, *ADAPTERS) == 0
    said.write_text("3 passed, 1 skipped in 2.00s\n", encoding="utf-8")
    assert _run(tmp_path, *ADAPTERS) != 0


def test_a_failed_adapter_test_fails_its_step(tmp_path: Path) -> None:
    """`pytest | tee` ends with tee's answer unless the step sets pipefail (tracker #4312)."""
    (tmp_path / "said").write_text("1 failed, 3 passed in 2.00s\n", encoding="utf-8")
    assert _run(tmp_path, *ADAPTERS, pytest_exit=1) != 0
