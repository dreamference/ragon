"""Check the team bot script on the project's minimum Python version."""

import sys
from pathlib import Path

import pytest


@pytest.mark.xfail(sys.version_info[:2] == (3, 11), strict=True, reason="bug #7122")
def test_as_team_compiles():
    script = Path(__file__).resolve().parents[1] / "scripts" / "as_team.py"
    compile(script.read_bytes(), str(script), "exec")
