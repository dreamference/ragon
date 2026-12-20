"""Audit row 155: the release build runs the desk sandbox PATH test for real, not skipped."""

from pathlib import Path

WORKFLOW = Path(__file__).resolve().parent.parent / ".github" / "workflows" / "release-build.yml"


def _step() -> str:
    text = WORKFLOW.read_text()
    start = text.index("- name: Desk sandbox PATH against the built ragon")
    return text[start : text.index("\n      #", start)]


def test_the_release_build_runs_sandbox_shell_against_the_built_ragon_with_the_gate() -> None:
    step = _step()
    assert "RAGON_SANDBOX_TEST=" in step and "test -x" in step
    assert "RAGON_RELEASE_GATE=1" in step
    assert "--test sandbox_shell" in step

