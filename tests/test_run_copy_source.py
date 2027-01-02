"""Tests for staging source in the Bash proof runner."""

import os
import shutil
import subprocess
from pathlib import Path

import pytest

COMMON = Path(__file__).resolve().parents[1] / "runs" / "common.bash"
BASH = shutil.which("bash")


class StaleSourceTime(AssertionError):
    """The staged file retained the timestamp of an older checkout."""


@pytest.mark.skipif(os.name == "nt" or not BASH, reason="requires Bash and Unix tar")
@pytest.mark.xfail(strict=True, raises=StaleSourceTime, reason="bug #7307: stale source timestamps")
def test_copy_source_refreshes_file_mtime(tmp_path: Path) -> None:
    repo = tmp_path / "checkout"
    repo.mkdir()
    original = repo / "lib.rs"
    original.write_text("pub const VALUE: u8 = 2;", encoding="utf-8")
    os.utime(original, (946684800, 946684800))
    fixture = tmp_path / "fixture"

    subprocess.run(
        [
            str(BASH),
            "-ec",
            'source "$1"; RUN_REPO=$2 fixture=$3 copy_source lib.rs',
            "test-copy-source",
            str(COMMON),
            str(repo),
            str(fixture),
        ],
        check=True,
        timeout=30,
    )
    staged = fixture / "source" / original.name
    assert staged.read_bytes() == original.read_bytes()
    if staged.stat().st_mtime <= original.stat().st_mtime:
        raise StaleSourceTime("copy_source preserved the old checkout timestamp")
