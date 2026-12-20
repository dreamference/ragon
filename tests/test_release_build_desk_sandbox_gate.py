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
    source = (
        WORKFLOW.parent.parent.parent / "ragon-rs" / "desk" / "tests" / "sandbox_shell.rs"
    ).read_text()
    assert "assert!(ragon.is_some() || !gate" in source
    assert "RAGON_RELEASE_GATE=1 but no python3" in source


def test_the_step_installs_bubblewrap_and_allows_user_namespaces() -> None:
    step = _step()
    assert "apt-get install -y --no-install-recommends bubblewrap" in step
    assert "apparmor_restrict_unprivileged_userns=0" in step


ROOT = WORKFLOW.parent.parent.parent


def test_only_the_mac_client_build_runs_the_sandbox_shell_test_with_the_gate() -> None:
    """The macOS step runs after Build/Smoke test, asserts test -x and the release gate; Windows has none."""
    import yaml

    doc = yaml.safe_load((WORKFLOW.parent / "build-clients.yml").read_text())
    steps = doc["jobs"]["build"]["steps"]
    names = [s.get("name") for s in steps]
    at = names.index("Test the desk PATH in a real sandbox")
    step = steps[at]
    assert (
        at > names.index("Smoke test") > names.index("Bin directory") > names.index("Build ragon")
    )
    assert step["if"] == "runner.os == 'macOS'"
    assert "test -x" in step["run"] and "RAGON_RELEASE_GATE=1" in step["run"]
    assert "--test sandbox_shell" in step["run"]
    assert "sandbox_shell" not in steps[names.index("Smoke test")]["run"]
    assert "sandbox_shell" not in (WORKFLOW.parent / "windows.yml").read_text()


def test_sandbox_shell_is_compiled_on_macos_and_windows_and_asserts_the_desk_python_first() -> None:
    source = (ROOT / "ragon-rs" / "desk" / "tests" / "sandbox_shell.rs").read_text()
    assert source.count("#![cfg(") == 1 and "macos" in source[:900] and "windows" in source[:900]
    assert (
        "fn a_sandboxed_windows_shell_finds_the_desk_python_first_in_a_desk_folder_only" in source
    )
    assert "where python3" in source
    assert "assert_eq!(in_desk, [wanted.clone(), wanted.clone()]" in source
    assert 'cfg!(target_os = "macos")' in source and '&["bash", "-lc"]' in source
