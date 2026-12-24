"""`ragon web start`, `status` and `stop` with a real systemd user manager (tracker #1014, #697).

The manager is one of the test's own: its own runtime folder and HOME, and only the unit folder the
candidate writes to plus systemd's basic targets, so nothing of this machine's user services is seen
or started. The candidate finds it as any user's `systemctl --user` does, through XDG_RUNTIME_DIR.
Accounts are a real accounts service, as the sign-in page needs one.

Gated: RAGON_E2E_RAGON is the candidate binary. RAGON_E2E_REQUIRE=1 turns a missing gate into a failure.
"""

import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from pathlib import Path

import pytest

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore

RAGON = os.environ.get("RAGON_E2E_RAGON", "")
REQUIRED = os.environ.get("RAGON_E2E_REQUIRE") == "1"
MANAGER = Path("/usr/lib/systemd/systemd")
STOCK = Path("/usr/lib/systemd/user")
TARGETS = (
    "basic.target",
    "default.target",
    "exit.target",
    "paths.target",
    "shutdown.target",
    "sockets.target",
    "timers.target",
    "systemd-exit.service",
)

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(sys.platform != "linux", reason="systemd user units are Linux's"),
    pytest.mark.skipif(not RAGON and not REQUIRED, reason="needs RAGON_E2E_RAGON"),
]


def _free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def _until(what, holds, seconds=30.0):
    deadline = time.monotonic() + seconds
    while not holds():
        assert time.monotonic() < deadline, f"not within {seconds:.0f} s: {what}"
        time.sleep(0.1)


def _listening(port: int) -> bool:
    with socket.socket() as s:
        s.settimeout(1)
        return s.connect_ex(("127.0.0.1", port)) == 0


@pytest.fixture
def user(tmp_path):
    assert RAGON and Path(RAGON).is_file(), "RAGON_E2E_REQUIRE=1 but RAGON_E2E_RAGON is no file"
    assert MANAGER.is_file(), "this machine has no systemd user manager"
    store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=lambda _l: None)
    signer = AccountsJwt(tmp_path / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    accounts = AccountsService.server(AccountsOauth(store, signer, log=lambda _l: None), port=0)
    threading.Thread(target=accounts.serve_forever, daemon=True).start()

    home = tmp_path / "home"
    units = home / ".config" / "systemd" / "user"
    units.mkdir(parents=True)
    stock = tmp_path / "stock-units"
    stock.mkdir()
    for name in TARGETS:
        shutil.copy(STOCK / name, stock / name)
    # A socket path has 107 bytes at most, which pytest's own folder can use up.
    runtime = Path(tempfile.mkdtemp(prefix="rws-", dir="/tmp"))
    env = {
        name: value
        for name, value in os.environ.items()
        if name != "DBUS_SESSION_BUS_ADDRESS" and not name.startswith(("XDG_", "SYSTEMD_"))
    }
    env.update(
        HOME=str(home),
        XDG_RUNTIME_DIR=str(runtime),
        SYSTEMD_UNIT_PATH=f"{units}:{stock}",
        RAGON_ACCOUNTS_URL=f"http://127.0.0.1:{accounts.server_address[1]}",
    )
    log = (tmp_path / "manager.log").open("w")
    # A manager needs a control group it may write to, which a login session or a service does not
    # have: the machine's own user manager gives it one. A scope is this very process, so its signals
    # and its exit are the manager's.
    machine = os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}"
    scope = ["systemd-run", "--user", "--scope", "--quiet", "--property=Delegate=yes"]
    inner = [f"{name}={env[name]}" for name in ("XDG_RUNTIME_DIR", "SYSTEMD_UNIT_PATH")]
    own = [str(MANAGER), "--user", "--unit=basic.target", "--log-target=console"]
    manager = subprocess.Popen(
        [*scope, "env", *inner, *own],
        env={**env, "XDG_RUNTIME_DIR": machine},
        stdout=log,
        stderr=log,
    )
    try:
        _until(
            "the test's own systemd user manager answers",
            lambda: manager.poll() is not None or (runtime / "systemd" / "private").exists(),
        )
        assert manager.poll() is None, (tmp_path / "manager.log").read_text()[-3000:]

        def ragon(*args):
            return subprocess.run(
                [RAGON, "web", *args],
                env=env,
                capture_output=True,
                text=True,
                timeout=60,
                check=False,
            )

        yield ragon
    finally:
        # SIGTERM reaches the manager's exit target: every service it runs is stopped first.
        manager.send_signal(signal.SIGTERM)
        try:
            manager.wait(timeout=30)
        except subprocess.TimeoutExpired:
            manager.kill()
            manager.wait()
        log.close()
        accounts.shutdown()
        # The manager keeps a folder nobody may open there, which would keep the rest from going.
        closed = runtime / "systemd" / "inaccessible" / "dir"
        if closed.is_dir():
            closed.chmod(0o700)
        shutil.rmtree(runtime, ignore_errors=True)


def test_the_service_starts_serves_sign_in_stops_and_starts_again(user):
    port = _free_port()

    def started():
        done = user("start", "--port", str(port))
        assert done.returncode == 0, done.stderr
        assert f"http://127.0.0.1:{port}/" in done.stdout
        _until("the web server listens", lambda: _listening(port))
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/signin", timeout=10) as page:
            assert page.status == 200
            text = page.read().decode()
        assert 'id="username"' in text and 'id="password"' in text
        status = user("status")
        assert status.returncode == 0, status.stdout + status.stderr
        assert f"running on port {port} (loopback only), pid " in status.stdout
        return int(status.stdout.split("pid ", 1)[1].split(";", 1)[0])

    first = started()

    stopped = user("stop")
    assert (stopped.returncode, stopped.stdout) == (0, "Stopped the Ragon web server.\n")
    assert not _listening(port)
    assert not Path(f"/proc/{first}").exists()
    status = user("status")
    assert status.returncode == 3
    assert "not running" in status.stdout

    assert started() != first
