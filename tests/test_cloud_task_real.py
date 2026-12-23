"""A cloud task through the shipped worker, image and binary (tracker #1337).

tests/cloud_task_real_probe.py does the run in a process of its own, with the account's real home:
rootless podman needs it, and the suite's guards would replace it. It needs podman and a Linux `ragon`
in RAGON_BIN; without them the test skips and says so. RAGON_REQUIRE_CLOUD_TASK=1 makes that a failure.
"""

import json
import os
import pwd
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

PROBE = Path(__file__).with_name("cloud_task_real_probe.py")
REQUIRED = os.environ.get("RAGON_REQUIRE_CLOUD_TASK") == "1"


def missing():
    """Why the real run cannot be made here, or None."""
    if not sys.platform.startswith("linux"):
        return "a cloud task's container runs on Linux only"
    if shutil.which("podman") is None:
        return "podman is not installed"
    if not Path(os.environ.get("RAGON_BIN", "")).is_file():
        return "RAGON_BIN names no built ragon"
    return None


@pytest.fixture(scope="module")
def real_task():
    reason = missing()
    if reason is not None:
        assert not REQUIRED, reason
        pytest.skip(reason)
    environment = {**os.environ, "HOME": pwd.getpwuid(os.getuid()).pw_dir}
    environment.setdefault("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}")
    done = subprocess.run(
        [sys.executable, str(PROBE)],
        env=environment,
        capture_output=True,
        text=True,
        timeout=600,
        check=False,
    )
    assert done.returncode == 0, done.stderr[-3000:]
    return json.loads(done.stdout.splitlines()[-1])


@pytest.mark.xfail(strict=True, reason="bug #1337: no cloud task can complete on a Linux node")
def test_a_task_completes_and_its_diff_comes_back(real_task):
    assert (real_task["status"], real_task["error"]) == ("completed", None), real_task
    assert "+++ b/done.txt\n@@ -0,0 +1 @@\n+done\n" in real_task["diff"]
    assert real_task["turns"][-1] == {"role": "assistant", "text": "Finished.\n"}
