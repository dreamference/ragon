"""Promotion compares downloaded bytes and the complete asset inventory."""

import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "scripts/promotion_checksums.py"


@pytest.mark.parametrize("change", ["modified", "missing", "extra", "renamed", "unmodified"])
def test_verify_downloaded_candidate(tmp_path, change):
    directory = tmp_path / "assets"
    directory.mkdir()
    asset = directory / "installer.tar.zst"
    asset.write_bytes(b"candidate")
    sums = tmp_path / "SHA256SUMS"
    command = [sys.executable, str(SCRIPT)]
    subprocess.run([*command, "write", directory, sums], check=True)
    if change == "modified":
        asset.write_bytes(b"modified")
    elif change == "missing":
        asset.unlink()
    elif change == "extra":
        (directory / "unexpected").write_bytes(b"extra")
    elif change == "renamed":
        asset.rename(directory / "different-name")
    result = subprocess.run([*command, "verify", directory, sums], check=False)
    assert (result.returncode == 0) == (change == "unmodified")
