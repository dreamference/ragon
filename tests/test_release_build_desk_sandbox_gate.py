"""Audit row 155: the release build runs the desk sandbox PATH test for real, not skipped."""

from pathlib import Path

import yaml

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


def test_the_release_installs_bubblewrap_before_the_crate_and_desk_tests() -> None:
    jobs = yaml.safe_load(WORKFLOW.read_text())["jobs"]
    for job, later in (
        ("ragon", "Desk sandbox PATH against the built ragon"),
        ("ragon-crates", "Test every ragon-rs crate"),
    ):
        steps = {step.get("name"): (i, step) for i, step in enumerate(jobs[job]["steps"])}
        at, step = steps["Enable bubblewrap for sandbox tests"]
        assert at < steps[later][0], job
        assert "apt-get install -y --no-install-recommends bubblewrap" in step["run"]
        # A profile for each program, the rule left on (tests/test_ci_bubblewrap_permission.py).
        assert "bash scripts/ci/userns_profiles.sh bwrap unshare" in step["run"]
        assert "sysctl -w" not in step["run"]


ROOT = WORKFLOW.parent.parent.parent


def test_the_macos_client_build_runs_sandbox_shell_against_the_built_ragon_with_the_gate() -> None:
    text = (WORKFLOW.parent / "build-clients.yml").read_text()
    start = text.index("- name: Desk sandbox against the built ragon")
    step = text[start : text.index("- name: Remove the Developer ID", start)]
    assert "runner.os == 'macOS'" in step and 'test -x "$RAGON_BIN/ragon"' in step
    assert 'RAGON_SANDBOX_TEST="$RAGON_BIN/ragon" RAGON_RELEASE_GATE=1' in step
    assert "--test sandbox_shell" in step and "|| true" not in step
    # The environment file the step sources is written by the step before it.
    assert text.index('launcher-test-env"') < start


def test_the_windows_job_runs_sandbox_shell_against_the_built_ragon_with_the_gate() -> None:
    text = (WORKFLOW.parent / "windows.yml").read_text()
    start = text.index("- name: Desk sandbox against the built ragon")
    step = text[start : text.index("# install.ps1, the air gap", start)]
    assert "continue-on-error" not in step and "throw" in step
    assert "$env:RAGON_SANDBOX_TEST = $ragon" in step and '$env:RAGON_RELEASE_GATE = "1"' in step
    assert "--test sandbox_shell" in step and "exit $LASTEXITCODE" in step


def test_sandbox_shell_is_compiled_on_macos_and_windows_and_asserts_the_desk_python_first() -> None:
    source = (ROOT / "ragon-rs" / "desk" / "tests" / "sandbox_shell.rs").read_text()
    assert source.count("#![cfg(") == 1 and "macos" in source[:900] and "windows" in source[:900]
    assert (
        "fn a_sandboxed_windows_shell_finds_the_desk_python_first_in_a_desk_folder_only" in source
    )
    assert "where python3" in source
    assert "assert_eq!(in_desk, [wanted.clone(), desk_reports.clone()]" in source
    assert 'cfg!(target_os = "macos")' in source and '&["bash", "-lc"]' in source


def test_the_release_build_gives_the_night_shift_spec_its_launcher_and_ragon_admin() -> None:
    """Without both variables night-shift-real.e2e.ts skips and the release's skip guard fails."""
    text = WORKFLOW.read_text()
    start = text.index("- name: ragon-admin for the Night Shift spec")
    steps = text[start : text.index("playwright skipped specs that must run", start)]
    assert 'python -m venv "$RUNNER_TEMP/night-admin"' in steps
    assert 'export RAGON_E2E_NIGHT_LAUNCHER="$PWD/resources/ragon"' in steps
    assert 'export RAGON_E2E_NIGHT_ADMIN="$RUNNER_TEMP/night-admin/bin/ragon-admin"' in steps
    assert steps.index("RAGON_E2E_NIGHT_ADMIN=") < steps.index("npm run e2e")


def test_the_release_puts_the_launchers_sandbox_in_place_before_the_desktop_air_gap_test() -> None:
    """Tracker #3163: the real desktop air-gap test runs after bubblewrap and its AppArmor profile.

    `ragon airgapped default on` refuses, exit 1, where bwrap cannot start; the test fails there,
    rather than expect the refusal, when the run says the sandbox is in place.
    """
    text = WORKFLOW.read_text()
    start = text.index("- name: The sandbox the launcher runs under")
    step = text[start : text.index("\n      #", start)]
    build = text.index("- name: Build the app")
    build_step = text[build : text.index("\n      - name:", build)]
    assert start < build < text.index("src/airgapped.real.test.ts", build)
    assert "apt-get install -y --no-install-recommends bubblewrap" in step
    assert "sudo apparmor_parser -r /etc/apparmor.d/ragon-bwrap" in step
    assert "bwrap --ro-bind / / --dev /dev --proc /proc --unshare-net true" in step
    assert 'RAGON_REQUIRE_SANDBOX: "1"' in build_step
    real = (ROOT / "desktop" / "electron" / "src" / "airgapped.real.test.ts").read_text()
    required = (
        "expect(process.env.RAGON_REQUIRE_SANDBOX, `the sandbox cannot start here: ${refused}`)"
    )
    assert required + '.not.toBe("1")' in real
