"""Platform contracts for the FrontDoor proof scripts."""

import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
HEAD = "a" * 40
DARWIN = sys.platform == "darwin"

pytestmark = pytest.mark.skipif(
    not DARWIN and (sys.platform != "linux" or os.geteuid() == 0 or not shutil.which("openssl")),
    reason="the proof harness runs on macOS and on a non-root Linux host with OpenSSL",
)


@pytest.mark.parametrize(
    "issue",
    [
        5755,
        pytest.param(
            5780,
            marks=pytest.mark.xfail(
                DARWIN, strict=True, reason="bug #5780: the receipt tries Linux fixtures on macOS"
            ),
        ),
    ],
)
def test_front_door_receipt_platform(issue: int) -> None:
    platform = "mac" if DARWIN else "linux"
    result = subprocess.run(
        ["bash", str(ROOT / "runs" / f"{issue}.sh")],
        env={
            **os.environ,
            "RUN_REPO": str(ROOT),
            "RUN_PLATFORM": platform,
            "RUN_HEAD": HEAD,
            "RUN_PYTHON": sys.executable,
        },
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    lines = result.stdout.splitlines()
    if DARWIN:
        assert result.returncode == 1, (result.stdout, result.stderr)
        assert "This proof requires a Linux cluster primary." in lines
        status = "FAIL"
    else:
        assert result.returncode == 0, (result.stdout, result.stderr)
        status = "PASS"
    assert lines[-1] == (
        f"RUN-RESULT issue={issue} result={status} platform={platform} head={HEAD} needs=none"
    )
