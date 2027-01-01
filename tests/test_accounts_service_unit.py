"""The accounts service under a real service manager: started, stopped, started again, and off (#6890).

`systemd --user` runs in a home, process and network namespace of its own (bubblewrap), so the shipped unit
keeps its name and port and no service of this machine is touched. The commands are `ragon-admin server
start` and `server stop`, whole; Docker, the engine and the GPU are stand-ins (tests/server_command.py).
Linux only. Gated like tests/test_accounts_restart_and_outage.py.
"""

import json
import os
import subprocess
import sys
from contextlib import ExitStack
from pathlib import Path

import pytest

from tests.live_node import NEEDS_RAGON, REPO, short_folder
from tests.test_accounts_page_browser import REQUIRED

pytestmark = NEEDS_RAGON
BWRAP = "/usr/bin/bwrap"
MANAGER = "/usr/lib/systemd/systemd"
SERVICE = ["-m", "dreamference.accounts.accounts_service"]


@pytest.fixture
def seen():
    """What each step left, from accounts_unit_session.py in its namespace."""
    # Without a login session (ssh) XDG_RUNTIME_DIR may be unset; the folder is there all the same.
    runtime = os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{getattr(os, 'getuid', int)()}"
    if sys.platform != "linux" or not (
        Path(BWRAP).exists() and Path(MANAGER).exists() and Path(runtime).is_dir()
    ):
        message = "needs Linux, bubblewrap and a session of systemd"
        pytest.fail(message) if REQUIRED and sys.platform == "linux" else pytest.skip(message)
    # A scope with a control group of its own, which the inner service manager may divide.
    scope = ["systemd-run", "--user", "--scope", "--quiet", "--property=Delegate=yes"]
    apart = [BWRAP, "--ro-bind", "/", "/", "--dev", "/dev", "--unshare-net", "--unshare-pid"]
    apart += ["--die-with-parent", "--proc", "/proc", "--tmpfs", "/run/user"]
    apart += ["--bind", "/sys/fs/cgroup", "/sys/fs/cgroup"]
    with ExitStack() as stack:
        folder = short_folder(stack)
        session = [sys.executable, "-m", "tests.accounts_unit_session", str(folder)]
        try:
            done = subprocess.run(
                [*scope, *apart, "--bind", str(folder), str(folder), *session],
                cwd=REPO,
                env={
                    **os.environ,
                    "XDG_RUNTIME_DIR": runtime,
                    "PYTHONPATH": f"{REPO}:{REPO / 'tests'}",
                },
                capture_output=True,
                text=True,
                timeout=240,
            )
        finally:
            # The manager keeps a folder nobody may open there, which would keep the rest from going.
            closed = folder / "run" / "systemd" / "inaccessible" / "dir"
            if closed.is_dir():
                closed.chmod(0o700)
    assert done.returncode == 0, done.stderr[-3000:]
    return json.loads(done.stdout.strip().splitlines()[-1])


def test_the_unit_stops_and_starts_again_with_the_same_person_signed_in(seen):
    up = {"exit": 0, "unit": "active", "listens": True, "command": SERVICE}
    assert seen["started"] == up
    assert seen["me"][0] == 200 and seen["me"][1]["username"] == "alice"
    down = {"exit": 0, "unit": "inactive", "listens": False, "command": []}
    assert seen["stopped"] == down, "`server stop` left the accounts service"
    assert "The primary did not answer." in seen["status while stopped"]
    assert seen["started again"] == up, "another role or command after the restart"
    assert seen["me again"] == seen["me"]
    assert "unreachable" not in seen["status again"] and "alice" in seen["status again"]
    assert seen["answer"] == "done"
    assert seen["accounts off"] == down, "`server start` started the accounts service, which is off"
    assert seen["answer without accounts"] == "done"
