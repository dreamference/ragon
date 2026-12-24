"""A session attach through the gate's container, as the container sees the host (tracker #2085).

The gate runs in a container: it has only the variables and the folders its `docker run` names. These
tests read both from `ModelGate.run_command`, start what `server start` installs for systemd, and
send the upgrade a bare `ragon --remote` sends. The app-server is a stand-in on the host's socket,
behind the link Codex makes there.
"""

import asyncio
import shlex
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import pytest
from test_model_gate_session_ws import TEXT, AppServer, attach, frame, read_frame
from test_model_gate_session_ws import quiet as quiet
from test_model_gate_session_ws import signed_in as signed_in

from dreamference.runner.codex_installer import CodexInstaller
from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.model_gate_service import ModelGateService

REPO = Path(__file__).resolve().parents[1]
SOCKET_ENV = "RAGON_APP_SERVER_SOCKET"
START_LIMIT_S = 20.0

pytestmark = pytest.mark.skipif(
    not sys.platform.startswith("linux"),
    reason="the gate's container and its systemd user units are Linux-only",
)


@pytest.fixture
def node(monkeypatch):
    """A node with a launcher and systemd, its folders short enough for a Unix socket's path."""
    root = Path(tempfile.mkdtemp(prefix="mg", dir="/tmp"))
    (root / "run").mkdir(mode=0o700)
    calls: list[tuple[str, ...]] = []
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(root / "run"))
    monkeypatch.setattr(model_gate, "GATE_DIR", root / "gate")
    monkeypatch.setattr(
        ModelGate, "app_server_daemon_dir", classmethod(lambda cls: root / "daemon")
    )
    monkeypatch.setattr(
        CodexInstaller, "get_codex_executable", classmethod(lambda cls: "/opt/ragon")
    )
    monkeypatch.setattr(model_gate.shutil, "which", lambda name: f"/usr/bin/{name}")
    monkeypatch.setattr(ModelGate, "systemctl", classmethod(lambda cls, *a: calls.append(a) or 0))
    yield root, calls
    shutil.rmtree(root)


def values(command: list[str], flag: str) -> list[str]:
    return [command[i + 1] for i, word in enumerate(command[:-1]) if word == flag]


def container_socket(command: list[str], monkeypatch) -> str | None:
    """The host file behind the socket the service finds with the container's variables and mounts."""
    with monkeypatch.context() as inside:
        for name in (SOCKET_ENV, "XDG_RUNTIME_DIR"):
            inside.delenv(name, raising=False)
        for pair in values(command, "-e"):
            inside.setenv(*pair.split("=", 1))
        named = ModelGateService.default_app_server_socket()
    if named is None:
        return None
    mounts = [value.split(":")[:2] for value in values(command, "-v")]
    # The deepest mount wins, as in the container.
    for source, target in sorted(mounts, key=lambda pair: len(pair[1]), reverse=True):
        if Path(named).is_relative_to(target):
            return str(Path(source) / Path(named).relative_to(target))
    return None


def helper_units() -> dict[str, list[str]]:
    """The units `server start` wrote beside the app-server's own, each with its command line."""
    folder = Path.home() / ".config" / "systemd" / "user"
    found = {}
    for unit in folder.glob("*.service"):
        if unit.name == model_gate.APP_SERVER_UNIT:
            continue
        line = next(x for x in unit.read_text(encoding="utf-8").splitlines() if "ExecStart=" in x)
        words = shlex.split(line.removeprefix("ExecStart="))
        found[unit.name] = [w.replace("%%", "%").replace("$$", "$") for w in words]
    return found


async def answers(path: str) -> None:
    """Waits until a started helper listens on `path`."""
    async with asyncio.timeout(START_LIMIT_S):
        while True:
            try:
                _, writer = await asyncio.open_unix_connection(path)
            except OSError:
                await asyncio.sleep(0.05)
            else:
                writer.close()
                return


