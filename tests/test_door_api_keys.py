"""An API key made in Admin works at the door with its user's rights (FRONTDOOR R15, tracker #1110).

The door, the gate, the accounts service and its store are the shipped ones; only the engine behind
the gate is a stand-in.
"""

import argparse
import hashlib
import itertools
import json
import re
import shutil
import socket
import socketserver
import subprocess
import tempfile
import threading
from pathlib import Path

import pytest

from dreamference.accounts import AccountsAdmin, AccountsService, AccountsStore
from dreamference.node.cluster_door_setup import SOCKET_UNIT, ClusterDoorSetup
from dreamference.node.cluster_name import ClusterName
from dreamference.node.cluster_name_publisher import TAKEN, WAITING, ClusterNamePublisher
from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server.model_gate_auth import AUTH_FILE, CACHE_TTL_S
from dreamference.vllm_server.model_gate_service import CA_PATH
from dreamference.vllm_server.model_gate_tls import CA_CERT, ModelGateTls
from tests.test_cluster_certificates import authority, primary, pytestmark  # noqa: F401
from tests.test_cluster_door import HOST, door, network  # noqa: F401

CHAT = "/v1/chat/completions"
PASSWORD = "a-long-enough-pass-1"
UPGRADE = (
    "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n"
    "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
)


@pytest.fixture
def listening(monkeypatch, network):  # noqa: F811
    """The door's socket unit as systemd reports it; the network leads its name to this machine."""
    states = {SOCKET_UNIT: "active"}
    ClusterNamePublisher().step()
    monkeypatch.setattr(ClusterDoorSetup, "state", classmethod(lambda _cls, unit: states[unit]))
    return states


@pytest.fixture
def store(door, tmp_path):  # noqa: F811
    """The accounts behind the door's gate, which asks every model request for a credential."""
    accounts = AccountsStore(tmp_path / "a/accounts.db", primary_name="box", audit_sink=[].append)
    for name in ("ann", "bob"):
        accounts.create_user(name, PASSWORD)
    server = AccountsService.server(AccountsService.build(accounts), port=0)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    address = ("127.0.0.1", server.server_address[1])
    door.gate.accounts = door.gate.auth.accounts = address
    Path(door.gate.state_dir, AUTH_FILE).write_text('{"enforce": true}')
    yield accounts
    server.shutdown()
    server.server_close()


