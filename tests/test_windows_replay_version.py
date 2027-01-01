"""The version check of the Windows replay scripts (runs/windows-replay.ps1)."""

import shutil
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
PWSH = shutil.which("pwsh")
pytestmark = pytest.mark.skipif(PWSH is None, reason="needs PowerShell 7 (pwsh)")


def accepts(expected: str, printed: str) -> bool:
    script = str(ROOT / "runs" / "windows-replay.ps1").replace("'", "''")
    result = subprocess.run(
        [
            PWSH,
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            f". '{script}'; try {{ Assert-ReplayVersion '{expected}' '{printed}' }} catch {{ exit 3 }}; exit 0",
        ],
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert result.returncode in (0, 3), (result.stdout, result.stderr)
    return result.returncode == 0


def test_a_release_launchers_four_part_version_is_accepted() -> None:
    assert accepts("0.9.11.1", "ragon 0.9.11.1")
    assert accepts("v0.9.11.1", "ragon 0.9.11.1")


def test_the_plus_form_is_accepted_and_another_version_is_not() -> None:
    assert accepts("0.9.11.1", "ragon 0.9.11+1")
    assert not accepts("0.9.11.1", "ragon 0.9.11.2")
    assert not accepts("0.9.11.1", "ragon 0.9.11")
