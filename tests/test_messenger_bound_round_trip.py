"""A paired chat on a node with accounts, through the real bridge, web server and app-server.

The accounts service is the real one with a store of its own; Matrix and the model are stand-ins.
On such a node the bridge reaches `ragon web` with the chat's binding key, on a link of its own,
which `test_messenger_round_trip.py` does not use. In 0.9.11.1 both links had every question refused
(tracker #5397). Run with RAGON_MESSENGER_BIN pointing to a built release executable.
"""

import json
import os
import re
import socket
import ssl
import subprocess
import urllib.error
import urllib.request
from contextlib import ExitStack
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread

import pytest
import test_messenger_round_trip as round_trip

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from dreamference.vllm_server.model_gate_tls import ModelGateTls

pytestmark = pytest.mark.installed_binary

PASSWORD = "first-password-long-enough"
QUESTION = "What is the capital of France?"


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
                self.reply(answer.status, json.load(answer))
        except urllib.error.HTTPError as refused:
            self.reply(refused.code, json.loads(refused.read() or b"{}"))


@pytest.fixture
def accounts(tmp_path):
    store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=lambda _l: None)
    signer = AccountsJwt(tmp_path / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    store.create_user("alice", PASSWORD)
    service = AccountsService.server(AccountsOauth(store, signer, log=lambda _l: None), port=0)
    try:
        key = store.mint_key(store.ensure_service_account("node-1")["username"], "node")
        thread = Thread(target=service.serve_forever)
        thread.start()
        try:
            yield service.server_address[1], key
        finally:
            service.shutdown()
            thread.join()
    finally:
        service.server_close()


def test_a_paired_chat_gets_the_models_answer(claim, tmp_path, monkeypatch, accounts):
    binary = os.environ.get("RAGON_MESSENGER_BIN")
    if not binary:
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail("RAGON_RELEASE_GATE=1 but RAGON_MESSENGER_BIN names no built ragon")
        pytest.skip("set RAGON_MESSENGER_BIN to the release executable")
    binary = str(Path(binary).resolve(strict=True))
    accounts_port, service_key = accounts
    monkeypatch.setattr(round_trip, "MessengerEndpoint", NodeEndpoint)
    home = tmp_path / "home"
    codex_home = home / ".ragon"
    chat = codex_home / "chat"
    chat.mkdir(parents=True)
    # The sign-in takes this machine's own node at its word by the id and authority installed here.
    tls = ModelGateTls.ensure(home / ".local/share/dreamference/tls", ["localhost"])
    node_id = home / ".config/dreamference/node-id"
    node_id.parent.mkdir(parents=True)
    node_id.write_text("node-1")
    config = home / "config.toml"
    config.write_text("[chat]\n")
    state = {"rooms": {round_trip.PHONE: round_trip.ROOM}, "next_batch": "initial"}
    (chat / "matrix-state.json").write_text(json.dumps(state))
    with ExitStack() as stack:
        runtime = stack.enter_context(TemporaryDirectory(prefix="ragon-msg-"))
        server, port = stack.enter_context(round_trip.endpoint(claim, slow=False))
        server.accounts = accounts_port
        server.authority = (tls / "ca.pem").read_bytes()
        server.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        server.tls.load_cert_chain(tls / "server.pem", tls / "server.key")
        homeserver = f"http://127.0.0.1:{server.server_port}"
        setup = {"homeserver": homeserver, "server_name": "example.test", "user_id": round_trip.BOT}
        setup |= {"access_token": "fixture", "allowed": [round_trip.PHONE]}
        (chat / "matrix.json").write_text(json.dumps(setup))
        env = {
            "PATH": os.defpath,
            "HOME": str(home),
            "CODEX_HOME": str(codex_home),
            "XDG_RUNTIME_DIR": runtime,
            "DREAMFERENCE_VLLM_HOST": f"https://localhost:{server.server_port}",
            "DREAMFERENCE_CONFIG_PATH": str(config),
            "DREAMFERENCE_RAGON_GMAIL": "false",
        }

        def ragon(*args, stdin=""):
            done = subprocess.run(
                [binary, *args], input=stdin, env=env, capture_output=True, text=True, timeout=60
            )
            assert done.returncode == 0, f"ragon {args[0]}: {done.stderr[-400:]}"
            return done.stdout

        ragon("login", "--username", "alice", "--password-stdin", stdin=PASSWORD + "\n")
        serve = ["web", "serve", "--port", str(port), "--accounts-port", str(accounts_port)]
        web = stack.enter_context(round_trip.foreground(binary, serve, home, env))
        round_trip.wait_for_web(web, codex_home / "web")
        bridge_env = {**env, "RAGON_API_KEY": service_key}
        stack.enter_context(round_trip.foreground(binary, ["chat", "serve"], home, bridge_env))
        code = re.search(r"Pairing code for matrix: (\w{6})\b", ragon("pair", "matrix"))
        assert code, "`ragon pair matrix` gave no code"
        server.inbox.put((1, code.group(1)))
        assert server.outbox.get(timeout=30)["body"].startswith("Paired to alice")
        server.inbox.put((2, QUESTION))
        assert round_trip.answer_from_phone(server, 30) == round_trip.ANSWER
        assert any(round_trip.model_saw_phone(request, QUESTION) for request in server.requests)