@pytest.fixture
def app_server(door):  # noqa: F811
    """The shared app-server's socket, as far as an attach: it takes the upgrade and hangs up."""
    taken = []

    class Attach(socketserver.StreamRequestHandler):
        def handle(self):
            taken.append(self.rfile.readline())
            while self.rfile.readline().strip():
                pass
            self.wfile.write(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")

    # A socket's path has a short limit, which pytest's folders can exceed.
    with tempfile.TemporaryDirectory() as folder:
        path = f"{folder}/app-server.sock"
        with socketserver.ThreadingUnixStreamServer(path, Attach) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            door.gate.app_server_socket = path
            yield taken
            server.shutdown()


def admin(store, *words):
    parser = argparse.ArgumentParser()
    AccountsAdmin.add_parser(parser.add_subparsers(dest="node_command"))
    return AccountsAdmin.run(parser.parse_args(["user", *words]), store)


def bearer(key):
    return f"Authorization: Bearer {key}\r\n"


def chat(door, more=""):  # noqa: F811
    body = b'{"model": "m", "messages": []}'
    head = f"{more}Content-Type: application/json\r\nContent-Length: {len(body)}\r\n"
    return door.ask(CHAT, head, body, "POST")[0]


def sign_in(door, name):  # noqa: F811
    fields = {
        "grant_type": "password",
        "username": name,
        "password": PASSWORD,
        "client_id": "codex-cli",
    }
    body = json.dumps(fields).encode()
    head = f"Content-Type: application/json\r\nContent-Length: {len(body)}\r\n"
    status, answer = door.ask("/oauth/token", head, body, "POST")
    assert status == 200, answer
    return json.loads(answer)["access_token"]


def attach(door, credential=None):  # noqa: F811
    """The status a remote session's upgrade gets; the session itself is left at once."""
    more = bearer(credential) if credential else ""
    with door.connect() as link:
        link.sendall(f"GET / HTTP/1.1\r\nHost: {HOST}\r\n{UPGRADE}{more}\r\n".encode())
        return int(link.recv(1 << 16).split(b" ")[1])


def sessions(door, credential):  # noqa: F811
    status, answer = door.ask("/ragon/v1/users/me/sessions", bearer(credential))
    assert status == 200, answer
    return {row["id"] for row in json.loads(answer)["sessions"]}


def test_a_key_made_in_admin_answers_at_the_printed_address_until_it_is_revoked(
    door,  # noqa: F811
    store,
    listening,
    capsys,
):
    assert admin(store, "key", "ann", "--name", "ci") == 0
    printed = dict(re.findall(r"^export (\w+)=(\S+)$", capsys.readouterr().out, re.MULTILINE))
    assert printed["OPENAI_BASE_URL"] == f"https://{HOST}/v1"
    key = printed["OPENAI_API_KEY"]
    assert chat(door) == 401
    assert chat(door, bearer(key)) == 200
    assert chat(door, f"api-key: {key}\r\n") == 200

    assert admin(store, "key", "ann", "--revoke", "ci") == 0
    # The gate keeps an answer for a minute: a minute goes by.
    cache = door.gate.auth.cache
    for digest, (when, user) in list(cache.items()):
        cache[digest] = (when - CACHE_TTL_S, user)
    assert chat(door, bearer(key)) == 401
    assert door.ask("/ragon/v1/users/me/sessions", bearer(key))[0] == 401
    assert attach(door, key) == 401


def test_a_key_reaches_its_users_own_sessions_and_no_others(door, store, app_server):  # noqa: F811
    ann, bob = sign_in(door, "ann"), sign_in(door, "bob")
    key = store.mint_key("ann", "ci")
    own, other = sessions(door, ann), sessions(door, bob)
    assert own and other and not own & other
    assert sessions(door, key) == own
    assert (
        door.ask(f"/ragon/v1/users/me/sessions/{min(other)}", bearer(key), method="DELETE")[0]
        == 404
    )
    assert (
        door.ask(f"/ragon/v1/users/me/sessions/{min(own)}", bearer(key), method="DELETE")[0] == 200
    )
    assert sessions(door, key) == set() and sessions(door, bob) == other
    # A key opens a remote session as a sign-in does.
    assert attach(door, key) == attach(door, bob) == 101
    assert attach(door) == 401 and len(app_server) == 2


@pytest.mark.parametrize("checker", ["sha256sum", "shasum"])
def test_the_printed_lines_trust_this_primary_and_no_other(
    door,  # noqa: F811
    store,
    listening,
    capsys,
    tmp_path,
    checker,
):
    """The lines run as printed; only the download is a stand-in, for the name leads nowhere here."""
    assert admin(store, "key", "ann") == 0
    lines = capsys.readouterr().out.partition("so that it trusts")[2].partition("\n")[2]
    tools = tmp_path / "bin"
    tools.mkdir()
    (tools / checker).symlink_to(shutil.which(checker) or pytest.skip(f"no {checker} here"))
    (tools / "mv").symlink_to(shutil.which("mv"))
    curl = tools / "curl"
    curl.write_text(
        f'#!/bin/bash\necho "$2" > {tmp_path}/asked; echo "$(< {tmp_path}/ca)" > "$4"\n'
    )
    curl.chmod(0o755)

    def trusted(served):
        (tmp_path / "ca").write_bytes(served)
        shell = f"{lines}\necho trusts=$SSL_CERT_FILE,$REQUESTS_CA_BUNDLE,$NODE_EXTRA_CA_CERTS"
        done = subprocess.run(
            ["/bin/bash", "-c", shell],
            cwd=tmp_path,
            env={"PATH": str(tools)},
            capture_output=True,
            text=True,
            check=True,
        )
        return done.stdout.partition("trusts=")[2].strip()

    status, served = door.ask(CA_PATH)
    assert status == 200 and trusted(served) == ",".join([f"{tmp_path}/ragon-ca.pem"] * 3)
    assert (tmp_path / "asked").read_text().strip() == f"https://{HOST}{CA_PATH}"
    kept = (tmp_path / "ragon-ca.pem").read_bytes()
    assert trusted(served.replace(b"M", b"N", 1)) == ",,", "another primary's authority"
    assert (tmp_path / "ragon-ca.pem").read_bytes() == kept, "a shell that trusts the file reads it"


def test_a_machine_without_a_door_names_its_model_ports_authority(store, listening, capsys):
    listening[SOCKET_UNIT] = "inactive"
    assert admin(store, "key", "ann", "--name", "one") == 0
    out = capsys.readouterr().out
    assert "no certificate authority yet" in out and "curl" not in out
    folder = ModelGateTls.directory()
    folder.mkdir(parents=True, exist_ok=True)
    (folder / CA_CERT).write_bytes(b"its own")
    assert admin(store, "key", "ann", "--name", "two") == 0
    assert hashlib.sha256(b"its own").hexdigest() in capsys.readouterr().out


def test_the_address_follows_the_clusters_name_and_the_door(listening, monkeypatch):
    ClusterName.set("lab")
    ClusterNamePublisher().step()
    assert ClusterDoorSetup.client_address() == ("https://lab.local", None)
    old = (f"https://{socket.gethostname()}.local:8000", None)
    listening[SOCKET_UNIT] = "inactive"
    assert ClusterDoorSetup.client_address() == old
    listening[SOCKET_UNIT] = "active"
    monkeypatch.setattr(NodeSettings, "pinned_primary", classmethod(lambda _cls: "other"))
    assert ClusterDoorSetup.client_address() == old


def test_a_key_gets_no_address_until_the_name_leads_to_this_machine(
    store,
    listening,
    network,  # noqa: F811
    capsys,
):
    names = itertools.count()

    def lines():
        assert admin(store, "key", "ann", "--name", f"key-{next(names)}") == 0
        return capsys.readouterr().out

    def withheld(why):
        out = lines()
        assert "shown once" in out and why in out, out
        return not re.search("/v1|curl|OPENAI|ragon-ca", out)

    ready = f"OPENAI_BASE_URL=https://{HOST}/v1"
    publisher = ClusterNamePublisher()
    assert ready in lines()
    publisher.report(HOST, TAKEN, "another machine answers there")
    assert withheld(f"The name {HOST} is taken")
    # The name is not registered yet, whoever answers there: another machine, or none.
    publisher.report(HOST, WAITING, "the door is starting")
    assert withheld("the door is starting")
    network.taken = {HOST}
    assert withheld("leads to another machine")
    # What was true before is not believed once the network says otherwise.
    publisher.report(HOST, "published")
    assert withheld("leads to another machine")
    network.taken = set()
    publisher.step()
    assert ready in lines()
