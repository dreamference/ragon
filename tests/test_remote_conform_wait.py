"""The conformance harness around the app-server, without a Codex or Ragon binary (T4, T12 t4, t6, t9).

The app-server probes the mock's port before it listens, while `app_server` blocks the caller's loop:
the wait leaves the mock model able to answer. And it listens on a short socket of its own that the
`--listen` path only links to, so it comes up under a path too long for the gate to dial: the gated
runs attach whatever the length of pytest's folder. Stand-in servers do exactly that much.
"""

import asyncio
import shutil
import socket
import sys
import tempfile
from pathlib import Path

import pytest
from remote_conform import MockModel, app_server
from remote_conform_runs import gated
from test_model_gate_session_ws import quiet, signed_in  # noqa: F401 - fixtures
from test_remote_conform_t2_t10 import _gate_run

STAND_IN = """
import socket, sys
from pathlib import Path
port, ready = int(sys.argv[1]), Path(sys.argv[3])
with socket.create_connection(("127.0.0.1", port), timeout=3) as probe:
    probe.sendall(b"GET /v1/models HTTP/1.1\\r\\nHost: x\\r\\n\\r\\n")
    probe.settimeout(3)
    if not probe.recv(1):
        sys.exit(1)
ready.write_text("up")
"""


def test_the_wait_lets_the_mock_model_answer_the_servers_probe(tmp_path):
    script = tmp_path / "stand_in.py"
    script.write_text(STAND_IN, encoding="utf-8")
    ready = tmp_path / "ready"

    async def run():
        model = await MockModel().start()
        try:
            with app_server(
                str(model.port), tmp_path, str(ready),
                wait_for=ready.exists, timeout=60, prefix=(sys.executable, str(script)),
            ):  # fmt: skip
                return ready.exists()
        finally:
            await model.stop()

    assert asyncio.run(run())


# Codex's way with `--listen unix://PATH`: the socket has a short path, PATH is a link to it.
LINKED_SOCKET = """#!{python}
import base64, hashlib, socket, sys
from pathlib import Path
listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
listener.bind({short!r})
listener.listen()
Path(sys.argv[-1].removeprefix("unix://")).symlink_to({short!r})
while True:
    peer, _ = listener.accept()
    head = b""
    while b"\\r\\n\\r\\n" not in head:
        head += peer.recv(4096)
    fields = dict(line.split(b": ", 1) for line in head.split(b"\\r\\n")[1:] if b": " in line)
    key = {{name.lower(): value for name, value in fields.items()}}[b"sec-websocket-key"]
    accept = hashlib.sha1(key + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11").digest()
    peer.sendall(
        b"HTTP/1.1 101 Switching Protocols\\r\\nUpgrade: websocket\\r\\nConnection: Upgrade\\r\\n"
        b"Sec-WebSocket-Accept: " + base64.b64encode(accept) + b"\\r\\n\\r\\n"
    )
"""


@pytest.fixture
def linked_app_server(tmp_path):
    """A stand-in app-server that comes up under a `--listen` path of any length."""
    folder = Path(tempfile.mkdtemp(prefix="as-", dir="/tmp"))
    script = tmp_path / "ragon"
    script.write_text(
        LINKED_SOCKET.format(python=sys.executable, short=str(folder / "real.sock")),
        encoding="utf-8",
    )
    script.chmod(0o700)
    yield str(script)
    shutil.rmtree(folder)


@pytest.mark.skipif(not hasattr(socket, "AF_UNIX"), reason="the app-server has no Unix socket here")
@pytest.mark.parametrize("run", ["gated", "front door"])
def test_a_gated_run_attaches_from_a_folder_longer_than_a_socket_path(
    tmp_path,
    quiet,  # noqa: F811
    signed_in,  # noqa: F811
    linked_app_server,
    run,
):
    """The release gate's TMPDIR made the path 109 bytes: every attach got 502 (tracker #5115)."""
    deep = tmp_path / ("d" * 120)
    (deep / "gate").mkdir(parents=True)

    async def attached(attach, _home, _model):
        return (await attach()) is not None

    async def scripted(rpc, _home):
        return rpc is not None

    if run == "gated":
        assert asyncio.run(gated(linked_app_server, deep, attached))
    else:
        assert asyncio.run(_gate_run(linked_app_server, deep, scripted))
