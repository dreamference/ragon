"""An API key made in Admin works at the door with its user's rights (FRONTDOOR R15, tracker #1110).

The door, the gate, the accounts service and its store are the shipped ones; only the engine behind
the gate is a stand-in.
"""

import argparse
import json
import re
import socket
import threading
from pathlib import Path

import pytest

from dreamference.accounts import AccountsAdmin, AccountsService, AccountsStore
from dreamference.node.cluster_door_setup import SOCKET_UNIT, ClusterDoorSetup
from dreamference.node.cluster_name import ClusterName
from dreamference.node.cluster_name_publisher import TAKEN, ClusterNamePublisher
from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server.model_gate_auth import AUTH_FILE, CACHE_TTL_S
from tests.test_cluster_certificates import authority, primary, pytestmark  # noqa: F401
from tests.test_cluster_door import HOST, door  # noqa: F401

CHAT = "/v1/chat/completions"
PASSWORD = "a-long-enough-pass-1"
UPGRADE = (
    "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n"
    "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
)


@pytest.fixture
def listening(monkeypatch):
    """The door's socket unit as systemd reports it."""
    states = {SOCKET_UNIT: "active"}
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


def test_a_key_reaches_its_users_own_sessions_and_no_others(door, store):  # noqa: F811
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
    assert attach(door) == 401


def test_the_printed_lines_make_another_computer_trust_the_address(door, store, listening, capsys):  # noqa: F811
    assert admin(store, "key", "ann") == 0
    out = capsys.readouterr().out
    path = re.search(rf"^curl -fsSk https://{HOST}(/\S+) -o ragon-ca\.pem$", out, re.MULTILINE)
    assert path and door.ask(path[1]) == (200, ClusterTls.authority_pem().encode())
    assert out.count('="$PWD/ragon-ca.pem"') == 3


def test_the_address_follows_the_clusters_name_and_the_door(listening, monkeypatch):
    ClusterName.set("lab")
    assert ClusterDoorSetup.client_address() == "https://lab.local"
    old = f"https://{socket.gethostname()}.local:8000"
    listening[SOCKET_UNIT] = "inactive"
    assert ClusterDoorSetup.client_address() == old
    listening[SOCKET_UNIT] = "active"
    monkeypatch.setattr(NodeSettings, "pinned_primary", classmethod(lambda _cls: "other"))
    assert ClusterDoorSetup.client_address() == old


def test_a_name_that_another_primary_has_is_no_address_for_a_key(store, listening, capsys):
    ClusterNamePublisher().report(HOST, TAKEN, "another machine answers there")
    assert ClusterDoorSetup.client_address() is None
    assert admin(store, "key", "ann") == 0
    out = capsys.readouterr().out
    assert re.search("shown once", out) and f"The name {HOST} is taken" in out
    assert "/v1" not in out and "curl" not in out and "OPENAI" not in out and "ragon-ca" not in out
    ClusterNamePublisher().report("other.local", TAKEN)
    assert ClusterDoorSetup.client_address() == f"https://{HOST}", "an old name's state"
