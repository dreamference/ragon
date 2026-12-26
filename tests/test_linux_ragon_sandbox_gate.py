"""Linux ragon workspace-write sandbox gate in build-clients.yml and release-build.yml (#288)."""

from pathlib import Path
from typing import Any, Final

import yaml

ROOT: Final[Path] = Path(__file__).resolve().parent.parent
BUILD_CLIENTS: Final[Path] = ROOT / ".github" / "workflows" / "build-clients.yml"
RELEASE_BUILD: Final[Path] = ROOT / ".github" / "workflows" / "release-build.yml"
RUST_TEST: Final[Path] = ROOT / "ragon-rs" / "tests" / "sandbox_workspace_write.rs"


def _steps(workflow_path: Path, job_name: str) -> list[dict[str, Any]]:
    doc = yaml.safe_load(workflow_path.read_text(encoding="utf-8"))
    assert isinstance(doc, dict)
    triggers = doc.get("on") or doc.get(True)
    assert isinstance(triggers, dict)
    assert "pull_request" not in triggers
    assert "pull_request_target" not in triggers
    jobs = doc["jobs"]
    steps = jobs[job_name]["steps"]
    assert isinstance(steps, list)
    return steps


def _named_step(steps: list[dict[str, Any]], name: str) -> dict[str, Any]:
    matches = [step for step in steps if step.get("name") == name]
    assert len(matches) == 1, f"expected one step named {name!r}, found {len(matches)}"
    return matches[0]


def test_build_clients_runs_linux_workspace_write_sandbox_test_before_packaging() -> None:
    """Verify the Linux client build gates packaging on the real ragon sandbox test."""
    steps = _steps(BUILD_CLIENTS, "build")
    step = _named_step(steps, "Bubblewrap confines workspace writes and protected reads")
    package_step = _named_step(steps, "Package")
    assert steps.index(step) < steps.index(package_step)
    assert step.get("if") == "runner.os == 'Linux'"
    run = str(step["run"])
    assert 'RAGON_SANDBOX_TEST="$RAGON_BIN/ragon"' in run
    assert 'test -x "$RAGON_SANDBOX_TEST"' in run
    assert "bubblewrap" in run
    # Bubblewrap's profile, not the runner-wide rule (tests/test_ci_bubblewrap_permission.py).
    # Read, never set: the name stands in the read and in its error message, nowhere else.
    assert "sysctl -n kernel.apparmor_restrict_unprivileged_userns" in run
    assert run.count("apparmor_restrict_unprivileged_userns") == 2
    assert "profile ragon-bwrap /usr/bin/bwrap" in run
    assert "RAGON_RELEASE_GATE=1" in run
    assert "cargo test --release -p ragon-launcher --test sandbox_workspace_write" in run


def test_release_build_runs_linux_workspace_write_sandbox_test_with_release_gate() -> None:
    """Verify the release ragon job runs the workspace-write sandbox test under the release gate."""
    steps = _steps(RELEASE_BUILD, "ragon")
    step = _named_step(steps, "Workspace-write sandbox against the built ragon")
    package_step = _named_step(steps, "Package")
    assert steps.index(step) < steps.index(package_step)
    run = str(step["run"])
    assert "RAGON_SANDBOX_TEST=" in run
    assert 'test -x "$RAGON_SANDBOX_TEST"' in run
    assert "bubblewrap" in run
    # Bubblewrap's profile and the rule read back (tests/test_ci_bubblewrap_permission.py).
    assert "bash scripts/ci/userns_profiles.sh bwrap" in run
    assert "sysctl -w" not in run
    assert "RAGON_RELEASE_GATE=1" in run
    assert "cargo test --release -p ragon-launcher --test sandbox_workspace_write" in run


def test_rust_sandbox_test_enforces_release_gate_and_danger_full_access_failure() -> None:
    """Verify the Rust test covers outside writes, protected reads, and danger-full-access."""
    source = RUST_TEST.read_text(encoding="utf-8")
    assert '#![cfg(target_os = "linux")]' in source
    assert "RAGON_RELEASE_GATE=1 but RAGON_SANDBOX_TEST names no ragon" in source
    assert 'observe_sandbox(&ragon, "workspace-write")' in source
    assert 'observe_sandbox(&ragon, "danger-full-access")' in source
    assert "outside_write_refused" in source
    assert "daemon_protected_read_refused" in source
    assert "configured_protected_read_refused" in source
    assert "observed.all_enforced().is_err()" in source
    assert "std::process::id()" not in source
    assert "env_clear()" in source
    assert "configured profile did not permit an in-workspace write" in source
