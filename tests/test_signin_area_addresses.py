"""Accounts on, then the agent starts: the node's own machine by its two addresses.

The sign-in tests before these ran against another machine's secure address or a stub. A node's own
machine reaches its gate by plain http on the local address and by its secure name (a certificate of
the node's own CA, which the machine does not trust until the launcher pins it). Here the real accounts
service stands behind the real gate on a plain local port and behind one with a self-made certificate,
both on ports the test picks inside its own temp space, and the same first-account run is driven
through each. See scratch report tests-signin-area-0991 for the grid these rows come from.
"""

import asyncio
import http.client
import json
import re
import ssl
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.node import NodePairing
from dreamference.vllm_server.model_gate_service import ModelGateService
from dreamference.vllm_server.model_gate_tls import ModelGateTls

ROOT = Path(__file__).resolve().parent.parent
PASSWORD = "t-pass-1"


class Idle(BaseHTTPRequestHandler):
    """A stand-in model server: nothing here asks it anything."""

    def log_message(self, message_format, *args):
        return


def run_gate(state_dir, tls_dir, accounts_port):
    """The gate on a port the test picks, its accounts upstream the test's own service."""
    upstream = ThreadingHTTPServer(("127.0.0.1", 0), Idle)
    threading.Thread(target=upstream.serve_forever, daemon=True).start()
    loop = asyncio.new_event_loop()
    service = ModelGateService(
        ("127.0.0.1", 0),
        ("127.0.0.1", upstream.server_address[1]),
        str(state_dir),
        accounts=("127.0.0.1", accounts_port),
        tls_dir=str(tls_dir) if tls_dir else None,
    )
    port = loop.run_until_complete(service.start())
    thread = threading.Thread(target=loop.run_forever, daemon=True)
    thread.start()
    return {"loop": loop, "thread": thread, "service": service, "upstream": upstream, "port": port}


def stop_gate(gate):
    loop, service = gate["loop"], gate["service"]
    loop.call_soon_threadsafe(service.server.close)
    loop.call_soon_threadsafe(loop.stop)
    gate["thread"].join(10)

    async def finish():
        pending = asyncio.all_tasks() - {asyncio.current_task()}
        for task in pending:
            task.cancel()
        await asyncio.gather(*pending, return_exceptions=True)

    loop.run_until_complete(finish())
    loop.close()
    gate["upstream"].shutdown()
    gate["upstream"].server_close()


@pytest.fixture
def accounts(tmp_path):
    """The real accounts service on a port of its own; returns the store and the port."""
    store = AccountsStore(tmp_path / "acc" / "accounts.db", primary_name="box")
    oauth = AccountsService.build(store)
    httpd = AccountsService.server(oauth, port=0)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    yield {"store": store, "port": httpd.server_address[1]}
    httpd.shutdown()
    httpd.server_close()


@pytest.fixture(params=["plain", "secure"])
def node(request, tmp_path, accounts):
    """One gate in front of the accounts service: plain http, or https with a self-made CA."""
    state = tmp_path / "gate"
    state.mkdir()
    (state / "node.json").write_text(
        json.dumps({"node_id": "id-1", "name": "box", "primary_id": None}), encoding="utf-8"
    )
    tls = None
    if request.param == "secure":
        folder = ModelGateTls.ensure(tmp_path / "tls", ["localhost"])
        assert ModelGateTls.stage(folder, state)
        tls = state / "tls"
    gate = run_gate(state, tls, accounts["port"])
    gate.update(kind=request.param, ca=tmp_path / "tls" / "ca.pem", accounts=accounts)
    yield gate
    stop_gate(gate)


