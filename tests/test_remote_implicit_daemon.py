"""Installed TUI proof for the ordinary local daemon selection in tracker #885."""

import asyncio
import contextlib
import os
import re
import select
import struct
import subprocess
import tempfile
import time
from pathlib import Path

import pytest
from remote_conform import MockModel, Rpc, binary, environment

fcntl = pytest.importorskip("fcntl")
pty = pytest.importorskip("pty")
termios = pytest.importorskip("termios")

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


async def _loaded_threads(socket_path):
    rpc = await Rpc.attach_unix(socket_path)
    try:
        await rpc.initialize()
        result = await rpc.call("thread/loaded/list", {})
        return set(result["result"]["data"])
    finally:
        await rpc.close()


def loaded_threads(socket_path):
    return asyncio.run(_loaded_threads(socket_path))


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
            yield path, env, project, config, control, model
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
    path, env, project, config, control, _ = installed_session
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
            os.write(second, b"/resume")
            wait_for_text(second, b"/resume")
            os.write(second, b"\r")
            wait_for_text(second, first_prompt.encode())


def test_a_daemon_on_a_flat_install_restarts(installed_session):
    path, env, project, config, control, _ = installed_session
    write_settings(config, switch=True)
    pid_file = config.parent / "app-server-daemon" / "daemon.pid"
    with tui(path, env, project, "thread before the restart") as first:
        wait_for_text(first, REPLY)
        owner = pid_file.read_bytes()
    restarted = subprocess.run(
        [path, "app-server", "daemon", "restart"],
        cwd=project,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        timeout=60,
        check=False,
    )
    assert restarted.returncode == 0, restarted.stderr
    assert pid_file.read_bytes() != owner
    assert not (config.parent / "packages" / "app-server-daemon" / "current").exists()
    recovered = loaded_threads(control)  # the daemon reloads the threads it was stopped with
    with tui(path, env, project, "thread after the restart") as second:
        wait_for_text(second, REPLY)
        assert loaded_threads(control) - recovered, "the second launch did not reach the daemon"


def scope_of(model, prompt):
    """The share-scope header of the first model request whose body carries `prompt`."""
    for head, body in zip(model.heads, model.requests, strict=True):
        found = re.search(rb"(?im)^x-ragon-share-scope:\s*(\S+)", head)
        if found and prompt.encode() in body:
            return found[1]
    raise AssertionError(f"no scoped model request for {prompt!r}")


def test_each_repository_keeps_its_share_scope_on_one_daemon(installed_session):
    path, env, project, config, control, model = installed_session
    other = project.parent / "other"
    other.mkdir()
    for repository, name in ((project, "alpha"), (other, "beta")):
        for args in (
            ["init", "-q"],
            ["remote", "add", "origin", f"https://example.com/{name}.git"],
        ):
            subprocess.run(["git", *args], cwd=repository, env=env, check=True)
    write_settings(config, switch=True)
    with config.open("a", encoding="utf-8") as settings:
        settings.write(f'[projects."{other}"]\ntrust_level = "trusted"\n')
    with tui(path, env, project, "alpha repository prompt") as first:
        wait_for_text(first, REPLY)
        with tui(path, env, other, "beta repository prompt") as second:
            wait_for_text(second, REPLY)
            assert len(loaded_threads(control)) == 2
    assert scope_of(model, "alpha repository prompt") != scope_of(model, "beta repository prompt")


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
    path, env, project, config, control, _ = installed_session
    write_settings(config, switch=switch, daemon=daemon)
    (config.parent / "isolated.config.toml").write_text("", encoding="utf-8")
    with tui(path, env, project, *args, "embedded thread") as terminal:
        wait_for_text(terminal, REPLY)
        assert not control.exists(), "an excluded launch created the daemon control socket"
