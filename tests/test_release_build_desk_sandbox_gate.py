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


ROOT = WORKFLOW.parent.parent.parent


def _named_step(workflow: str, name: str) -> str:
    text = (WORKFLOW.parent / workflow).read_text()
    start = text.index(f"- name: {name}")
    end = text.find("\n      - ", start + 1)
    return text[start : end if end != -1 else len(text)]


def test_macos_and_windows_run_the_sandbox_shell_test_against_their_built_ragon() -> None:
    mac = _named_step("build-clients.yml", "Desk sandbox PATH under Seatbelt")
    assert "runner.os == 'macOS'" in mac
    assert 'RAGON_SANDBOX_TEST="$RAGON_BIN/ragon"' in mac and "RAGON_RELEASE_GATE=1" in mac and "--test sandbox_shell" in mac
    win = _named_step("windows.yml", "Desk sandbox PATH under the restricted token")
    assert "ragon-install/bin/ragon.exe" in win and "RAGON_RELEASE_GATE=1" in win and "--test sandbox_shell" in win
    assert "Sandbox setup on a PC with two users" in (WORKFLOW.parent / "windows.yml").read_text().split(win, 1)[0]


def test_sandbox_shell_is_compiled_on_macos_and_windows_and_asserts_the_desk_python_first() -> None:
    source = (ROOT / "ragon-rs" / "desk" / "tests" / "sandbox_shell.rs").read_text()
    assert source.count("#![cfg(") == 1 and "macos" in source[:900] and "windows" in source[:900]
    assert "fn a_sandboxed_windows_shell_finds_the_desk_python_first_in_a_desk_folder_only" in source
    assert "where python3" in source
    assert "assert_eq!(in_desk, [wanted.clone(), wanted.clone()]" in source