def ask(node, method, path, body=None, token=None, trust=True, headers=None):  # noqa: PLR0913
    """One request to the gate at its own address; returns status and parsed body."""
    sent = dict(headers or {})
    if token:
        sent["Authorization"] = f"Bearer {token}"
    raw = None
    if body is not None:
        raw = json.dumps(body).encode()
        sent["Content-Type"] = "application/json"
    if node["kind"] == "plain":
        connection = http.client.HTTPConnection("127.0.0.1", node["port"], timeout=10)
    else:
        context = (
            ssl.create_default_context(cafile=str(node["ca"]))
            if trust
            else ssl.create_default_context()
        )
        connection = http.client.HTTPSConnection(
            "127.0.0.1", node["port"], timeout=10, context=context
        )
    try:
        connection.request(method, path, body=raw, headers=sent)
        response = connection.getresponse()
        data = response.read()
    finally:
        connection.close()
    try:
        return response.status, json.loads(data or b"{}")
    except ValueError:
        return response.status, {"text": data.decode(errors="replace")}


def first_account(node, name="t-alice"):
    status, body = ask(node, "POST", "/ragon/v1/users", {"username": name, "password": PASSWORD})
    assert status == 200, body
    return body["access_token"]


def test_a_node_with_no_account_tells_its_own_machine_it_may_make_the_first(node):
    status, body = ask(node, "GET", "/ragon/v1/setup")
    assert status == 200
    assert body["setup"] is True and body["local"] is True
    assert body["accounts"] is True


def test_setup_local_is_loopback_only_and_says_accounts_stay_on_once_an_account_exists(node):
    first_account(node)
    body = ask(node, "GET", "/ragon/v1/setup")[1]
    assert body["setup"] is False and body["accounts"] is True and body["local"] is True


def test_the_first_account_is_made_by_the_first_run_form_path_at_either_address(node):
    token = first_account(node)
    assert ask(node, "GET", "/ragon/v1/setup")[1]["setup"] is False
    status, me = ask(node, "GET", "/ragon/v1/users/me", token=token)
    assert status == 200 and me["username"] == "t-alice"


def test_terminal_password_grant_does_not_enrol_a_client(node):
    existing = first_account(node)
    path = "/ragon/v1/users/me"
    assert not NodePairing.nodes_dir().exists()
    assert not NodePairing.key_path().exists()
    store = node["accounts"]["store"]
    assert store.db.execute("SELECT COUNT(*) FROM bindings").fetchone()[0] == 0
    assert store.db.execute("SELECT COUNT(*) FROM users WHERE service = 1").fetchone()[0] == 0

    grant = {"grant_type": "password", "username": "t-alice", "client_id": "ragon"}
    status, refused = ask(node, "POST", "/oauth/token", {**grant, "password": "fixture-wrong"})
    assert status == 400
    assert refused.get("error") == "invalid_grant"
    assert ask(node, "GET", path, token=existing)[0] == 200

    status, answer = ask(node, "POST", "/oauth/token", {**grant, "password": PASSWORD})
    assert status == 200
    status, me = ask(node, "GET", path, token=answer["access_token"])
    assert status == 200
    assert me["username"] == "t-alice"
    assert ask(node, "GET", path, token=existing)[0] == 200
    assert not NodePairing.nodes_dir().exists()
    assert not NodePairing.key_path().exists()
    assert store.db.execute("SELECT COUNT(*) FROM bindings").fetchone()[0] == 0
    assert store.db.execute("SELECT COUNT(*) FROM users WHERE service = 1").fetchone()[0] == 0


def test_the_first_account_cannot_be_forged_local_from_another_machine(node, monkeypatch):
    monkeypatch.setattr(ModelGateService, "is_loopback", classmethod(lambda cls, peer: False))
    monkeypatch.setattr(
        ModelGateService, "on_this_machine", classmethod(lambda cls, writer, peer: False)
    )
    status, _ = ask(
        node,
        "POST",
        "/ragon/v1/users",
        {"username": "t-jane", "password": PASSWORD},
        headers={"X-Ragon-Local": "1"},
    )
    assert status == 403
    assert node["accounts"]["store"].first_account_open()


