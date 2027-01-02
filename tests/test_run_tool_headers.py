"""Proof scripts must declare the prerequisites their shared preflight checks."""

import shutil
import subprocess
import sys
from pathlib import Path

import pytest

RUNS = Path(__file__).resolve().parents[1] / "runs"


@pytest.mark.skipif(sys.platform == "win32", reason="checks the Bash proof entrypoints")
@pytest.mark.xfail(strict=True, reason="bug #5086: proof headers omit required tools")
@pytest.mark.parametrize(
    ("issue", "missing"),
    [
        ("4757", "git"),
        ("4757", "python3.11"),
        ("2006", "python3.11"),
        ("376", "python3.11"),
        ("4253", "cargo"),
        ("4253", "python3.11"),
        ("4763", "cargo"),
        ("4763", "git"),
        ("4763", "python3.11"),
    ],
)
def test_missing_declared_tool_defers_the_proof(tmp_path: Path, issue: str, missing: str) -> None:
    """Check each real header with all but one required tool available."""
    bash = shutil.which("bash")
    assert bash is not None
    for tool in {"cargo", "git"} - {missing}:
        (tmp_path / tool).symlink_to(bash)
    python = str(tmp_path / "missing-python") if missing == "python3.11" else sys.executable
    result = subprocess.run(
        [
            bash,
            "-c",
            'source "$1"; check_run_tools "$2"',
            "header-check",
            str(RUNS / "common.bash"),
            str(RUNS / f"{issue}.sh"),
        ],
        env={"PATH": str(tmp_path), "RUN_PYTHON": python},
        capture_output=True,
        text=True,
        check=False,
    )
    assert (result.returncode, result.stdout.strip()) == (75, f"TOOLS-MISSING {missing}")
