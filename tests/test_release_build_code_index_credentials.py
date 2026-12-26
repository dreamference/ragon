"""The Linux release job that runs the code indexers keeps the runner guarded (trackers #4131, #4133)."""

import subprocess
import sys
from pathlib import Path

import pytest
import yaml

WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/release-build.yml"
SETTING = "kernel.apparmor_restrict_unprivileged_userns"


def _steps() -> list[dict]:
    return yaml.safe_load(WORKFLOW.read_text())["jobs"]["ragon"]["steps"]


def _install() -> str:
    name = "Install the code indexers and their sandbox"
    return next(s for s in _steps() if s.get("name") == name)["run"]


def test_the_job_that_runs_downloaded_tools_keeps_no_checkout_credential() -> None:
    checkouts = [s for s in _steps() if str(s.get("uses", "")).startswith("actions/checkout@")]
    assert checkouts
    for checkout in checkouts:
        assert checkout.get("with", {}).get("persist-credentials") is False


def _run(tmp_path: Path, *, profile_loads: bool) -> tuple[subprocess.CompletedProcess, str]:
    """The install step's own script; every command that would change the machine only logs itself."""
    bin_dir, home, log = tmp_path / "bin", tmp_path / "home", tmp_path / "log"
    (home / ".cargo/bin").mkdir(parents=True)
    (tmp_path / "jdk/bin").mkdir(parents=True)
    bin_dir.mkdir()
    record = f'echo "$(basename "$0") $*" >>"{log}"'
    parser = "" if profile_loads else 'case "$1" in apparmor_parser) exit 1 ;; esac'
    stubs = {bin_dir / name: record for name in ("curl", "ragon-admin", "bwrap")}
    stubs[bin_dir / "sudo"] = f"{record}\n{parser}\ncat >/dev/null"
    stubs[bin_dir / "sha256sum"] = "cat >/dev/null"
    stubs[home / ".cargo/bin/rustup"] = "true"
    stubs[tmp_path / "jdk/bin/java"] = "true"
    for path, body in stubs.items():
        path.write_text(f"#!/bin/sh\n{body}\n")
        path.chmod(0o755)
    done = subprocess.run(
        ["bash", "-e", "-c", _install()],
        env={
            "PATH": f"{bin_dir}:/usr/bin:/bin",
            "HOME": str(home),
            "RUNNER_TEMP": str(tmp_path),
            "JAVA_HOME_17_X64": str(tmp_path / "jdk"),
        },
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=30,
    )
    return done, log.read_text()


@pytest.mark.skipif(sys.platform != "linux", reason="the step runs on Linux only")
def test_only_bubblewrap_gets_the_user_namespace_permission(tmp_path: Path) -> None:
    done, log = _run(tmp_path, profile_loads=True)
    assert done.returncode == 0, done.stderr
    assert f"{SETTING}=0" not in log
    assert f"sudo sysctl -w {SETTING}=1" in log
    assert "sudo apparmor_parser -r /etc/apparmor.d/ragon-bwrap" in log
    # The profile is tried out before the indexers are set up.
    assert log.index("apparmor_parser") < log.index("bwrap --ro-bind") < log.index("code setup")
    assert "profile ragon-bwrap /usr/bin/bwrap flags=(unconfined)" in _install()


@pytest.mark.skipif(sys.platform != "linux", reason="the step runs on Linux only")
def test_a_profile_that_does_not_load_fails_the_step(tmp_path: Path) -> None:
    done, log = _run(tmp_path, profile_loads=False)
    assert done.returncode != 0
    assert "code setup" not in log
