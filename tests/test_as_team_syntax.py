"""Check the team bot script on the project's minimum Python version."""

from pathlib import Path


def test_as_team_compiles():
    script = Path(__file__).resolve().parents[1] / "scripts" / "as_team.py"
    compile(script.read_bytes(), str(script), "exec")
