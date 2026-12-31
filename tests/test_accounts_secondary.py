"""A secondary forwards to its pinned primary and caches the live check (AUTH §7, §10)."""

import hashlib
import urllib.error
import urllib.request
from email.message import Message
from io import BytesIO
from pathlib import Path
from unittest.mock import Mock
from urllib.response import addinfourl

import pytest

from dreamference.accounts import accounts_secondary
from dreamference.accounts.accounts_secondary import CACHE_LIMIT, UNREACHABLE, AccountsSecondary
from dreamference.node.join_transport import PAIRING_MESSENGER_PATH


@pytest.mark.parametrize(
    ("status", "content_type", "body", "expected"),
    [
        (200, "application/json", b'{"ok":true}', ({}, {"ok": True})),
        (429, "application/json", b'{"ok":true}', ({"Retry-After": "30"}, {"ok": True})),
        (200, "application/gzip", b"b" * 24, ({"Content-Type": "application/gzip"}, b"b" * 24)),
        (500, "application/gzip", b"b" * 11, ({"Content-Type": "application/gzip"}, b"b" * 11)),
    ],
    ids=["success-json", "error-json", "success-binary", "error-binary"],
)
@pytest.mark.parametrize("over_limit", [False, True], ids=["at-limit", "over-limit"])
def test_secondary_bounds_primary_reply(
    monkeypatch, status, content_type, body, expected, over_limit
):
    """The wire read is bounded and closes both responses and HTTP errors."""
    monkeypatch.setattr(accounts_secondary, "RELAY_REPLY_LIMIT", 11)
    monkeypatch.setattr(accounts_secondary, "RELAY_BINARY_LIMIT", 24)
    limit = len(body)
    if over_limit:
        body += b" " * 2  # A larger JSON reply would still decode if forwarded.
    stream = BytesIO(body)
    read = Mock(wraps=stream.read)
    stream.read = read
    primary_url = "https://primary.invalid"
    headers = Message()
    headers["Content-Type"] = content_type
    headers["Retry-After"] = "30"
    if status >= 400:
        error = urllib.error.HTTPError(primary_url, status, "Primary error", headers, stream)
        urlopen = Mock(side_effect=error)
    else:
        urlopen = Mock(return_value=addinfourl(stream, headers, primary_url, status))
    monkeypatch.setattr(urllib.request, "urlopen", urlopen)

    reply = AccountsSecondary(primary_url).handle("GET", "/ragon/v1/users", {}, b"")

    assert reply == (AccountsSecondary.unreachable() if over_limit else (status, *expected))
    read.assert_called_once_with(limit + 1)
    assert stream.closed


class Primary:
    """A scripted primary: records calls, answers by path, can go down."""

    def __init__(self):
        self.calls = []
        self.down = False

    def __call__(self, method, url, headers, body):
        if self.down:
            raise OSError("down")
        path = url.split("://", 1)[1].split("/", 1)[1]
        self.calls.append((method, "/" + path, dict(headers), body))
        if path.startswith(".well-known/jwks"):
            return 200, {"keys": [{"kid": "k"}]}
        if path == "ragon/v1/users/me":
            return 200, {"user_id": "u1", "username": "alice"}
        return 200, {"ok": path}


class Clock:
    def __init__(self):
        self.now = 0.0

    def __call__(self):
        return self.now


@pytest.fixture
def primary():
    return Primary()


@pytest.fixture
def clock():
    return Clock()


@pytest.fixture
def secondary(primary, clock):
    return AccountsSecondary("https://10.0.0.1:8000", transport=primary, clock=clock)


BEARER = {"authorization": "Bearer tok-1"}


@pytest.mark.parametrize(
    "route",
    [
        "/oauth/token",
        "/api/accounts/deviceauth/usercode",
        "/codex/device",
        "/ragon/v1/users",
        "/ragon/v1/users/bob",
        "/ragon/v1/bindings",
        "/ragon/v1/nodes",
    ],
)
def test_routes_are_forwarded(secondary, primary, route):
    status, _headers, body = secondary.handle("POST", route, {}, b"x")
    assert status == 200 and body == {"ok": route.lstrip("/")}
    assert primary.calls[-1][1] == route and primary.calls[-1][3] == b"x"


