"""The accounts service under a real service manager: started, stopped, started again, and off (#6890).

`systemd --user` runs in a home, process and network namespace of its own (bubblewrap), so the shipped unit
keeps its name and port and no service of this machine is touched. What `ragon-admin server start` and
`server stop` run for the accounts service is run here; the model server they also start is a stand-in.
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
    apart = [BWRAP, "--dev-bind", "/", "/", "--unshare-net", "--unshare-pid", "--die-with-parent"]
    apart += ["--proc", "/proc", "--tmpfs", "/run/user"]
    with ExitStack() as stack:
        folder = short_folder(stack)
        session = [sys.executable, "-m", "tests.accounts_unit_session", str(folder)]
        done = subprocess.run(
            [*scope, *apart, *session],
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
        # The manager keeps a folder nobody may open there, which would keep the rest from going.
        closed = folder / "run" / "systemd" / "inaccessible" / "dir"
        if closed.is_dir():
            closed.chmod(0o700)
    assert done.returncode == 0, done.stderr[-3000:]
    return json.loads(done.stdout.strip().splitlines()[-1])


def test_the_unit_stops_and_starts_again_with_the_same_person_signed_in(seen):
    up = {"said": "True", "unit": "active", "listens": True, "command": SERVICE}
    assert seen["started"] == up
    assert seen["me"][0] == 200 and seen["me"][1]["username"] == "alice"
    assert seen["stopped"] == {"said": "True", "unit": "inactive", "listens": False, "command": []}
    assert "Signed in as alice" in seen["status while stopped"]
    assert "(authentication server unreachable)" in seen["status while stopped"]
    assert seen["started again"] == up, "another role or command after the restart"
    assert seen["me again"] == seen["me"]
    assert "unreachable" not in seen["status again"] and "alice" in seen["status again"]
    assert seen["answer"] == "done"
    assert seen["accounts off"] == {
        "said": "False", "unit": "inactive", "listens": False, "command": [],
    }  # fmt: skip