def test_the_account_read_stub_answers_a_signed_in_user_at_either_address(node):
    token = first_account(node)
    status, body = ask(node, "GET", "/backend-api/accounts/check", token=token)
    assert status == 200
    entry = body["accounts"][0]
    assert entry["name"] == "t-alice"
    assert entry["workspace_backend_origin"] == "NO_CONSTRAINT"


def test_a_signed_out_session_cannot_refresh_at_either_address(node):
    first_account(node)
    status, body = ask(
        node,
        "POST",
        "/oauth/token",
        {
            "grant_type": "password",
            "username": "t-alice",
            "password": PASSWORD,
            "client_id": "t-client",
        },
    )
    assert status == 200
    refresh = body["refresh_token"]
    again = {"grant_type": "refresh_token", "refresh_token": refresh, "client_id": "t-client"}
    assert ask(node, "POST", "/oauth/token", again)[0] == 200
    assert ask(node, "POST", "/oauth/revoke", {"token": refresh, "client_id": "t-client"})[0] == 200
    assert ask(node, "POST", "/oauth/token", again)[0] == 400


def test_a_second_account_signs_in_beside_the_first(node):
    first_account(node)
    status, body = ask(
        node,
        "POST",
        "/oauth/token",
        {
            "grant_type": "password",
            "username": "t-bob",
            "password": PASSWORD,
            "client_id": "t-client",
            "create": "1",
        },
    )
    assert status == 200 and body["access_token"]


def test_the_secure_address_is_refused_by_a_client_that_does_not_pin_its_certificate(node):
    """The readiness wait of 0.9.9 asked as such a client: a node's own certificate is not trusted until pinned."""
    if node["kind"] != "secure":
        pytest.skip("only the secure address has a certificate to trust")
    with pytest.raises(ssl.SSLError):
        ask(node, "GET", "/ragon/v1/info", trust=False)
    assert ask(node, "GET", "/ragon/v1/info")[0] == 200


# ---- the two faults of 0.9.9, as contracts between the launcher and the files it depends on ----


def loopback_http_base_is_written(source):
    """The launcher writes `chatgpt_base_url = "{gate}/backend-api/"` for whatever gate it uses."""
    return 'doc["chatgpt_base_url"] = value(format!("{gate}/backend-api/"))' in source


def test_a_loopback_http_base_address_is_accepted_by_codexs_account_read():
    """The launcher gives a node's own machine a plain http base address, so Codex must accept it.

    0.9.9 wrote it and Codex's workspace check refused every non-https origin, so the agent did not
    start after the first account. Either the launcher moves the base address to https or a patch
    makes the check accept loopback http; one of the two must exist.
    """
    source = (ROOT / "ragon-rs" / "src" / "lib.rs").read_text(encoding="utf-8")
    assert loopback_http_base_is_written(source)
    patches = "\n".join(
        p.read_text(errors="replace", encoding="utf-8")
        for p in (ROOT / "codex-patches").glob("*.patch")
    )
    accepts_loopback = (
        bool(re.search(r"workspace_routing\.rs", patches)) and "loopback" in patches.lower()
    )
    moves_to_https = 'chatgpt_base_url"] = value(format!("{gate}' not in source
    assert accepts_loopback or moves_to_https


def test_the_readiness_wait_trusts_the_nodes_pinned_certificate_before_it_asks():
    """A secure address with the node's own certificate must not hang the wait.

    `wait_for_model` asks with `proxy::direct_client`, which trusts only a CA set by
    `proxy::trust_node_ca`. In 0.9.9 the pin was read after the wait (`auth::start` follows it), so
    an address of the node's own CA never answered. The CA must be trusted before the first request.
    """
    source = (ROOT / "ragon-rs" / "src" / "lib.rs").read_text(encoding="utf-8")
    body = source.split("pub async fn prepare_args", 1)[1]
    wait = body.find("wait_for_model_within(&host")
    assert wait > 0
    before = body[:wait]
    assert "trust_node_ca" in before or "trust_pinned_ca" in before or "auth::pin" in before, (
        "no step before the readiness wait trusts the pinned CA"
    )
