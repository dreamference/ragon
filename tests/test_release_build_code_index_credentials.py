"""The Linux release job that runs the code indexers keeps the runner guarded (trackers #4131, #4133, #4264)."""

import sys
from pathlib import Path

import pytest
import yaml
from test_ci_bubblewrap_permission import CODE_INDEX, _run

WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/release-build.yml"
SETTING = "kernel.apparmor_restrict_unprivileged_userns"
MODEL_LOAD = ("release-build.yml", "ragon", "Test model load stops the code index")


def _steps() -> list[dict]:
    return yaml.safe_load(WORKFLOW.read_text())["jobs"]["ragon"]["steps"]


def test_the_job_that_runs_downloaded_tools_keeps_no_checkout_credential() -> None:
    checkouts = [s for s in _steps() if str(s.get("uses", "")).startswith("actions/checkout@")]
    assert checkouts
    for checkout in checkouts:
        assert checkout.get("with", {}).get("persist-credentials") is False


@pytest.mark.skipif(sys.platform != "linux", reason="the step runs on Linux only")
def test_only_bubblewrap_gets_the_user_namespace_permission(tmp_path: Path) -> None:
    done, log = _run(tmp_path, *CODE_INDEX[:3], profile_loads=True)
    assert done.returncode == 0, done.stderr
    assert f"{SETTING}=0" not in log
    assert f"sudo sysctl -w {SETTING}=1" in log
    assert f"sudo apparmor_parser -r {tmp_path}/apparmor.d/ragon-bwrap" in log
    # The loaded profile is tried out before the indexers are set up.
    assert log.index("apparmor_parser") < log.rindex("bwrap --ro-bind") < log.index("code setup")


@pytest.mark.skipif(sys.platform != "linux", reason="the step runs on Linux only")
def test_a_profile_that_does_not_load_fails_the_step(tmp_path: Path) -> None:
    done, log = _run(tmp_path, *CODE_INDEX[:3], profile_loads=False)
    assert done.returncode != 0
    assert "code setup" not in log


@pytest.mark.skipif(sys.platform != "linux", reason="the step runs on Linux only")
def test_the_model_load_test_has_bubblewraps_permission_and_opens_no_more(tmp_path: Path) -> None:
    """Tracker #4264: no earlier step of a release gives it."""
    done, log = _run(tmp_path, *MODEL_LOAD, profile_loads=True)
    assert "test_model_load_stops_a_running_code_index" in log
    assert done.returncode == 0, log
    # The rule is read once, and nothing sets it.
    assert [line for line in log.splitlines() if "sysctl" in line] == [f"sysctl -n {SETTING}"]


@pytest.mark.skipif(sys.platform != "linux", reason="the step runs on Linux only")
def test_the_model_load_test_does_not_start_without_the_profile(tmp_path: Path) -> None:
    done, log = _run(tmp_path, *MODEL_LOAD, profile_loads=False)
    assert done.returncode != 0
    assert "-m pytest" not in log