async def through_the_gate(root: Path, socket: str | None, body):
    """Runs `body(port, app, start)` against a gate that knows only the container's socket."""
    host_socket = ModelGate.app_server_socket()
    app = AppServer(root / "daemon" / "real.sock")
    await app.start()
    host_socket.symlink_to(app.path)  # Codex's `--listen unix://PATH` leaves a link at PATH.
    gate = ModelGateService(("127.0.0.1", 0), ("127.0.0.1", 9), str(root / "gate"))
    gate.app_server_socket = socket
    port = await gate.start()
    helpers: list[subprocess.Popen] = []

    async def start() -> None:
        for command in helper_units().values():
            helpers.append(subprocess.Popen(command, cwd=REPO))
        if socket and helpers:
            await answers(socket)

    try:
        return await asyncio.wait_for(body(port, app, start), 3 * START_LIMIT_S)
    finally:
        for helper in helpers:
            helper.terminate()
            helper.wait(10)
        gate.server.close()
        await app.stop()


async def echo(port: int) -> tuple[bytes, tuple[int, bytes] | None]:
    """Attaches and sends one message: the answer's status line, and what came back after a 101."""
    reader, writer, head = await attach(port)
    try:
        if b" 101 " not in head:
            return head.split(b"\r\n", 1)[0], None
        writer.write(frame(TEXT, b"hello", masked=True))
        await writer.drain()
        return head.split(b"\r\n", 1)[0], await read_frame(reader)
    finally:
        writer.close()


OPENED = (b"HTTP/1.1 101 Switching Protocols", (TEXT, b"hello"))


def test_an_attach_opens_a_session_from_inside_the_gates_container(
    node, monkeypatch, quiet, signed_in
):
    root, _ = node
    command = ModelGate.run_command(8000, "image")
    assert ModelGate.start_app_server(8000)

    async def body(port, app, start):
        await start()
        return await echo(port), len(app.heads)

    told = asyncio.run(through_the_gate(root, container_socket(command, monkeypatch), body))
    assert told == (OPENED, 1)


def test_after_a_reboot_the_running_gate_reaches_the_app_server_once_it_is_up(
    node, monkeypatch, quiet, signed_in
):
    # Docker starts the gate before the user's units. The socket's file of the last boot is still
    # there (the folder is on disk), and nothing listens on it.
    root, _ = node
    command = ModelGate.run_command(8000, "image")
    assert ModelGate.start_app_server(8000)
    socket = container_socket(command, monkeypatch)
    assert socket is not None

    async def body(port, app, start):
        stale = await asyncio.start_unix_server(lambda r, w: None, socket)
        Path(socket).rename(socket + ".kept")  # so that closing cannot remove it
        stale.close()
        Path(socket + ".kept").rename(socket)
        early = await echo(port)
        await start()
        return early, await echo(port)

    early, late = asyncio.run(through_the_gate(root, socket, body))
    assert early == (b"HTTP/1.1 502 Bad Gateway", None)
    assert late == OPENED
    assert Path(socket).stat().st_mode & 0o777 == 0o600


def test_an_app_server_that_is_down_is_still_answered_502(node, monkeypatch, quiet, signed_in):
    root, _ = node
    command = ModelGate.run_command(8000, "image")
    assert ModelGate.start_app_server(8000)

    async def body(port, app, start):
        await start()
        Path(ModelGate.app_server_socket()).unlink()
        down = await echo(port)
        ModelGate.app_server_socket().symlink_to(app.path)
        return down, await echo(port)

    down, up = asyncio.run(through_the_gate(root, container_socket(command, monkeypatch), body))
    assert down == (b"HTTP/1.1 502 Bad Gateway", None)
    assert up == OPENED


def test_the_relay_is_enabled_and_an_unchanged_one_is_not_restarted(node):
    _, calls = node
    assert ModelGate.start_app_server(8000)
    (unit,) = helper_units()
    assert ("enable", unit) in calls and ("restart", unit) in calls
    calls.clear()
    assert ModelGate.start_app_server(8000)
    assert ("start", unit) in calls and ("restart", unit) not in calls


def test_without_a_launcher_the_container_is_told_of_no_socket(node, monkeypatch):
    monkeypatch.setattr(CodexInstaller, "get_codex_executable", classmethod(lambda cls: None))
    command = ModelGate.run_command(8000, "image")
    assert not any(SOCKET_ENV in word for word in command)


def test_without_the_writable_folder_the_container_is_told_of_no_socket(node, monkeypatch):
    monkeypatch.setattr(ModelGate, "runtime_mounts", classmethod(lambda cls: []))
    command = ModelGate.run_command(8000, "image")
    assert not any(SOCKET_ENV in word for word in command)
