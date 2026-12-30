"""Regression for the doctor diagnostics on a Mac without ripgrep."""

import os
import subprocess
import sys
from pathlib import Path

import pytest

pytestmark = pytest.mark.skipif(sys.platform != "darwin", reason="requires a macOS launcher")


@pytest.mark.xfail(strict=True, reason="bug #5597: Mac doctor warns about missing ripgrep")
def test_mac_doctor_accepts_missing_ripgrep_and_names_ragon(tmp_path: Path) -> None:
    binary = os.environ.get("RAGON_BIN")
    if binary is None:
        pytest.skip("set RAGON_BIN to the launcher built from this checkout")
    assert Path(binary).is_file()
    root = Path(__file__).resolve().parents[1]
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()
    result = subprocess.run(
        ["bash", str(root / "runs/5597.sh")],
        env={
            **os.environ,
            "RUN_REPO": str(root),
            "RUN_ISSUE": "5597",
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
