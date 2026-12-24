"""End to end: a remote session, `ragon --remote ws://...`, against a real `ragon app-server`.

Both sides are the built binary: the server is `ragon app-server --listen ws://{LOOPBACK}:PORT
--ws-auth capability-token`, the client is the real terminal UI (`ragon --remote ... --remote-auth-token-env`)
run on a pseudo-terminal. No stand-in app-server, no scripted socket: the client is judged by what the
real server lets it do (stay attached and draw the session screen, or be refused with a 401).

Run with RAGON_E2E_RAGON=<built ragon>; skips without it, fails when RAGON_E2E_REQUIRE=1.
"""

import base64
import json
import os
import secrets
import select
import socket
import struct
import subprocess
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from ipaddress import IPv4Address
from pathlib import Path

import pytest

if os.name != "posix":
    pytest.skip("requires a POSIX pseudo-terminal", allow_module_level=True)

import fcntl
import pty
import termios

RAGON = os.environ.get("RAGON_E2E_RAGON", "")
LOOPBACK = str(IPv4Address(socket.INADDR_LOOPBACK))


def _write_token(path):
    token = secrets.token_urlsafe(32)
    with os.fdopen(os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600), "w") as stream:
        stream.write(token)
    return token


def _wait_for_server(port, log):
    for _ in range(150):
        try:
            with urllib.request.urlopen(f"http://{LOOPBACK}:{port}/readyz", timeout=1) as response:
                status = response.status
        except OSError:
            status = None
        if status == 200:
            return
        time.sleep(0.2)
    pytest.fail("the app-server never became ready: " + log.read_text()[-600:])


class _Models(BaseHTTPRequestHandler):
    """The model server the app-server asks for its model; no test here sends a turn."""

    def do_GET(self):
        found = self.path.startswith("/v1/models")
        model = {"id": "fixture", "object": "model", "owned_by": "ragon", "max_model_len": 32768}
        body = json.dumps({"object": "list", "data": [model]} if found else {}).encode()
        self.send_response(200 if found else 404)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


@pytest.fixture()
def model_server():
    with ThreadingHTTPServer((LOOPBACK, 0), _Models) as models:
        threading.Thread(target=models.serve_forever, daemon=True).start()
        yield f"http://{LOOPBACK}:{models.server_port}"
        models.shutdown()


@pytest.fixture()
def server(tmp_path, model_server):
    if not RAGON or not Path(RAGON).is_file():
        if os.environ.get("RAGON_E2E_REQUIRE") == "1":
            pytest.fail("RAGON_E2E_RAGON does not name a built ragon")
        pytest.skip("RAGON_E2E_RAGON does not name a built ragon")
    home = tmp_path / "home"
    # The launcher refuses a CODEX_HOME that is named and not there.
    (home / ".ragon").mkdir(parents=True)
    token_file = tmp_path / "token"
    token = _write_token(token_file)
    with socket.socket() as s:
        s.bind((LOOPBACK, 0))
        port = s.getsockname()[1]
    env = {
        **os.environ,
        "HOME": str(home),
        "CODEX_HOME": str(home / ".ragon"),
        "DREAMFERENCE_VLLM_HOST": model_server,
        "TERM": "xterm",
    }
    log_path = tmp_path / "server.log"
    command = [
        RAGON,
        "app-server",
        "--listen",
        f"ws://{LOOPBACK}:{port}",
        "--ws-auth",
        "capability-token",
        "--ws-token-file",
        str(token_file),
    ]
    with (
        log_path.open("w") as log,
        subprocess.Popen(command, env=env, stdout=log, stderr=subprocess.STDOUT) as proc,
    ):
        try:
            _wait_for_server(port, log_path)
            yield {"port": port, "env": env, "token": token}
        finally:
            proc.kill()


def attach(server, token, seconds=6):
    """Runs `ragon --remote` on a pseudo-terminal for `seconds`; (exit code or None while attached, screen bytes)."""
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
    proc = subprocess.Popen(
        [
            RAGON,
            "--remote",
            f"ws://{LOOPBACK}:{server['port']}",
            "--remote-auth-token-env",
            "E2E_REMOTE_TOKEN",
        ],
        env={**server["env"], "E2E_REMOTE_TOKEN": token},
        stdin=slave,
        stdout=slave,
        stderr=slave,
        close_fds=True,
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
        f"GET / HTTP/1.1\r\nHost: {LOOPBACK}:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
        f"Sec-WebSocket-Key: {base64.b64encode(os.urandom(16)).decode()}\r\nSec-WebSocket-Version: 13\r\n"
        + (f"Authorization: Bearer {token}\r\n" if token else "")
        + "\r\n"
    )
    with socket.create_connection((LOOPBACK, port), timeout=10) as s:
        s.sendall(request.encode())
        return s.recv(4096).decode(errors="replace").split("\r\n")[0]


def test_the_server_refuses_an_upgrade_without_the_token_and_accepts_it_with(server):
    assert " 401 " in upgrade(server["port"])
    assert " 401 " in upgrade(server["port"], "wrong-token")
    assert " 101 " in upgrade(server["port"], server["token"])


def test_ragon_remote_attaches_to_the_real_app_server_and_stays_up(server):
    code, screen = attach(server, server["token"])
    assert code is None, f"the client left with {code}: {screen[-400:]!r}"
    assert b"failed to connect" not in screen and len(screen) > 200, screen[-400:]


def test_ragon_remote_with_the_wrong_token_is_refused_and_says_why(server):
    code, screen = attach(server, "not-the-token", seconds=20)
    assert code not in (None, 0), screen[-400:]
    assert b"401 Unauthorized" in screen, screen[-400:]


def test_server_tokens_are_fresh_and_private(tmp_path):
    first = tmp_path / "first"
    second = tmp_path / "second"
    first_token = _write_token(first)
    second_token = _write_token(second)
    assert first_token != second_token
    assert first.read_text() == first_token and second.read_text() == second_token
    assert first.stat().st_mode & 0o777 == second.stat().st_mode & 0o777 == 0o600
