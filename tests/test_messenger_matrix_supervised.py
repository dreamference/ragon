"""Pair through the real launcher and the Matrix bridge started by the node supervisor."""

import json
import os
import re
import socket
import ssl
import subprocess
import time
import urllib.error
import urllib.request
from contextlib import ExitStack, contextmanager, suppress
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread

import pytest
import test_messenger_round_trip as round_trip

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from dreamference.vllm_server.model_gate_tls import ModelGateTls

pytestmark = pytest.mark.installed_binary

USER = "alice"
PASSWORD = "first-password-long-enough"

SIDECARS = Path(__file__).parent.parent / "ragon-rs" / "supervisor" / "sidecars"
# In the range the bridge takes for NetBird's.
OVERLAY_ADDRESS = "100.64.0.1"
NAME = "ragon-node-1.netbird.selfhosted"


def built_ragon() -> str:
    """The release executable; a skip without one, a failure under the release gate."""
    binary = os.environ.get("RAGON_MESSENGER_BIN")
    if not binary:
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail("RAGON_RELEASE_GATE=1 but RAGON_MESSENGER_BIN names no built ragon")
        pytest.skip("set RAGON_MESSENGER_BIN to the release executable")
    return str(Path(binary).resolve(strict=True))


def until(condition, seconds, otherwise):
    """Waits for `condition()`; fails with `otherwise` after `seconds`."""
    deadline = time.monotonic() + seconds
    while not condition():
        if time.monotonic() > deadline:
            pytest.fail(otherwise)
        time.sleep(0.05)


class NodeEndpoint(round_trip.MessengerEndpoint):
    """The Matrix and model stand-ins, in front of the real accounts service as a node's gate is.

    As that gate does, it answers HTTPS and plain HTTP on one port.
    """

    def setup(self):
        if self.request.recv(1, socket.MSG_PEEK) == b"\x16":
            self.request = self.server.tls.wrap_socket(self.request, server_side=True)
        super().setup()

    def finish(self):
        super().finish()
        self.request.close()

    def do_GET(self):  # noqa: N802
        if self.path == "/ragon/v1/info":
            box = {"node_id": "node-1", "name": "box", "primary_id": "node-1"}
            issuer = AccountsService.issuer("box")
            self.reply(200, {**box, "primary_name": "box", "issuer": issuer, "accounts": True})
        elif self.path == "/ragon/v1/ca.pem":
            self.send_response(200)
            self.send_header("Content-Length", str(len(self.server.authority)))
            self.end_headers()
            self.wfile.write(self.server.authority)
        elif self.path.startswith("/ragon/v1/"):
            self.forward("GET")
        else:
            super().do_GET()

    def do_POST(self):  # noqa: N802
        if self.path.startswith(("/ragon/v1/", "/oauth/")):
            self.forward("POST")
        else:
            super().do_POST()

    def do_DELETE(self):  # noqa: N802
        self.forward("DELETE")

    def forward(self, method):
        length = int(self.headers.get("Content-Length", 0))
        keep = ("authorization", "content-type")
        request = urllib.request.Request(
            f"http://127.0.0.1:{self.server.accounts}{self.path}",
            data=self.rfile.read(length) if length else None,
            method=method,
            headers={name: value for name, value in self.headers.items() if name.lower() in keep},
        )
        try:
            with urllib.request.urlopen(request, timeout=20) as answer:
                self.reply(answer.status, json.loads(answer.read() or b"{}"))
        except urllib.error.HTTPError as refused:
            self.reply(refused.code, json.loads(refused.read() or b"{}"))


