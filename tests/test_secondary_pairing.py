"""Secondary installer pairing against isolated primary fixtures."""

import json
import ssl
import sys
from contextlib import closing
from http import HTTPStatus

import pytest
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

from dreamference.accounts.accounts_secondary import CA_PATH, INFO_PATH, AccountsSecondary
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.node import secondary_pairing as flow
from dreamference.node.join_transport import (
    PAIRING_APPROVE_PATH,
    PAIRING_REQUESTS_PATH,
    PAIRING_STATUS_PATH,
)
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_settings import NodeSettings
from dreamference.node.pairing_requests import PENDING_TTL_S, PairingRequests
from dreamference.node.secondary_pairing import SecondaryPairing
from dreamference.vllm_server.model_gate_tls import CA_CERT, ModelGateTls

PRIMARY = {
    "name": "Fixture primary",
    "address": "primary.example",
    "port": "8080",
    "node": "primary-a",
    "auth": "primary",
}
CONTENT_TYPE = {"content-type": "application/json"}


def _switch(enabled):
    path = ConfigPathResolver.user_path()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"[features]\nnode_pairing_v2 = {str(enabled).lower()}\n")


def _cli(*args):
    with pytest.raises(SystemExit) as result:
        DreamferenceCLIController.run_cli(["node", "request", *args])
    return result.value.code


@pytest.fixture
def secondary(monkeypatch):
    node_id = NodeIdentity.ensure()
    _switch(True)
    key = (
        Ed25519PrivateKey.generate()
        .public_key()
        .public_bytes(Encoding.OpenSSH, PublicFormat.OpenSSH)
        .decode()
    )
    monkeypatch.setattr(NodePairing, "ensure_key", lambda: key)
    monkeypatch.setattr(flow.time, "sleep", lambda _: None)
    return node_id, key


@pytest.fixture
def primary(tmp_path, monkeypatch):
    home = tmp_path / "primary"
    home.mkdir()
    # Separate database and clock from the secondary, with recording at the wire boundary.
    store = AccountsStore(home / "accounts.db", primary_name="fixture")
    with closing(store.db):
        service = AccountsService.build(store)
        clock = [1000.0]
        service.pairing = PairingRequests(store, now=lambda: clock[0])
        store.create_user("fixture-admin", "disposable-fixture-password")
        store.set_role("fixture-admin", "admin")
        calls = []

        def call(method, path, fields, headers=None):
            calls.append((method, path, fields))
            with monkeypatch.context() as remote:
                remote.setattr(NodeSettings, "role", lambda: "primary")
                status, _, answer = service.handle(
                    method, path, {**CONTENT_TYPE, **(headers or {})}, json.dumps(fields).encode()
                )
            return status, answer

        status, login = call(
            "POST",
            "/oauth/token",
            {
                "grant_type": "password",
                "client_id": "secondary-fixture",
                "username": "fixture-admin",
                "password": "disposable-fixture-password",
            },
        )
        assert status == HTTPStatus.OK
        calls.clear()
        yield call, clock, {"authorization": f"Bearer {login['access_token']}"}, calls


@pytest.mark.parametrize("configured", [None, False])
def test_request_switch_off_never_reaches_pairing(configured, monkeypatch, capsys):
    if configured is not None:
        _switch(configured)

    def unexpected():
        pytest.fail("disabled pairing touched discovery")

    monkeypatch.setattr(NodeBrowser, "browse", unexpected)
    assert _cli() == 2
    assert "invalid choice" in capsys.readouterr().err
    assert SecondaryPairing.run(installer=True) == 0


@pytest.mark.parametrize(
    ("selection", "target"),
    [
        ("1", ("primary.example", 8080, "primary-a")),
        ("primary.example", ("primary.example", 8000, None)),
        ("192.0.2.41", ("192.0.2.41", 8000, None)),
        ("[2001:db8::41]", ("2001:db8::41", 8000, None)),
        ("primary.fixture.overlay", ("primary.fixture.overlay", 8000, None)),
    ],
)
def test_installer_selects_primary_and_displays_until_approved(
    selection, target, secondary, primary, monkeypatch, capsys
):
    monkeypatch.setattr(sys.stdin, "isatty", lambda: True)
    monkeypatch.setattr(sys.stdout, "isatty", lambda: True)
    node_id, key = secondary
    call, _, admin, calls = primary
    adverts = [
        dict(PRIMARY, name="Fixture secondary", node="secondary-a", auth=""),
        dict(PRIMARY, name="This node", node=node_id),
        PRIMARY,
    ]
    monkeypatch.setattr(NodeBrowser, "browse", lambda **_: adverts)
    prompts = iter(["yes", selection])
    monkeypatch.setattr("builtins.input", lambda _: next(prompts))
    displayed = []

    def recording(method, path, fields):
        if path == PAIRING_STATUS_PATH:
            output = capsys.readouterr().out
            assert "Fixture primary" in output
            assert "Fixture secondary" not in output
            assert "This node" not in output
            _, pending = call("GET", PAIRING_REQUESTS_PATH, {}, admin)
            (request,) = pending["requests"]
            assert request["node_id"] == node_id
            assert request["code"] in output
            displayed.append(request["code"])
            assert (
                call("POST", PAIRING_APPROVE_PATH, {"id": request["id"]}, admin)[0] == HTTPStatus.OK
            )
        return call(method, path, fields)

    def connect(*chosen):
        assert chosen == target
        return recording

    monkeypatch.setattr(SecondaryPairing, "_connect", connect)
    assert _cli("--installer") == 0
    assert len(displayed) == 1
    terminal = capsys.readouterr().out
    assert terminal.startswith("\r ") and terminal.endswith("Pairing request approved.\n")
    _, _, submission = calls[0]
    assert submission == {"node_id": node_id, "public_key": key, "receipt": submission["receipt"]}
    assert len(submission["receipt"]) == 64
    assert calls[-1] == ("POST", PAIRING_STATUS_PATH, {"receipt": submission["receipt"]})
    assert NodeSettings.pinned_primary() is None