@pytest.mark.parametrize("suffix", ["", "/?view=local"])
def test_node_messenger_is_refused_locally_on_a_pinned_secondary(secondary, primary, suffix):
    fields = b'{"kind":"telegram","identity":"701","id":"fixture-pending"}'
    status, _, reply = secondary.handle("POST", PAIRING_MESSENGER_PATH + suffix, BEARER, fields)
    assert status == 404
    assert reply["error"]["code"] == "unknown_url"
    assert primary.calls == []


def test_a_secondary_never_mints_a_key_but_lists_and_revokes_on_the_primary(secondary, primary):
    """As `ragon-admin node user key` refuses on a pinned node."""
    for path in (
        "/ragon/v1/users/me/keys",
        "/ragon/v1/users/me/keys/",
        "/ragon/v1/users/me/keys?x=1",
    ):
        status, _headers, body = secondary.handle("POST", path, BEARER, b"{}")
        assert status == 403 and body["error"]["code"] == "secondary_node"
    assert "secondary" in body["error"]["message"] and "primary" in body["error"]["message"]
    assert primary.calls == []
    for method, route in (
        ("GET", "/ragon/v1/users/me/keys"),
        ("DELETE", "/ragon/v1/users/me/keys/ci"),
    ):
        status, _headers, body = secondary.handle(method, route, BEARER, b"")
        assert status == 200 and body == {"ok": route.lstrip("/")}
    assert [call[:2] for call in primary.calls] == [
        ("GET", "/ragon/v1/users/me/keys"),
        ("DELETE", "/ragon/v1/users/me/keys/ci"),
    ]


def test_unknown_route_is_not_forwarded(secondary, primary):
    assert secondary.handle("GET", "/nope", {}, b"")[0] == 404
    assert primary.calls == []


def test_the_setup_question_goes_to_the_primary_without_the_local_mark(secondary, primary):
    """AUTH §8.6: a caller of a secondary is never on the primary, so the mark stays behind."""
    status, _headers, body = secondary.handle(
        "GET", "/ragon/v1/setup", {"x-ragon-local": "1", "accept": "application/json"}, b""
    )
    assert status == 200 and body == {"ok": "ragon/v1/setup"}
    assert primary.calls[-1][1] == "/ragon/v1/setup"
    assert "x-ragon-local" not in primary.calls[-1][2]


def test_only_listed_headers_travel(secondary, primary):
    secondary.handle("POST", "/oauth/token", {"authorization": "Bearer a", "cookie": "c=1"}, b"")
    assert "cookie" not in primary.calls[-1][2]


def test_jwks_is_fetched_once(secondary, primary):
    for _ in range(3):
        assert secondary.handle("GET", "/.well-known/jwks.json", {}, b"")[2]["keys"]
    assert len(primary.calls) == 1


def test_live_check_is_cached_for_sixty_seconds(secondary, primary, clock):
    for _ in range(3):
        assert secondary.handle("GET", "/ragon/v1/users/me", BEARER, b"")[0] == 200
    assert len(primary.calls) == 1
    clock.now = 59
    secondary.handle("GET", "/ragon/v1/users/me", BEARER, b"")
    assert len(primary.calls) == 1
    clock.now = 61
    secondary.handle("GET", "/ragon/v1/users/me", BEARER, b"")
    assert len(primary.calls) == 2


def test_unreachable_forwarded_route_is_503(secondary, primary):
    primary.down = True
    status, _h, body = secondary.handle("POST", "/oauth/token", {}, b"")
    assert status == 503 and UNREACHABLE in body["error"]["message"]


def test_unreachable_uncached_credential_is_401(secondary, primary):
    primary.down = True
    status, _h, body = secondary.handle("GET", "/ragon/v1/users/me", BEARER, b"")
    assert status == 401 and body["error"]["message"] == UNREACHABLE


