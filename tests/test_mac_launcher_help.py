"""Regression for the launcher help and automations guidance on a Mac client."""

import os
import subprocess
import sys
from pathlib import Path

import pytest

pytestmark = pytest.mark.skipif(sys.platform != "darwin", reason="requires a macOS launcher")


@pytest.mark.xfail(strict=True, reason="bug #5594: Mac commands reject help or misreport availability")
def test_mac_client_help_and_automations_guidance(tmp_path: Path) -> None:
    binary = os.environ.get("RAGON_BIN")
    if binary is None:
        pytest.skip("set RAGON_BIN to the launcher built from this checkout")
    assert Path(binary).is_file()
    root = Path(__file__).resolve().parents[1]
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()
    result = subprocess.run(
        ["bash", str(root / "runs/5594.sh")],
        env={
            **os.environ,
            "RUN_REPO": str(root),
            "RUN_ISSUE": "5594",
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
