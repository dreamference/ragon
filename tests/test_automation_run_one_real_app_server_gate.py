"""The real app-server test skips without a built ragon and fails only under the release gate."""

import os
import subprocess
import sys
from pathlib import Path

import pytest

# The target is Linux-only, so its skip runs before the missing-binary fixture elsewhere.
pytestmark = pytest.mark.skipif(
    sys.platform != "linux", reason="the target scopes the app-server with systemd-run"
)

TARGET = Path(__file__).with_name("test_automation_run_one_real_app_server.py")


def run(gate: bool) -> subprocess.CompletedProcess:
    env = {k: v for k, v in os.environ.items() if k != "RAGON_RELEASE_GATE"}
    env["RAGON_BIN"] = str(Path(__file__).parent / "no-such-dir" / "ragon")
    if gate:
        env["RAGON_RELEASE_GATE"] = "1"
    return subprocess.run(
        [sys.executable, "-m", "pytest", str(TARGET), "-q", "-rs", "-p", "no:cacheprovider"],
        env=env,
        capture_output=True,
        text=True,
        cwd=TARGET.parent.parent,
    )


def test_a_missing_ragon_skips():
    result = run(gate=False)
    assert result.returncode == 0, result.stdout[-800:]
    assert "1 skipped" in result.stdout
    assert "no built ragon" in result.stdout


def test_a_missing_ragon_fails_under_the_release_gate():
    result = run(gate=True)
    assert result.returncode != 0, result.stdout[-800:]
    assert "skipped" not in result.stdout
    assert "no built ragon" in result.stdout