@pytest.mark.parametrize("outcome", ["expired", "refused", "cancelled"])
def test_secondary_terminal_outcomes_stop_display(outcome, secondary, primary, monkeypatch, capsys):
    monkeypatch.setattr(sys.stdin, "isatty", lambda: True)
    monkeypatch.setattr(sys.stdout, "isatty", lambda: True)
    call, clock, admin, calls = primary
    monkeypatch.setattr(NodeBrowser, "browse", lambda **_: [])
    monkeypatch.setattr("builtins.input", lambda _: "primary.example")
    started = []

    def recording(method, path, fields):
        if outcome == "refused" and method == "POST" and path == PAIRING_REQUESTS_PATH:
            return HTTPStatus.TOO_MANY_REQUESTS, {}
        if method == "POST" and path == PAIRING_STATUS_PATH:
            started.append(capsys.readouterr().out)
            if outcome == "cancelled":
                raise KeyboardInterrupt
            clock[0] += PENDING_TTL_S
        return call(method, path, fields)

    monkeypatch.setattr(SecondaryPairing, "_connect", lambda *_: recording)
    assert _cli() == (130 if outcome == "cancelled" else 1)
    final = capsys.readouterr().out
    assert outcome in final.lower()
    if outcome == "refused":
        assert "Comparison code" not in final
    else:
        assert len(started) == 1 and "Comparison code:" in started[0]
        assert final.startswith("\r ")
    if outcome == "cancelled":
        receipt = calls[0][2]["receipt"]
        assert calls[-1] == ("DELETE", PAIRING_REQUESTS_PATH, {"receipt": receipt})
        assert call("GET", PAIRING_REQUESTS_PATH, {}, admin)[1]["requests"] == []
        assert call("POST", PAIRING_STATUS_PATH, {"receipt": receipt})[0] == HTTPStatus.NOT_FOUND


def test_cancellation_requires_the_receipt_and_cannot_revoke_approval(secondary, primary):
    node_id, key = secondary
    call, _, admin, _ = primary
    receipt = {"receipt": "b" * 64}
    status, request = call(
        "POST", PAIRING_REQUESTS_PATH, {"node_id": node_id, "public_key": key, **receipt}
    )
    assert status == HTTPStatus.CREATED
    wrong = {"receipt": "a" * 64}
    assert call("DELETE", PAIRING_REQUESTS_PATH, wrong)[0] == HTTPStatus.NOT_FOUND
    assert call("POST", PAIRING_APPROVE_PATH, {"id": request["id"]}, admin)[0] == HTTPStatus.OK
    assert call("DELETE", PAIRING_REQUESTS_PATH, receipt)[0] == HTTPStatus.NOT_FOUND
    assert call("POST", PAIRING_STATUS_PATH, receipt)[1]["status"] == "approved"


@pytest.mark.parametrize(
    "scenario", ["first-contact", "stale-advert", "rotated-pin", "secondary-gate"]
)
def test_only_verified_primary_receives_the_receipt(scenario, tmp_path, monkeypatch):
    node = PRIMARY["node"]
    pem = (ModelGateTls.ensure(tmp_path / "tls", [PRIMARY["address"]]) / CA_CERT).read_bytes()
    fingerprint = ModelGateTls.fingerprint(pem)
    calls = []

    def send(address, port, context, method, path, fields=None):
        calls.append(path)
        assert address == PRIMARY["address"] and port == 8080
        if path == CA_PATH:
            assert context.verify_mode == ssl.CERT_NONE and fields is None
            return HTTPStatus.OK, pem
        assert context.verify_mode == ssl.CERT_REQUIRED
        if path == INFO_PATH:
            primary_id = "another-primary" if scenario == "secondary-gate" else node
            return HTTPStatus.OK, json.dumps(
                {"node_id": node, "primary_id": primary_id, "ca_fingerprint_sha256": fingerprint}
            ).encode()
        assert path == PAIRING_REQUESTS_PATH and method == "POST"
        assert fields == {"receipt": "a" * 64}
        return HTTPStatus.CREATED, b'{"status":"pending"}'

    if scenario == "rotated-pin":
        other = ModelGateTls.ensure(tmp_path / "other", [PRIMARY["address"]]) / CA_CERT
        pin = AccountsSecondary.ca_path(node)
        pin.parent.mkdir(parents=True)
        pin.write_bytes(other.read_bytes())
    monkeypatch.setattr(SecondaryPairing, "_send", send)
    expected = "other-node" if scenario == "stale-advert" else None
    if scenario == "first-contact":
        call = SecondaryPairing._connect(PRIMARY["address"], 8080, expected)
        assert call("POST", PAIRING_REQUESTS_PATH, {"receipt": "a" * 64})[0] == HTTPStatus.CREATED
        assert calls == [CA_PATH, INFO_PATH, PAIRING_REQUESTS_PATH]
        assert not AccountsSecondary.ca_path(node).exists()
    else:
        with pytest.raises(OSError):
            SecondaryPairing._connect(PRIMARY["address"], 8080, expected)
        assert calls == [CA_PATH, INFO_PATH]
