"""The line that reconnects a remote session, pasted in a new shell (`[features] remote_default`).

Codex ends a session with `ragon --remote <address> --remote-auth-token-env RAGON_REMOTE_AUTH_TOKEN
resume <id>`. A new shell has no such variable, so the launcher fills it, for the primary's own
address only (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §3.4). The built `ragon` runs here on a
pseudo-terminal against a stand-in primary on loopback with a CA and a key of its own; what it sent
with its dial is the proof. The stand-in refuses the session, so the client leaves by itself.

Run with RAGON_E2E_RAGON=<built ragon>; skips without it, fails when RAGON_E2E_REQUIRE=1.
"""

import json
import os
import select
import ssl
import subprocess
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

if os.name != "posix":
    pytest.skip("requires a POSIX pseudo-terminal", allow_module_level=True)

import pty

from dreamference.vllm_server.model_gate_tls import ModelGateTls

RAGON = os.environ.get("RAGON_E2E_RAGON", "")
VARIABLE = "RAGON_REMOTE_AUTH_TOKEN"
KEY = "sk-ragon-made-up-for-this-test"
NODE = "primary-1"
SECONDS = 40


class Primary(BaseHTTPRequestHandler):
    """What the launcher asks a primary at its start, and the door of its sessions."""

    protocol_version = "HTTP/1.1"  # a WebSocket client reads no answer of an older one

    def log_message(self, message_format, *args):
        return

    def do_GET(self):
        answers = {
            "/ragon/v1/info": {
                "node_id": NODE,
                "node_name": "box",
                "primary_id": NODE,
                "accounts": True,
            },
            "/v1/models": {"object": "list", "data": [{"id": "m", "max_model_len": 32768}]},
        }
        if self.headers.get("Upgrade", "").lower() == "websocket":
            self.server.dials.append((self.path, self.headers.get("Authorization")))
            self.reply(401, b"{}")
        elif self.path == "/ragon/v1/ca.pem":
            self.reply(200, self.server.ca)
        elif self.path == "/ragon/v1/users/me":
            status = 200 if self.headers.get("Authorization") == f"Bearer {KEY}" else 401
            self.reply(status, b"{}")
        elif self.path in answers:
            self.reply(200, json.dumps(answers[self.path]).encode())
        else:
            self.reply(404, b"{}")

    def reply(self, status, body):
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


@pytest.fixture
def primary(tmp_path):
    if not Path(RAGON).is_file():
        if os.environ.get("RAGON_E2E_REQUIRE") == "1":
            pytest.fail("RAGON_E2E_RAGON does not name a built ragon")
        pytest.skip("RAGON_E2E_RAGON does not name a built ragon")
    folder = ModelGateTls.ensure(tmp_path / "tls", ["localhost"])
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(folder / "server.pem", folder / "server.key")
    server = ThreadingHTTPServer(("127.0.0.1", 0), Primary)
    server.daemon_threads = True
    server.dials, server.ca = [], (folder / "ca.pem").read_bytes()
    server.socket = context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield server
    server.shutdown()
    server.server_close()


def paste(primary, folder, address, switch):
    """Runs the pasted line in a new shell's environment; its exit code and what it printed."""
    home = folder / "home"
    settings = home / ".ragon/config.toml"
    settings.parent.mkdir(parents=True)
    settings.write_text(f"[features]\nremote_default = {str(switch).lower()}\n")
    env = {"PATH": os.environ["PATH"], "HOME": str(home), "TERM": "xterm", "LANG": "C.UTF-8"}
    env["DREAMFERENCE_VLLM_HOST"] = f"https://localhost:{primary.server_port}"
    fingerprint = ModelGateTls.fingerprint(primary.ca)
    login = subprocess.run(
        [RAGON, "login", "--with-api-key", "--fingerprint", fingerprint],
        cwd=home,
        env=env,
        input=KEY + "\n",
        capture_output=True,
        text=True,
        timeout=SECONDS,
        check=False,
    )
    assert login.returncode == 0, login.stdout + login.stderr
    line = ["--remote", address, "--remote-auth-token-env", VARIABLE, "resume", str(uuid.uuid4())]
    master, slave = pty.openpty()
    client = subprocess.Popen(
        [RAGON, *line], cwd=home, env=env, stdin=slave, stdout=slave, stderr=slave, close_fds=True
    )
    os.close(slave)
    said, end = b"", time.monotonic() + SECONDS
    while time.monotonic() < end:
        if select.select([master], [], [], 0.2)[0]:
            try:
                said += os.read(master, 65536)
            except OSError:  # The client closed the terminal.
                break
        elif client.poll() is not None:
            break
    try:
        code = client.wait(timeout=10)
    except subprocess.TimeoutExpired:
        client.kill()
        client.wait()
        code = None
    os.close(master)
    return code, said.decode(errors="replace")


def test_the_pasted_line_carries_the_sign_in_to_the_primary(primary, tmp_path):
    """The dial is TLS under the pinned CA, which is in no store of this machine."""
    address = f"wss://localhost:{primary.server_port}/"
    code, said = paste(primary, tmp_path, address, switch=True)
    assert primary.dials, said[-2000:]
    assert set(primary.dials) == {("/", f"Bearer {KEY}")}
    assert code not in (None, 0) and "401" in said, said[-2000:]


@pytest.mark.parametrize(("host", "switch"), [("localhost", False), ("127.0.0.1", True)])
def test_with_the_switch_off_or_another_address_nothing_is_filled(primary, tmp_path, host, switch):
    """Codex then says what is missing, as it does alone, and dials nobody."""
    address = f"wss://{host}:{primary.server_port}/"
    code, said = paste(primary, tmp_path, address, switch=switch)
    assert code not in (None, 0), said[-2000:]
    assert f"environment variable `{VARIABLE}` is not set" in said, said[-2000:]
    assert primary.dials == []