@contextmanager
def accounts_service(tmp_path):
    """Start the real accounts service with one user and give its port and node key."""
    store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=lambda _l: None)
    signer = AccountsJwt(tmp_path / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    store.create_user(USER, PASSWORD)
    service = AccountsService.server(AccountsOauth(store, signer, log=lambda _l: None), port=0)
    thread = Thread(target=service.serve_forever)
    thread.start()
    try:
        bridge = store.ensure_service_account("node-1")["username"]
        yield service.server_address[1], store.mint_key(bridge, "node")
    finally:
        service.shutdown()
        thread.join()


@contextmanager
def running_node(claim, tmp_path):
    """Start the stand-in gate and real accounts service, then sign in with the launcher."""
    binary = built_ragon()
    home = tmp_path / "home"
    codex_home = home / ".ragon"
    (codex_home / "chat").mkdir(parents=True)
    tls = ModelGateTls.ensure(home / ".local/share/dreamference/tls", ["localhost"])
    node_id = home / ".config/dreamference/node-id"
    node_id.parent.mkdir(parents=True)
    node_id.write_text("node-1")
    config = node_id.with_name("config.toml")
    config.write_text("[chat]\n")
    with ExitStack() as stack:
        runtime = stack.enter_context(TemporaryDirectory(prefix="ragon-msg-"))
        accounts, service_key = stack.enter_context(accounts_service(tmp_path))
        server, port = stack.enter_context(
            round_trip.endpoint(claim, slow=False, handler=NodeEndpoint)
        )
        server.accounts = accounts
        server.authority = (tls / "ca.pem").read_bytes()
        server.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        server.tls.load_cert_chain(tls / "server.pem", tls / "server.key")
        env = {
            "PATH": os.defpath,
            "HOME": str(home),
            "CODEX_HOME": str(codex_home),
            "XDG_RUNTIME_DIR": runtime,
            "DREAMFERENCE_VLLM_HOST": f"https://localhost:{server.server_port}",
            "DREAMFERENCE_CONFIG_PATH": str(config),
            "DREAMFERENCE_RAGON_GMAIL": "false",
        }
        login = subprocess.run(
            [binary, "login", "--username", USER, "--password-stdin"],
            input=PASSWORD + "\n",
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        assert login.returncode == 0, login.stderr
        serve = ["web", "serve", "--port", str(port), "--accounts-port", str(accounts)]
        web = stack.enter_context(round_trip.foreground(binary, serve, home, env))
        round_trip.wait_for_web(web, codex_home / "web")
        yield binary, home, env, server, service_key


class NetBirdStatus(BaseHTTPRequestHandler):
    """NetBird's status, as its own sidecar gives it."""

    def log_message(self, message_format, *args):
        return

    def do_GET(self):
        peer = {"overlay_up": True, "overlay_ip": OVERLAY_ADDRESS, "overlay_name": NAME}
        self.send_response(200)
        self.end_headers()
        self.wfile.write(json.dumps(peer).encode())


@contextmanager
def serving(address, handler, **shared):
    """A server on a free port of `address`; its handler finds `shared` on it."""
    with ThreadingHTTPServer((address, 0), handler) as server:
        vars(server).update(shared)
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


def need_overlay_address():
    with socket.socket() as probe:
        try:
            probe.bind((OVERLAY_ADDRESS, 0))
        except OSError:
            message = f"the network namespace needs {OVERLAY_ADDRESS}"
            if os.environ.get("RAGON_RELEASE_GATE") == "1":
                pytest.fail(message)
            pytest.skip(message)


def read(url):
    """Status and body, (0, "") while nothing listens."""
    with (
        suppress(urllib.error.URLError, ConnectionError),
        urllib.request.urlopen(url, timeout=5) as answer,
    ):
        return answer.status, answer.read().decode()
    return 0, ""


@contextmanager
def supervised_bridge(claim, tmp_path):
    """A node with the bridge up and healthy: gives the node and the bridge's own folder."""
    need_overlay_address()
    data, state = tmp_path / "data" / "bridge-matrix", tmp_path / "state"
    data.mkdir(parents=True)
    state.mkdir()
    tls = ModelGateTls.ensure(tmp_path / "overlay-tls", [NAME])
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(tls / "server.pem", tls / "server.key")
    with running_node(claim, tmp_path) as (binary, home, env, server, key):
        queues = {"inbox": server.inbox, "outbox": server.outbox, "tls": context}
        handler = server.RequestHandlerClass
        with (
            serving(OVERLAY_ADDRESS, handler, **queues) as homeserver,
            serving("127.0.0.1", NetBirdStatus) as netbird,
        ):
            # A supervised bridge takes the node's web home, beside its own folder.
            (data.parent / "web").symlink_to(home)
            running = {"enabled": True, "state": "running", "bind": "loopback"}
            cards = [
                {"id": "netbird", **running, "ports": {"status": netbird.server_port}},
                {"id": "matrix-homeserver", **running, "ports": {"client": homeserver.server_port}},
            ]
            (state / "sidecars-state.json").write_text(json.dumps(cards))
            rooms = {"rooms": {round_trip.PHONE: round_trip.ROOM}, "next_batch": "initial"}
            (data / "matrix-state.json").write_text(json.dumps(rooms))
            setup = {"homeserver": f"https://{NAME}:8448", "server_name": NAME}
            setup |= {"ca_file": str(tls / "ca.pem"), "access_token": "fixture"}
            setup |= {"user_id": round_trip.BOT, "allowed": [round_trip.PHONE]}
            (data / "matrix.json").write_text(json.dumps(setup))

            health = claim()
            given = {"{port:health}": str(health), "{data_dir}": str(data)}
            given["{state_dir}"] = str(state)
            command = json.loads((SIDECARS / "bridge-matrix.json").read_text())["args"]
            args = [given.get(word, word) for word in command]
            with round_trip.foreground(binary, args, home, {**env, "RAGON_API_KEY": key}):
                base = f"http://127.0.0.1:{health}"
                until(
                    lambda: "Matrix bridge on NetBird" in read(f"{base}/status")[1],
                    60,
                    "the bridge did not come up",
                )
                assert read(f"{base}/healthz")[0] == HTTPStatus.OK
                yield binary, {**env, "RAGON_NODE_DIR": str(data.parent)}, server, data


def test_the_supervised_bridge_redeems_a_code_of_ragon_pair(claim, tmp_path):
    with supervised_bridge(claim, tmp_path) as (binary, env, server, _):
        done = subprocess.run(
            [binary, "pair", "matrix"],
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        assert done.returncode == 0, done.stderr
        code = re.search(r"Pairing code for matrix: (\w{6})\b", done.stdout)
        assert code, done.stdout
        server.inbox.put((1, code[1]))
        assert server.outbox.get(timeout=30)["body"].startswith("Paired to alice on box")


def test_a_refused_supervised_write_keeps_the_local_pairing(claim, tmp_path):
    with supervised_bridge(claim, tmp_path) as (binary, env, _, data):
        chat = Path(env["CODEX_HOME"]) / "chat"
        former = '{"gate":"https://former.test","node":"former","ca_pem":null}'
        bindings = '{"bindings":{"matrix:chat":{"username":"alice","key":"fixture"}}}'
        (chat / "primary.json").write_text(former)
        (chat / "bindings.json").write_text(bindings)
        (data / "primary.json" / "occupied").mkdir(parents=True)
        done = subprocess.run(
            [binary, "pair", "matrix"],
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        assert done.returncode == 1, (done.stdout, done.stderr)
        assert "supervised Matrix bridge" in done.stdout
        assert "Pairing code for matrix:" not in done.stdout
        assert (chat / "primary.json").read_text() == former
        assert (chat / "bindings.json").read_text() == bindings
