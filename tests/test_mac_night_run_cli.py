"""Regression for the unavailable Night Shift runner on a Mac client."""

import os
import subprocess
import sys
from pathlib import Path

import pytest

pytestmark = pytest.mark.skipif(sys.platform != "darwin", reason="requires a macOS launcher")


@pytest.mark.xfail(strict=True, reason="bug #5602: Mac clients are directed to Linux admin")
def test_night_run_points_mac_clients_to_the_primary(tmp_path: Path) -> None:
    binary = os.environ.get("RAGON_BIN")
    if binary is None:
        pytest.skip("set RAGON_BIN to the launcher built from this checkout")
    assert Path(binary).is_file()
    root = Path(__file__).resolve().parents[1]
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()
    result = subprocess.run(
        ["bash", str(root / "runs/5602.sh")],
        env={
            **os.environ,
            "RUN_REPO": str(root),
            "RUN_ISSUE": "5602",
            "RUN_PLATFORM": "mac",
            "RUN_HEAD": head,
            "RUN_EVIDENCE": str(tmp_path),
        },
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    assert result.returncode == 0, result.stdout + result.stderr