def test_cached_credential_survives_primary_loss_within_ttl(secondary, primary):
    secondary.handle("GET", "/ragon/v1/users/me", BEARER, b"")
    primary.down = True
    assert secondary.handle("GET", "/ragon/v1/users/me", BEARER, b"")[0] == 200


def test_no_credential_is_401(secondary):
    assert secondary.handle("GET", "/ragon/v1/users/me", {}, b"")[0] == 401


def test_userinfo_from_live_check(secondary):
    status, _h, body = secondary.handle("GET", "/oauth/userinfo", BEARER, b"")
    assert status == 200 and body["sub"] == "u1" and body["name"] == "alice"


def test_userinfo_unreachable_is_503(secondary, primary):
    primary.down = True
    assert secondary.handle("GET", "/oauth/userinfo", BEARER, b"")[0] == 503


def test_accounts_secondary_live_check_evicts_oldest_bearer_when_cache_is_full(secondary, primary):
    secondary.cache.clear()
    for index in range(CACHE_LIMIT):
        secondary.live_check({"authorization": f"Bearer old-{index}"})
    assert len(secondary.cache) == CACHE_LIMIT
    status, _h, _body = secondary.live_check(BEARER)
    assert status == 200
    assert len(secondary.cache) == CACHE_LIMIT
    assert hashlib.sha256(b"old-0").hexdigest() not in secondary.cache
    assert hashlib.sha256(b"tok-1").hexdigest() in secondary.cache


def test_accounts_secondary_handle_refuses_a_secret_in_the_query(secondary, primary):
    status, headers, body = secondary.handle("GET", "/oauth/userinfo?access_token=x", {}, b"")
    assert status == 401
    assert body["error"]["code"] == "invalid_api_key"
    assert "WWW-Authenticate" in headers
    assert primary.calls == []


# ----- the pinned CA over a real handshake (the w48s test pair, 11-24) -----------------------


GATE_ID = "6f1d2c3b-4a59-4e68-9f70-8a1b2c3d4e5f"


@pytest.fixture
def node_gate(tmp_path):
    """A node's gate on an address its certificate does not name, serving its CA and `me`.

    The advertisement gives an address, the node certificate names only DNS names and loopback:
    127.0.0.2 stands for the LAN address a secondary dials.
    """
    import json
    import ssl
    import threading
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

    from dreamference.vllm_server.model_gate_tls import (
        CA_CERT,
        SERVER_CERT,
        SERVER_KEY,
        ModelGateTls,
    )

    folder = ModelGateTls.ensure(tmp_path / "tls", ["node.example"])
    ca = (folder / CA_CERT).read_bytes()
    info = {
        "node_id": GATE_ID,
        "primary_id": GATE_ID,
        "ca_fingerprint_sha256": ModelGateTls.fingerprint(ca),
    }

    class Gate(BaseHTTPRequestHandler):
        def log_message(self, message_format, *args):
            return

        def do_GET(self):
            if self.path == "/ragon/v1/ca.pem":
                data = ca
            elif self.path == "/ragon/v1/info":
                data = json.dumps(info).encode()
            else:
                data = json.dumps({"username": "ann"}).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    try:
        server = ThreadingHTTPServer(("127.0.0.2", 0), Gate)
    except OSError:
        pytest.skip("127.0.0.2 is not a loopback address here")
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(folder / SERVER_CERT, folder / SERVER_KEY)
    server.socket = context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield {"port": server.server_address[1], "ca": ca, "tmp": tmp_path, "info": info}
    server.shutdown()
    server.server_close()


def test_the_ca_is_fetched_and_then_verifies_the_primary_by_its_address(node_gate):
    pem = AccountsSecondary.fetch_ca("127.0.0.2", node_gate["port"], GATE_ID)
    assert pem == node_gate["ca"]
    ca_file = node_gate["tmp"] / "ca.pem"
    ca_file.write_bytes(pem)
    secondary = AccountsSecondary(
        AccountsSecondary.gate_url("127.0.0.2", node_gate["port"]), ca_file
    )
    status, _headers, body = secondary.live_check({"authorization": "Bearer k"})
    assert (status, body["username"]) == (200, "ann")


