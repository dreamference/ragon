"""End to end: a remote session, `ragon --remote ws://...`, against a real `ragon app-server`.

Both sides are the built binary: the server is `ragon app-server --listen ws://127.0.0.1:PORT
--ws-auth capability-token`, the client is the real terminal UI (`ragon --remote ... --remote-auth-token-env`)
run on a pseudo-terminal. No stand-in app-server, no scripted socket: the client is judged by what the
real server lets it do (stay attached and draw the session screen, or be refused with a 401).

Run with RAGON_E2E_RAGON=<built ragon>; skips without it, fails when RAGON_E2E_REQUIRE=1.
"""

import base64
import fcntl
import os
import pty
import select
import socket
import struct
import subprocess
import termios
import time
import urllib.request
from pathlib import Path

import pytest

RAGON = os.environ.get("RAGON_E2E_RAGON", "")
TOKEN = "e2e-capability-token-0123456789abcdef"


@pytest.fixture()
def server(tmp_path):
    if not RAGON or not Path(RAGON).is_file():
        if os.environ.get("RAGON_E2E_REQUIRE") == "1":
            pytest.fail("RAGON_E2E_RAGON does not name a built ragon")
        pytest.skip("RAGON_E2E_RAGON does not name a built ragon")
    home = tmp_path / "home"
    home.mkdir()
    token_file = tmp_path / "token"
    token_file.write_text(TOKEN)
    token_file.chmod(0o600)
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    env = {**os.environ, "HOME": str(home), "CODEX_HOME": str(home / ".ragon"), "TERM": "xterm"}
    log = open(tmp_path / "server.log", "w")
    proc = subprocess.Popen(
        [RAGON, "app-server", "--listen", f"ws://127.0.0.1:{port}", "--ws-auth", "capability-token", "--ws-token-file", str(token_file)],
        env=env, stdout=log, stderr=subprocess.STDOUT,
    )
    for _ in range(150):
        try:
            if urllib.request.urlopen(f"http://127.0.0.1:{port}/readyz", timeout=1).status == 200:
                break
        except OSError:
            time.sleep(0.2)
    else:
        proc.kill()
        pytest.fail("the app-server never became ready: " + (tmp_path / "server.log").read_text()[-600:])
    yield {"port": port, "env": env, "log": tmp_path / "server.log"}
    proc.terminate()
    proc.wait(timeout=15)
    log.close()


def attach(server, token, seconds=6):
    """Runs `ragon --remote` on a pseudo-terminal for `seconds`; (exit code or None while attached, screen bytes)."""
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
    proc = subprocess.Popen(
        [RAGON, "--remote", f"ws://127.0.0.1:{server['port']}", "--remote-auth-token-env", "E2E_REMOTE_TOKEN"],
        env={**server["env"], "E2E_REMOTE_TOKEN": token}, stdin=slave, stdout=slave, stderr=slave, close_fds=True,
    )
    os.close(slave)
    out = b""
    end = time.time() + seconds
    while time.time() < end and proc.poll() is None:
        ready, _, _ = select.select([master], [], [], 0.3)
        if ready:
            try:
                out += os.read(master, 65536)
            except OSError:
                break
    try:
        # The terminal closing under a client that has exited ends the read loop before the exit is seen.
        code = proc.wait(timeout=5) if proc.poll() is None and time.time() < end else proc.poll()
    except subprocess.TimeoutExpired:
        code = None
    if code is None:
        proc.kill()
        proc.wait(timeout=10)
    os.close(master)
    return code, out


def upgrade(port, token=None):
    """The first line of the server's answer to a WebSocket upgrade, with or without the bearer token."""
    request = (
        f"GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
        f"Sec-WebSocket-Key: {base64.b64encode(os.urandom(16)).decode()}\r\nSec-WebSocket-Version: 13\r\n"
        + (f"Authorization: Bearer {token}\r\n" if token else "")
        + "\r\n"
    )
    with socket.create_connection(("127.0.0.1", port), timeout=10) as s:
        s.sendall(request.encode())
        return s.recv(4096).decode(errors="replace").split("\r\n")[0]


def test_the_server_refuses_an_upgrade_without_the_token_and_accepts_it_with(server):
    assert " 401 " in upgrade(server["port"])
    assert " 401 " in upgrade(server["port"], "wrong-token")
    assert " 101 " in upgrade(server["port"], TOKEN)


def test_ragon_remote_attaches_to_the_real_app_server_and_stays_up(server):
    code, screen = attach(server, TOKEN)
    assert code is None, f"the client left with {code}: {screen[-400:]!r}"
    assert b"failed to connect" not in screen and len(screen) > 200, screen[-400:]


def test_ragon_remote_with_the_wrong_token_is_refused_and_says_why(server):
    code, screen = attach(server, "not-the-token", seconds=20)
    assert code not in (None, 0), screen[-400:]
    assert b"401 Unauthorized" in screen, screen[-400:]
