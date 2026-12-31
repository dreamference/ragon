"""`runs/4929.sh` says PASS only when it ran to its end (tracker #4929)."""

import subprocess
import sys
from pathlib import Path

import pytest

pytestmark = pytest.mark.skipif(
    sys.platform == "win32", reason="the stand-in tools are shell scripts"
)

SCRIPT = Path(__file__).resolve().parents[1] / "runs" / "4929.sh"


@pytest.mark.xfail(strict=True, reason="bug #4929: a stopped run writes result=PASS")
def test_a_run_that_is_stopped_does_not_write_a_pass(tmp_path):
    python = tmp_path / "python"
    # The build queue stops a run that the GPU takes priority over: the shell gets the signal.
    python.write_text('#!/bin/sh\nkill -TERM "$PPID"\n')
    python.chmod(0o755)
    environment = {
        "PATH": "/usr/bin:/bin",
        "HOME": str(tmp_path),
        "PYTHON": str(python),
        "WORK_DIR": str(tmp_path),
    }
    ran = subprocess.run(
        ["bash", str(SCRIPT)], capture_output=True, text=True, env=environment, timeout=60
    )
    assert "result=PASS" not in ran.stdout, ran.stdout
    assert ran.returncode != 0
