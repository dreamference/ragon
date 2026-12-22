"""Release gate for the admin CLI and the built app-server daemon."""

import asyncio
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

import pytest
from remote_conform import MockModel, environment, write_config

pytestmark = pytest.mark.installed_binary

# CI supplies an already built binary. Bypass provisioning in the checkout but
# keep the real entry point, executable discovery, and all lifecycle commands.
ADMIN = (
    "from dreamference.runner import CodexInstaller; "
    "from dreamference.cli import main; "
    "CodexInstaller.install_if_missing = classmethod(lambda cls: True); "
    "main()"
)


@pytest.fixture
def daemon():
    artifact = os.environ.get("RAGON_DAEMON_TEST_BINARY")
    if artifact is None:
        pytest.skip("set RAGON_DAEMON_TEST_BINARY to the built ragon")
    binary = Path(artifact).resolve()
    assert binary.is_file() and os.access(binary, os.X_OK), "expected an executable Ragon build"

    # The daemon's control socket must fit within the Unix socket path limit.
    with tempfile.TemporaryDirectory(prefix="ragon-d-", dir="/tmp") as directory:
        home = Path(directory)
        model = asyncio.run(MockModel().start())
        try:
            env = environment(home, model.port)
            env["PYTHONPATH"] = str(Path(__file__).resolve().parents[1])
            write_config(home, model.port)
            state = home / "codex" / "app-server-daemon"
            state.mkdir()
            (state / "settings.json").write_text(
                '{"remoteControlEnabled":false,"updater":{"autoUpdateEnabled":false}}',
                encoding="utf-8",
            )
            installed = home / ".local/share/dreamference/ragon/bin/ragon"
            installed.parent.mkdir(parents=True)
            installed.symlink_to(binary)

            def run(*args):
                return subprocess.run(
                    args,
                    env=env,
                    cwd=home,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    text=True,
                    timeout=90,
                    check=False,
                )

            def admin(action):
                return run(sys.executable, "-c", ADMIN, "codex", action)

            def native(action):
                return run(binary, "app-server", "daemon", action)

            # Select the daemon package explicitly so start never downloads or installs one.
            backend = home / "codex/packages/app-server-daemon/current/bin/codex"
            backend.parent.mkdir(parents=True)
            try:
                yield admin, native, backend, binary
            finally:
                native("stop")
        finally:
            asyncio.run(model.stop())


def test_codex_start_and_stop_real_daemon(daemon):
    admin, native, backend, binary = daemon
    backend.symlink_to(binary)
    assert native("version").returncode != 0

    started = admin("start")
    assert started.returncode == 0, started.stderr
    assert "daemon started." in started.stdout
    probe = native("version")
    assert probe.returncode == 0, probe.stderr
    reply = json.loads(probe.stdout)
    assert reply["status"] == "running"
    assert reply["appServerVersion"]

    stopped = admin("stop")
    assert stopped.returncode == 0, stopped.stderr
    assert native("version").returncode != 0, "daemon still answers after codex stop"


def test_codex_failed_start_does_not_report_success(daemon):
    admin, _, _, _ = daemon
    # The selected package exists but is missing its daemon executable.
    failed = admin("start")
    assert "daemon started." not in failed.stdout
    assert failed.returncode != 0
    assert "daemon did not start" in failed.stdout
    assert "daemon executable not found" in failed.stderr
