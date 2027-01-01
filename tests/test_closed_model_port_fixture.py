"""The closed-model-port fixture gives each launcher case a bounded deadline."""

import runpy
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

FIXTURE = Path(__file__).resolve().parents[1] / "ragon-rs/tests/fixtures/closed_model_port.py"

pytestmark = pytest.mark.skipif(
    sys.platform != "linux" or not shutil.which("cc") or not shutil.which("openssl"),
    reason="the launcher fixture requires Linux, cc, and OpenSSL",
)


@pytest.mark.parametrize(
    ("case", "expected_timeout"),
    [
        ("open-again", 120),
        pytest.param(
            "another",
            900,
            marks=pytest.mark.xfail(
                strict=True, raises=AssertionError, reason="bug #7224: replacement matrix times out"
            ),
        ),
    ],
)
def test_closed_model_port_child_deadline(case, expected_timeout, monkeypatch, tmp_path):
    fixture = runpy.run_path(str(FIXTURE))["fixture"]
    child = [sys.executable, "-c", "pass"]
    timeouts = []
    run = subprocess.run

    def record_timeout(command, **kwargs):
        if command == child:
            timeouts.append(kwargs["timeout"])
        return run(command, **kwargs)

    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(subprocess, "run", record_timeout)
    fixture(case, child, str(tmp_path))
    assert timeouts == [expected_timeout]