@pytest.mark.parametrize(
    ("change", "refusal"),
    [
        ({"node_id": "11111111-2222-4333-8444-555555555555"}, "not " + GATE_ID),
        ({"node_id": None}, "is unnamed"),
        ({"primary_id": "11111111-2222-4333-8444-555555555555"}, "is a secondary of"),
        ({"ca_fingerprint_sha256": "AA:BB"}, "names another CA"),
    ],
)
def test_a_ca_is_pinned_only_from_the_node_it_is_pinned_for(node_gate, change, refusal):
    """B2: a stale or shared advertisement filed another node's CA under the primary's id."""
    node_gate["info"].update(change)
    with pytest.raises(OSError, match=refusal):
        AccountsSecondary.fetch_ca("127.0.0.2", node_gate["port"], GATE_ID)


def test_a_primary_with_no_accounts_yet_is_pinned(node_gate):
    """A --self primary reports no primary_id until its accounts.db exists (model_gate.node_info)."""
    node_gate["info"]["primary_id"] = None
    assert AccountsSecondary.fetch_ca("127.0.0.2", node_gate["port"], GATE_ID) == node_gate["ca"]


def test_the_wrong_node_at_the_address_leaves_no_pin(node_gate, capsys):
    """B2 end to end: `node primary` writes no ca.pem and no pin when the gate is another node."""
    from dreamference.accounts.accounts_migrate import AccountsMigrate
    from dreamference.node.node_settings import NodeSettings

    node_gate["info"]["node_id"] = "11111111-2222-4333-8444-555555555555"
    entry = {
        "node": GATE_ID,
        "name": "alpha",
        "host": "alpha.local.",
        "address": "127.0.0.2",
        "port": str(node_gate["port"]),
        "auth": "primary",
    }
    assert AccountsMigrate.pin_named("alpha", None, lambda: [entry]) == 1
    assert "could not be pinned" in capsys.readouterr().out
    assert NodeSettings.pinned_primary() is None
    assert not AccountsSecondary.ca_path(GATE_ID).exists()


def test_another_nodes_ca_does_not_verify_the_primary(node_gate):
    from dreamference.vllm_server.model_gate_tls import CA_CERT, ModelGateTls

    other = ModelGateTls.ensure(node_gate["tmp"] / "other", ["other.example"]) / CA_CERT
    secondary = AccountsSecondary(AccountsSecondary.gate_url("127.0.0.2", node_gate["port"]), other)
    status, _headers, body = secondary.live_check({"authorization": "Bearer k"})
    assert (status, body["error"]["message"]) == (401, UNREACHABLE)


def test_gate_url_brackets_an_ipv6_address():
    assert AccountsSecondary.gate_url("fe80::1%eth0", "8443") == "https://[fe80::1%25eth0]:8443"
    assert AccountsSecondary.gate_url("192.0.2.7", None) == "https://192.0.2.7:8000"


