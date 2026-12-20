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



def test_sandbox_shell_fails_instead_of_skipping_under_the_gate() -> None:
    source = (WORKFLOW.parent.parent.parent / "ragon-rs" / "desk" / "tests" / "sandbox_shell.rs").read_text()
    assert "assert!(ragon.is_some() || !gate" in source
    assert "RAGON_RELEASE_GATE=1 but no python3" in source


def test_the_step_installs_bubblewrap_and_allows_user_namespaces() -> None:
    step = _step()
    assert "apt-get install -y --no-install-recommends bubblewrap" in step
    assert "apparmor_restrict_unprivileged_userns=0" in step
