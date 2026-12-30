"""The Linux release job that runs the code indexers keeps the runner guarded (trackers #4131, #4133, #4264)."""

import subprocess
import sys
from pathlib import Path

import pytest
import yaml
from test_ci_bubblewrap_permission import CODE_INDEX, _run

WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/release-build.yml"
SETTING = "kernel.apparmor_restrict_unprivileged_userns"


def _steps() -> list[dict]:
    return yaml.safe_load(WORKFLOW.read_text())["jobs"]["ragon"]["steps"]


def _script(name: str) -> str:
    return next(s for s in _steps() if s.get("name") == name)["run"]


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


def _model_load(tmp_path: Path, *, profile_loads: bool) -> tuple[subprocess.CompletedProcess, str]:
    """The model-load step's own script on a stand-in runner that refuses bwrap until its profile is loaded."""
    bin_dir, log, profile = tmp_path / "bin", tmp_path / "log", tmp_path / "profile"
    loaded = tmp_path / "loaded"
    bin_dir.mkdir()
    record = f'echo "$(basename "$0") $*" >>"{log}"'
    load = f'grep -q "^profile ragon-bwrap /usr/bin/bwrap " "{profile}" && touch "{loaded}"'
    stubs = {
        "bwrap": f'{record}\ntest -e "{loaded}"',
        "sudo": f"""{record}
case "$1" in
    tee) cat >"{profile}" ;;
    apparmor_parser) {load if profile_loads else "exit 1"} ;;
esac""",
        # `python -c` names the build's folder; `python -m pytest` starts the indexer in bwrap.
        "python": f"""{record}
case "$1 $2" in
    "-c "*) echo /build/ragon ;;
    "-m pytest") bwrap indexer ;;
esac""",
    }
    for name, body in stubs.items():
        (bin_dir / name).write_text(f"#!/bin/sh\n{body}\n")
        (bin_dir / name).chmod(0o755)
    done = subprocess.run(
        ["bash", "-e", "-c", _script("Test model load stops the code index")],
        env={"PATH": f"{bin_dir}:/usr/bin:/bin", "HOME": str(tmp_path)},
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=30,
    )
    return done, log.read_text()


@pytest.mark.skipif(sys.platform != "linux", reason="the step runs on Linux only")
def test_the_model_load_test_has_bubblewraps_permission_and_opens_no_more(tmp_path: Path) -> None:
    """Tracker #4264: no earlier step of a release gives it."""
    done, log = _model_load(tmp_path, profile_loads=True)
    assert "test_model_load_stops_a_running_code_index" in log
    assert done.returncode == 0, log
    assert "sysctl" not in log


@pytest.mark.skipif(sys.platform != "linux", reason="the step runs on Linux only")
def test_the_model_load_test_does_not_start_without_the_profile(tmp_path: Path) -> None:
    done, log = _model_load(tmp_path, profile_loads=False)
    assert done.returncode != 0
    assert "-m pytest" not in log
