"""Installed TUI proof for the ordinary local daemon selection in tracker #885."""

import asyncio
import contextlib
import fcntl
import json
import os
import pty
import select
import struct
import subprocess
import tempfile
import termios
import time
from pathlib import Path

import pytest
from remote_conform import MockModel, binary, environment
from websockets.sync.client import unix_connect

pytestmark = pytest.mark.installed_binary
REPLY = b"shared daemon fixture reply"


@contextlib.contextmanager
def tui(path, env, cwd, *args):
    controller, terminal = pty.openpty()
    process = None
    try:
        fcntl.ioctl(terminal, termios.TIOCSWINSZ, struct.pack("HHHH", 45, 120, 0, 0))
        process = subprocess.Popen(
            [path, "--no-alt-screen", *args],
            cwd=cwd,
            env=env,
            stdin=terminal,
            stdout=terminal,
            stderr=terminal,
        )
        os.close(terminal)
        terminal = None
        yield controller
    finally:
        if terminal is not None:
            os.close(terminal)
        if process is not None and process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
        os.close(controller)


def wait_for_text(controller, expected):
    output = bytearray()
    deadline = time.monotonic() + 40
    while expected not in output:
        remaining = max(0, deadline - time.monotonic())
        if not select.select([controller], [], [], remaining)[0]:
            break
        try:
            chunk = os.read(controller, 16384)
        except OSError:
            break
        if not chunk:
            break
        output.extend(chunk)
    assert expected in output, bytes(output[-2400:])


def loaded_threads(socket_path):
    with unix_connect(str(socket_path), uri="ws://localhost/") as stream:
        requests = (
            {
                "id": 1,
                "method": "initialize",
                "params": {"clientInfo": {"name": "daemon-proof", "version": "0"}},
            },
            {"method": "initialized"},
            {"id": 2, "method": "thread/loaded/list"},
        )
        for request in requests:
            stream.send(json.dumps(request))
        while True:
            message = json.loads(stream.recv(timeout=8))
            if message.get("id") == 2:
                return set(message["result"]["data"])


def stop_daemon(path, env, project, config):
    if (config.parent / "app-server-daemon" / "daemon.pid").exists():
        stopped = subprocess.run(
            [path, "app-server", "daemon", "stop"],
            cwd=project,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=30,
            check=False,
        )
        assert stopped.returncode == 0, stopped.stderr


@pytest.fixture
def installed_session():
    path = binary("ragon")
    # Keep the Unix socket path below the AF_UNIX limit independently of pytest's base temp.
    with asyncio.Runner() as loop, tempfile.TemporaryDirectory(prefix="r885-") as root:
        model = loop.run(MockModel(REPLY.decode()).start())
        home = Path(root)
        project = home / "project"
        project.mkdir()
        env = environment(home, model.port)
        env["TERM"] = "xterm-256color"
        config = home / "codex" / "config.toml"
        control = config.parent / "app-server-control" / "app-server-control.sock"
        try:
            yield path, env, project, config, control
        finally:
            try:
                stop_daemon(path, env, project, config)
            finally:
                loop.run(model.stop())


def write_settings(config, *, switch=None, daemon=None):
    text = f'[projects."{config.parent.parent / "project"}"]\ntrust_level = "trusted"\n[features]\n'
    if switch is not None:
        text += f"remote_sessions = {str(switch).lower()}\n"
    if daemon is not None:
        text += f"daemon_auto_start = {str(daemon).lower()}\n"
    config.write_text(text, encoding="utf-8")


def test_two_ordinary_tuis_share_the_managed_daemon(installed_session):
    path, env, project, config, control = installed_session
    write_settings(config, switch=True)
    pid_file = config.parent / "app-server-daemon" / "daemon.pid"
    first_prompt = "first shared thread"
    with tui(path, env, project, first_prompt) as first:
        wait_for_text(first, REPLY)
        assert control.is_socket(), "ordinary launch did not create the daemon control socket"
        owner = pid_file.read_bytes()
        first_threads = loaded_threads(control)
        assert len(first_threads) == 1
        with tui(path, env, project, "second shared thread") as second:
            wait_for_text(second, REPLY)
            assert pid_file.read_bytes() == owner
            both_threads = loaded_threads(control)
            assert first_threads < both_threads
            assert len(both_threads) == 2
            os.write(second, b"/resume\r")
            wait_for_text(second, first_prompt.encode())


@pytest.mark.parametrize(
    ("switch", "daemon", "args"),
    [
        (None, None, ()),
        (False, None, ()),
        (True, None, ("--no-daemon",)),
        (True, None, ("-cmodel_provider=ragon",)),
        (True, None, ("--profile", "isolated")),
        (True, False, ()),
    ],
    ids=["unset", "off", "no-daemon", "caller-config", "profile", "daemon-auto-start-off"],
)
def test_interactive_launch_remains_embedded(installed_session, switch, daemon, args):
    path, env, project, config, control = installed_session
    write_settings(config, switch=switch, daemon=daemon)
    (config.parent / "isolated.config.toml").write_text("", encoding="utf-8")
    with tui(path, env, project, *args, "embedded thread") as terminal:
        wait_for_text(terminal, REPLY)
        assert not control.exists(), "an excluded launch created the daemon control socket"