@pytest.mark.parametrize("pinned", [True, False])
def test_a_revoked_key_on_a_secondary_is_refused_within_a_minute(
    pinned, secondary, primary, clock, monkeypatch
):
    """The gate's cache does not stack on the secondary's: one minute at most (§7).

    The secondary kept the answer at 0 s (another client asked); the gate first asks at 59 s
    and the key is revoked at 59.5 s. Unpinned (a primary's gate in front of this service)
    the gate would serve the stale answer until 119 s; pinned it never keeps one.
    """
    import asyncio

    from dreamference.node.node_settings import NodeSettings
    from dreamference.vllm_server import model_gate_auth
    from dreamference.vllm_server.model_gate import GATE_DIR, ModelGate
    from dreamference.vllm_server.model_gate_auth import ModelGateAuth

    if pinned:
        NodeSettings.set_pinned_primary("6f1d2c3b-4a59-4e68-9f70-8a1b2c3d4e5f")
    assert GATE_DIR.is_relative_to(Path.home())  # the test home, never the real gate
    # The gate runs in its own container: it learns the role from the node.json it is given.
    GATE_DIR.mkdir(parents=True, exist_ok=True)
    ModelGate.write_node_info()
    gate = ModelGateAuth(str(GATE_DIR), ("127.0.0.1", 1))
    assert gate.forwarding() is pinned
    monkeypatch.setattr(model_gate_auth.time, "monotonic", clock)

    async def through_the_secondary(target, bearer=None):
        status, _, body = secondary.handle(
            "GET", target, {"authorization": f"Bearer {bearer}"}, b""
        )
        return status, body

    monkeypatch.setattr(gate, "fetch", through_the_secondary)
    key = "sk-ragon-0123456789abcdef"
    alice = {"name": "alice", "sub": "u1", "claims": None}
    assert secondary.live_check({"authorization": f"Bearer {key}"})[0] == 200  # kept at 0 s
    clock.now = 59.0
    assert asyncio.run(gate.lookup(key)) == alice
    answer = Primary.__call__

    def revoked(self, method, url, headers, body):
        if url.endswith("/ragon/v1/users/me"):
            return 401, {"error": {"message": "revoked"}}
        return answer(self, method, url, headers, body)

    monkeypatch.setattr(Primary, "__call__", revoked)
    clock.now = 61.0
    assert asyncio.run(gate.lookup(key)) == (None if pinned else alice)
    assert bool(gate.cache) is not pinned


def test_the_gate_reads_its_role_from_its_own_state_folder_only(tmp_path, monkeypatch):
    """The gate's container has no node settings: an old or missing node.json means primary."""
    import json

    from dreamference.node.node_settings import NodeSettings
    from dreamference.vllm_server.model_gate_auth import ModelGateAuth

    gate = ModelGateAuth(str(tmp_path), ("127.0.0.1", 1))
    monkeypatch.setattr(
        NodeSettings, "pinned_primary", classmethod(lambda cls: pytest.fail("settings read"))
    )
    assert gate.forwarding() is False  # no node.json
    for content, expected in (
        ({"node_id": "n"}, False),  # written before 0.9.9
        ({"secondary": False}, False),
        ({"secondary": "yes"}, False),
        ({"secondary": True}, True),
    ):
        (tmp_path / "node.json").write_text(json.dumps(content), encoding="utf-8")
        assert gate.forwarding() is expected
    (tmp_path / "node.json").write_text("{", encoding="utf-8")
    assert gate.forwarding() is False


def test_secondary_recovers_when_its_pinned_primary_moves_address(monkeypatch, tmp_path, clock):
    # Imported here: a test below needs the gate's paths to be computed inside its own home.
    from dreamference.accounts.accounts_service import AccountsService
    from dreamference.node.node_browser import NodeBrowser
    from dreamference.node.node_settings import NodeSettings

    old, new = "before.invalid", "after.invalid"
    advertised, sent = [old], []
    monkeypatch.setattr(NodeSettings, "pinned_primary", classmethod(lambda cls: "node-p"))
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(lambda cls: [{"node": "node-p", "address": advertised[0], "port": "8000"}]),
    )
    secondary = AccountsService.build_secondary(ca_file=tmp_path / "ca.pem")

    def transport(method, url, headers, body):
        sent.append((method, url))
        if advertised[0] not in url:
            raise OSError(UNREACHABLE)
        return 200, {"ok": True}

    secondary.transport, secondary.clock = transport, clock
    assert secondary.handle("POST", "/oauth/token", {}, b"")[0] == 200
    advertised[0] = new
    assert secondary.handle("POST", "/oauth/token", {}, b"")[0] == 503
    assert secondary.handle("POST", "/oauth/token", {}, b"")[0] == 200
    # A change is never sent twice: the old address got it once, then the new one.
    assert [url.split("/")[2] for _, url in sent[1:]] == [f"{old}:8000", f"{new}:8000"]
