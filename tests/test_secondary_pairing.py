"""Secondary installer pairing against isolated primary fixtures."""

import base64
import dataclasses
import datetime
import http.server
import json
import shutil
import socket
import ssl
import sys
import threading
from contextlib import closing, contextmanager
from http import HTTPStatus
from pathlib import Path

import pytest
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, rsa
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.serialization import (
    Encoding,
    NoEncryption,
    PrivateFormat,
    PublicFormat,
)

from dreamference.accounts.accounts_secondary import CA_PATH, INFO_PATH, AccountsSecondary
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.node import secondary_pairing as flow
from dreamference.node.cluster_join import ClusterJoin
from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.emergency import _locate_primary
from dreamference.node.join_transport import (
    PAIRING_APPROVE_PATH,
    PAIRING_COMPLETE_PATH,
    PAIRING_PREPARE_PATH,
    PAIRING_REQUESTS_PATH,
    PAIRING_STATUS_PATH,
)
from dreamference.node.move_primary import MovePrimary
from dreamference.node.node_admin_runtime import PIN_COMMENT, NodeAdminRuntime
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_leave import NodeLeave
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_serve import NodeServe
from dreamference.node.node_settings import NodeSettings
from dreamference.node.pairing_requests import PENDING_TTL_S, PairingRequests
from dreamference.node.primary_link import PrimaryLink
from dreamference.node.primary_trust import PRIMARY_ORGANIZATION
from dreamference.node.secondary_pairing import (
    AT_THE_PRIMARY,
    FIRST_MACHINE,
    FOUND,
    KEY_GONE,
    NONE_FOUND,
    SecondaryPairing,
)
from dreamference.node.secondary_pairing_record import SecondaryPairingRecord
from dreamference.node.service_key import ServiceKey
from dreamference.vllm_server import host_root_helper
from dreamference.vllm_server.model_gate_tls import CA_CERT, CA_KEY, ModelGateTls

PRIMARY = {
    "name": "Fixture primary",
    "address": "primary.example",
    "port": "8080",
    "node": "primary-a",
    "auth": "primary",
}
CONTENT_TYPE = {"content-type": "application/json"}
HOST_KEY = "ssh-ed25519 " + "A" * 68
FINGERPRINT = "ab" * 32
SIGNER = base64.b64encode(
    rsa.generate_private_key(public_exponent=65537, key_size=3072)
    .public_key()
    .public_bytes(Encoding.DER, PublicFormat.SubjectPublicKeyInfo)
).decode()
PRIMARY_ID = "5f0c1f5e-3f2b-4c4d-9f43-0d4a8f1f7c11"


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
    private = Ed25519PrivateKey.generate()
    key = private.public_key().public_bytes(Encoding.OpenSSH, PublicFormat.OpenSSH).decode()
    NodePairing.key_path().parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    NodePairing.key_path().write_bytes(
        private.private_bytes(Encoding.PEM, PrivateFormat.OpenSSH, NoEncryption())
    )
    monkeypatch.setattr(NodePairing, "ensure_key", lambda: key)
    monkeypatch.setattr(flow.time, "sleep", lambda _: None)
    monkeypatch.setattr(SecondaryPairing, "_host_key", lambda: HOST_KEY)
    monkeypatch.setattr(SecondaryPairing, "_account", lambda: "tester")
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


def test_request_switch_off_never_reaches_pairing(monkeypatch, capsys):
    _switch(False)

    def unexpected():
        pytest.fail("disabled pairing touched discovery")

    monkeypatch.setattr(NodeBrowser, "browse", unexpected)
    assert _cli() == 2
    assert "invalid choice" in capsys.readouterr().err
    assert SecondaryPairing.run(installer=True) == 1


@pytest.mark.parametrize(
    ("answers", "code"),
    [([""], FIRST_MACHINE), (["y"], FIRST_MACHINE), (["n", ""], 1)],
)
def test_the_installer_offers_a_first_machine_when_it_finds_no_primary(
    answers, code, secondary, monkeypatch, capsys
):
    """FRONTDOOR R2; with "n" a primary on another network can still be typed in."""
    monkeypatch.setattr(sys.stdin, "isatty", lambda: True)
    monkeypatch.setattr(sys.stdout, "isatty", lambda: True)
    monkeypatch.setattr(NodeBrowser, "browse", lambda **_: [dict(PRIMARY, auth="")])
    NodeSettings.write_value("unpaired", True)
    prompts = iter(answers)
    monkeypatch.setattr("builtins.input", lambda _: next(prompts))
    assert _cli("--installer") == code
    assert next(prompts, None) is None
    assert NONE_FOUND in capsys.readouterr().out
    assert NodeSettings.read_value("unpaired") is (code != FIRST_MACHINE)


@pytest.mark.parametrize(
    ("selection", "target"),
    [
        ("1", ("primary.example", 443, "primary-a")),
        ("primary.example", ("primary.example", 443, None)),
        ("192.0.2.41", ("192.0.2.41", 443, None)),
        ("[2001:db8::41]", ("2001:db8::41", 443, None)),
        ("primary.fixture.overlay", ("primary.fixture.overlay", 443, None)),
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
    prompts = iter([selection])
    monkeypatch.setattr("builtins.input", lambda _: next(prompts))
    displayed = []

    def recording(method, path, fields):
        if path == PAIRING_STATUS_PATH:
            output = capsys.readouterr().out
            assert output.startswith(FOUND + "\n  1. Fixture primary")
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
        return PrimaryLink("primary-a", FINGERPRINT, recording)

    finished = []

    def finish(call, record, *, quiet=False):  # the completion itself: test_e2e_node_request.py
        assert call is recording and not quiet
        finished.append(record)
        return 0

    monkeypatch.setattr(SecondaryPairing, "_connect", connect)
    monkeypatch.setattr(SecondaryPairing, "_finish", finish)
    assert _cli("--installer") == 0
    assert len(displayed) == 1
    terminal = capsys.readouterr().out
    assert terminal.startswith("\r ") and terminal.endswith("Pairing request approved.\n")
    _, _, submission = calls[0]
    assert submission == {"node_id": node_id, "public_key": key, "receipt": submission["receipt"]}
    assert len(submission["receipt"]) == 64
    assert calls[-1] == ("POST", PAIRING_STATUS_PATH, {"receipt": submission["receipt"]})
    (record,) = finished
    assert record == SecondaryPairingRecord.read(node_id), "what a stopped run continues from"
    assert (record.address, record.port) == target[:2]
    assert (record.primary_id, record.ca_fingerprint) == ("primary-a", FINGERPRINT)
    assert (record.receipt, record.public_key) == (submission["receipt"], key)
    assert record.host_key == HOST_KEY


@pytest.mark.parametrize(
    ("status", "reason"),
    [(404, "pairing is off"), (409, "ten minutes"), (429, "Five requests")],
)
def test_new_request_explains_primary_refusal(status, reason, capsys):
    link = PrimaryLink("primary-a", FINGERPRINT, lambda *_: (status, {}))
    assert SecondaryPairing._request(link, ("primary.example", 443), {}, "") == 1
    assert reason in capsys.readouterr().out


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

    link = PrimaryLink("primary-a", FINGERPRINT, recording)
    monkeypatch.setattr(SecondaryPairing, "_connect", lambda *_: link)
    assert _cli() == (130 if outcome == "cancelled" else 1)
    final = capsys.readouterr().out
    assert outcome in final.lower()
    assert SecondaryPairingRecord.read(secondary[0]) is None
    assert NodeSettings.pinned_primary() is None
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
        link = SecondaryPairing._connect(PRIMARY["address"], 8080, expected)
        assert (link.node, link.ca_fingerprint) == (node, fingerprint)
        assert (
            link.call("POST", PAIRING_REQUESTS_PATH, {"receipt": "a" * 64})[0] == HTTPStatus.CREATED
        )
        assert calls == [CA_PATH, INFO_PATH, PAIRING_REQUESTS_PATH]
        assert not AccountsSecondary.ca_path(node).exists()
    else:
        with pytest.raises(OSError):
            SecondaryPairing._connect(PRIMARY["address"], 8080, expected)
        assert calls == [CA_PATH, INFO_PATH]


def test_a_resumed_request_goes_only_to_the_primary_it_was_sent_to(tmp_path, monkeypatch):
    pem = (ModelGateTls.ensure(tmp_path / "tls", [PRIMARY["address"]]) / CA_CERT).read_bytes()
    info = {
        "node_id": PRIMARY["node"],
        "primary_id": PRIMARY["node"],
        "ca_fingerprint_sha256": ModelGateTls.fingerprint(pem),
    }
    answers = {CA_PATH: pem, INFO_PATH: json.dumps(info).encode()}
    monkeypatch.setattr(SecondaryPairing, "_send", lambda *sent: (HTTPStatus.OK, answers[sent[4]]))
    target = (PRIMARY["address"], 8080, PRIMARY["node"])
    assert SecondaryPairing._connect(*target, info["ca_fingerprint_sha256"]).node == target[2]
    with pytest.raises(OSError):
        SecondaryPairing._connect(*target, FINGERPRINT)


def test_a_machine_without_an_ssh_server_sends_no_request(secondary, primary, monkeypatch, capsys):
    monkeypatch.setattr(sys.stdin, "isatty", lambda: True)
    monkeypatch.setattr(sys.stdout, "isatty", lambda: True)
    monkeypatch.setattr(NodeBrowser, "browse", lambda **_: [])
    monkeypatch.setattr("builtins.input", lambda _: "primary.example")
    call, _, _, calls = primary
    link = PrimaryLink("primary-a", FINGERPRINT, call)
    monkeypatch.setattr(SecondaryPairing, "_connect", lambda *_: link)
    monkeypatch.setattr(SecondaryPairing, "_host_key", lambda: None)
    assert _cli() == 1
    assert "SSH server" in capsys.readouterr().out
    assert calls == [] and SecondaryPairingRecord.read(secondary[0]) is None


@pytest.mark.parametrize(
    ("prepare", "complete", "words", "kept"),
    [
        (HTTPStatus.CONFLICT, None, "node remove {node} --local-only", True),
        (HTTPStatus.NOT_FOUND, None, "no longer accepts this approval", False),
        (HTTPStatus.OK, HTTPStatus.CONFLICT, "could not log in to this machine over SSH", True),
        (HTTPStatus.OK, HTTPStatus.INTERNAL_SERVER_ERROR, "status 500", True),
        (HTTPStatus.OK, HTTPStatus.SERVICE_UNAVAILABLE, "status 503", True),
        (HTTPStatus.OK, None, "not finished (connection lost)", True),
    ],
)
def test_an_unfinished_pairing_names_the_cause_and_keeps_what_a_new_run_needs(
    prepare, complete, words, kept, secondary, capsys
):
    node_id, key = secondary
    record = SecondaryPairingRecord(
        address="primary.example",
        port=8000,
        primary_id=PRIMARY_ID,
        ca_fingerprint=FINGERPRINT,
        node_id=node_id,
        request_id="c" * 32,
        receipt="a" * 64,
        public_key=key,
        host_key=HOST_KEY,
        ssh_user="fixture",
    )
    record.save()

    def call(method, path, fields):
        if path == PAIRING_PREPARE_PATH:
            staged = {
                "status": "approved",
                "id": record.request_id,
                "key": f"{key} {PIN_COMMENT}:{PRIMARY_ID}:{node_id}:{SIGNER}",
            }
            return prepare, staged if prepare == HTTPStatus.OK else {}
        assert path == PAIRING_COMPLETE_PATH
        if complete is None:
            raise ConnectionError("connection lost")
        return complete, {}

    assert SecondaryPairing._finish(call, record) == 1
    assert words.format(node=node_id) in capsys.readouterr().out
    assert (SecondaryPairingRecord.read(node_id) == record) is kept
    assert NodeSettings.pinned_primary() is None


def test_a_machine_that_got_another_primary_meanwhile_asks_nothing(secondary, monkeypatch, capsys):
    record = SecondaryPairingRecord(
        "primary.example",
        8000,
        PRIMARY_ID,
        FINGERPRINT,
        secondary[0],
        "c" * 32,
        "a" * 64,
        secondary[1],
        HOST_KEY,
        "fixture",
    )
    monkeypatch.setattr(NodeSettings, "primary_unchosen", lambda: False)
    monkeypatch.setattr(NodeSettings, "pinned_primary", lambda: "another")
    assert SecondaryPairing._finish(lambda *_: pytest.fail("asked the primary"), record) == 1
    assert "it already has another one" in capsys.readouterr().out


def _used(secondary, *, prepare="completed", missing=False):
    """A saved request, and a primary that has used it (`missing`: that has forgotten it)."""
    node_id, key = secondary
    record = SecondaryPairingRecord(
        "primary.example",
        8000,
        PRIMARY_ID,
        FINGERPRINT,
        node_id,
        "c" * 32,
        "a" * 64,
        key,
        HOST_KEY,
        "fixture",
    )
    record.save()
    primary_key = f"ssh-ed25519 AAAAprimary {PIN_COMMENT}:{PRIMARY_ID}:{node_id}:{SIGNER}"
    asked = []

    def call(method, path, fields):
        asked.append((method, path))
        if path == PAIRING_REQUESTS_PATH:
            return HTTPStatus.TOO_MANY_REQUESTS, {}
        if missing:
            return HTTPStatus.NOT_FOUND, {"error": {"code": "request_missing"}}
        status = prepare if path == PAIRING_PREPARE_PATH else "completed"
        if path == PAIRING_STATUS_PATH:
            status = "approved"
        return HTTPStatus.OK, {"status": status, "id": record.request_id, "key": primary_key}

    return record, primary_key, call, asked


def _hold(primary_key, held, follows):
    if held != "absent":
        assert NodeServe.authorize(primary_key, issue_wipe=False, probe_only=held == "staged")
    if follows:
        NodeAdminRuntime.choose_primary(PRIMARY_ID)


def _at_a_terminal(monkeypatch):  # in the test: the capture of its fixtures is another one
    monkeypatch.setattr(sys.stdin, "isatty", lambda: True)
    monkeypatch.setattr(sys.stdout, "isatty", lambda: True)
    monkeypatch.setattr(NodeBrowser, "browse", lambda **_: [])
    monkeypatch.setattr("builtins.input", lambda _: "primary.example")


@pytest.mark.parametrize("command", [SecondaryPairing, ClusterJoin], ids=["request", "join"])
@pytest.mark.parametrize("follows", [False, True], ids=["alone", "follows"])
@pytest.mark.parametrize("prepare", ["approved", "completed"])
def test_a_used_request_whose_key_is_gone_is_closed_and_a_new_one_can_be_sent(
    prepare, follows, command, secondary, monkeypatch, capsys
):
    """#1559: the primary answers a used request the same every time, so a retry changed nothing."""
    _at_a_terminal(monkeypatch)
    record, primary_key, call, asked = _used(secondary, prepare=prepare)
    _hold(primary_key, "absent", follows)
    monkeypatch.setattr(
        SecondaryPairing, "_connect", lambda *_: PrimaryLink(PRIMARY_ID, FINGERPRINT, call)
    )

    def removing(method, path, fields):  # the key goes while the primary answers
        answer = call(method, path, fields)
        if path == PAIRING_COMPLETE_PATH:
            NodeServe.authorized_keys().write_text("")
        return answer

    capsys.readouterr()
    assert command._finish(removing, record) == 1
    said = capsys.readouterr().out
    assert KEY_GONE.format(command=command.command) + "\n" in said, said
    assert "~/.ssh" not in said
    assert list(SecondaryPairingRecord.path().parent.glob("pairing-*.json")) == []
    assert not NodeAdminRuntime.followed()

    # The command it names sends a new request. A join does that on Linux only and elsewhere says so.
    asked.clear()
    capsys.readouterr()
    assert command.run() == 1
    if command is ClusterJoin and not sys.platform.startswith("linux"):
        assert "needs Linux in this release" in capsys.readouterr().out and asked == []
        return
    assert ("POST", PAIRING_REQUESTS_PATH) in asked, capsys.readouterr().out


@pytest.mark.parametrize("prepare", ["approved", "completed"])
@pytest.mark.parametrize("held", ["staged", "full"])
def test_a_used_request_whose_key_is_there_ends_in_a_membership(
    prepare, held, secondary, monkeypatch, capsys
):
    _at_a_terminal(monkeypatch)
    record, primary_key, call, _ = _used(secondary, prepare=prepare)
    _hold(primary_key, held, follows=False)
    assert SecondaryPairing._finish(call, record) == 0
    assert "now a member" in capsys.readouterr().out
    assert list(NodeServe.paired_keys().values()) == [PRIMARY_ID]
    assert NodeSettings.pinned_primary() == PRIMARY_ID


def test_a_used_request_whose_key_cannot_be_promoted_is_kept(secondary, monkeypatch, capsys):
    """#1559: the key is there, so this one is for a retry."""
    record, primary_key, call, _ = _used(secondary)
    _hold(primary_key, "staged", follows=False)
    monkeypatch.setattr(NodeServe, "authorize", lambda *_, **__: False)
    assert SecondaryPairing._finish(call, record) == 1
    assert "can be written" in capsys.readouterr().out
    assert SecondaryPairingRecord.read(secondary[0]) == record


def test_an_expired_request_for_a_service_key_leaves_the_node_with_its_primary(
    secondary, monkeypatch, capsys
):
    """#6457: this node followed its primary before it asked; it stays so without an approval."""
    _at_a_terminal(monkeypatch)
    record, _, call, _ = _used(secondary, missing=True)
    dataclasses.replace(record, followed_before=True).save()
    NodeAdminRuntime.choose_primary(PRIMARY_ID)
    monkeypatch.setattr(
        SecondaryPairing, "_connect", lambda *_: PrimaryLink(PRIMARY_ID, FINGERPRINT, call)
    )
    assert SecondaryPairing.run() == 1
    assert "That request expired." in capsys.readouterr().out
    assert NodeSettings.pinned_primary() == PRIMARY_ID


@pytest.mark.parametrize("keyed", [False, True], ids=["no-key", "key"])
def test_an_expired_request_for_a_service_key_is_no_success_without_the_key(
    keyed, secondary, monkeypatch, capsys
):
    """#6457: the primary's SSH key was here before the request, so it does not prove the answer."""
    _at_a_terminal(monkeypatch)
    record, primary_key, call, _ = _used(secondary, missing=True)
    _hold(primary_key, "full", follows=True)
    dataclasses.replace(record, followed_before=True).save()
    if keyed:
        ServiceKey.write("sk-ragon-held")
    monkeypatch.setattr(
        SecondaryPairing, "_connect", lambda *_: PrimaryLink(PRIMARY_ID, FINGERPRINT, call)
    )
    code, said = SecondaryPairing.run(), capsys.readouterr().out
    assert (code, "now a member" in said) == ((0, True) if keyed else (1, False)), said
    assert ("That request expired." in said) is not keyed
    assert NodeSettings.pinned_primary() == PRIMARY_ID and NodeServe.lets_in(PRIMARY_ID)


@pytest.mark.parametrize("keyed", [False, True], ids=["no-key", "key"])
def test_a_secondary_asks_only_its_own_primary_and_only_without_a_service_key(
    keyed, secondary, monkeypatch, capsys
):
    _at_a_terminal(monkeypatch)
    NodeAdminRuntime.choose_primary("another")
    if keyed:
        ServiceKey.write("sk-ragon-held")
    connected = []
    link = PrimaryLink(PRIMARY_ID, FINGERPRINT, lambda *_: pytest.fail("sent a request"))
    monkeypatch.setattr(SecondaryPairing, "_connect", lambda *_: connected.append(1) or link)
    assert SecondaryPairing.run() == 1
    said = capsys.readouterr().out
    assert ("without a primary" if keyed else "follows another primary (another)") in said
    assert bool(connected) is not keyed and NodeSettings.pinned_primary() == "another"


def test_a_request_of_an_earlier_release_is_still_read(secondary):
    record, *_ = _used(secondary)
    saved = json.loads(SecondaryPairingRecord.path().read_text())
    del saved["followed_before"]
    SecondaryPairingRecord.path().write_text(json.dumps(saved))
    assert SecondaryPairingRecord.read(secondary[0]) == record


@pytest.mark.parametrize("held", ["full", "staged", "absent"])
def test_a_forgotten_request_makes_a_member_only_with_the_primarys_key(
    held, secondary, monkeypatch, capsys
):
    """#1559: a node that let its primary in no more said that it was its member."""
    _at_a_terminal(monkeypatch)
    _, primary_key, call, asked = _used(secondary, missing=True)
    _hold(primary_key, held, follows=True)
    monkeypatch.setattr(
        SecondaryPairing, "_connect", lambda *_: PrimaryLink(PRIMARY_ID, FINGERPRINT, call)
    )
    capsys.readouterr()
    code, said = SecondaryPairing.run(), capsys.readouterr().out
    assert SecondaryPairingRecord.read(secondary[0]) is None
    if held == "full":
        assert code == 0 and "now a member" in said
        return
    assert "That request expired." in said and "now a member" not in said, said
    assert asked[-1] == ("POST", PAIRING_REQUESTS_PATH) and not NodeAdminRuntime.followed()


def test_both_clients_say_the_same_of_a_key_that_is_gone_and_of_a_primary_not_reached():
    source = Path(__file__).resolve().parents[1] / "ragon-rs/remote-node/src/pairing_request.rs"
    text = source.read_text(encoding="utf-8")
    words = KEY_GONE.format(command="ragon node request --switched-on")
    assert f'const KEY_GONE: &str = "{words}";' in text
    trust = source.with_name("primary_trust.rs").read_text(encoding="utf-8")
    assert f'const PRIMARY_ORGANIZATION: &str = "{PRIMARY_ORGANIZATION}";' in trust
    helper = Path(host_root_helper.__file__).read_text(encoding="utf-8")
    assert f'ca_sign "/O={PRIMARY_ORGANIZATION}/CN=' in helper
    advice = AT_THE_PRIMARY.format(command="ragon node request --switched-on")
    assert f'const AT_THE_PRIMARY: &str = "{advice}";' in text


class Ports:
    """A primary's ports below `_send`: what answers on each, and every call that came."""

    def __init__(self, folder, monkeypatch, *, door=True, model=()):
        self.asked = []
        self.pems = {}
        for port in ([443] if door else []) + list(model):
            tls = ModelGateTls.ensure(folder / f"tls-{port}", [PRIMARY["address"]])
            self.pems[port] = (tls / CA_CERT).read_bytes()
        self.other = {}  # what a port answers that belongs to something else
        monkeypatch.setattr(SecondaryPairing, "_send", self.send)
        monkeypatch.setattr(SecondaryPairing, "_decide", self.decide)
        self.records = []

    def send(self, address, port, context, method, path, _fields=None):
        self.asked.append((address, port, method, path))
        if port in self.other:
            return self.other[port]
        if port not in self.pems:
            raise ConnectionRefusedError(111, "Connection refused")
        pem = self.pems[port]
        if path == CA_PATH:
            return HTTPStatus.OK, pem
        assert context.verify_mode == ssl.CERT_REQUIRED
        if context.get_ca_certs(binary_form=True) != [ssl.PEM_cert_to_DER_cert(pem.decode())]:
            raise ssl.SSLCertVerificationError(1, "certificate verify failed")
        if path == INFO_PATH:
            info = {
                "node_id": PRIMARY["node"],
                "primary_id": PRIMARY["node"],
                "ca_fingerprint_sha256": ModelGateTls.fingerprint(pem),
            }
            return HTTPStatus.OK, json.dumps(info).encode()
        assert (method, path) == ("POST", PAIRING_REQUESTS_PATH)
        answer = {"status": "pending", "id": "c" * 32, "code": "ABCD-EFGH-JKMN-PQRS"}
        return HTTPStatus.CREATED, json.dumps(answer).encode()

    def decide(self, _call, record, _code):
        self.records.append(record)
        return 0

    def tried(self):
        return list(dict.fromkeys(port for _, port, *_ in self.asked))

    def requested(self):
        return [port for _, port, _, path in self.asked if path == PAIRING_REQUESTS_PATH]


LINUX = sys.platform.startswith("linux")
# The join is Linux only: elsewhere its cases are skipped and the refusal has its own test below.
JOIN = pytest.param(
    ClusterJoin.join, marks=pytest.mark.skipif(not LINUX, reason="the join needs Linux")
)
COMMANDS = pytest.mark.parametrize("command", [SecondaryPairing.run, JOIN])


def _ask(command, choice, monkeypatch):
    """Runs a command that finds `PRIMARY` advertised: `choice` is typed, or its argument."""
    _at_a_terminal(monkeypatch)
    monkeypatch.setattr(NodeBrowser, "browse", lambda **_: [PRIMARY])
    if choice.startswith("typed "):
        answers = iter([choice.removeprefix("typed ")])
        monkeypatch.setattr("builtins.input", lambda _: next(answers, ""))
        return command()
    return command(address=choice)


@pytest.mark.skipif(LINUX, reason="Linux has the join")
def test_a_join_elsewhere_than_linux_is_refused_and_asks_nothing(
    secondary, tmp_path, monkeypatch, capsys
):
    ports = Ports(tmp_path, monkeypatch)
    assert _ask(ClusterJoin.join, "primary.example", monkeypatch) == 1
    assert "needs Linux in this release" in capsys.readouterr().out
    assert ports.asked == []


@COMMANDS
@pytest.mark.parametrize(
    "choice", ["primary.example", "ragon.local", "192.0.2.41", "typed 1", "typed ragon.local"]
)
def test_a_primary_whose_model_port_is_closed_is_asked_at_its_door(
    command, choice, secondary, tmp_path, monkeypatch, capsys
):
    """#2049: joining and asking knew port 8000 only, which `node door --close-model-port` closes."""
    ports = Ports(tmp_path, monkeypatch)
    assert _ask(command, choice, monkeypatch) == 0, capsys.readouterr().out
    assert ports.tried() == [443] == ports.requested()
    (record,) = ports.records
    assert record.port == 443, "a stopped command goes on at the door"
    assert record.ca_fingerprint == ModelGateTls.fingerprint(ports.pems[443])


@COMMANDS
@pytest.mark.usefixtures("secondary")
@pytest.mark.parametrize(("choice", "port"), [("primary.example", 8000), ("typed 1", 8080)])
@pytest.mark.parametrize("on_443", ["nothing", "another web server"])
def test_a_primary_without_a_door_is_asked_at_its_model_port(
    command, choice, port, on_443, tmp_path, monkeypatch
):
    ports = Ports(tmp_path, monkeypatch, door=False, model=[port])
    if on_443 != "nothing":
        ports.other[443] = HTTPStatus.OK, b"<html>"
    assert _ask(command, choice, monkeypatch) == 0
    assert ports.tried() == [443, port] and ports.requested() == [port]
    assert ports.records[0].port == port


@COMMANDS
@pytest.mark.usefixtures("secondary")
@pytest.mark.parametrize(
    ("choice", "target"),
    [
        ("primary.example:9000", ("primary.example", 9000)),
        ("192.0.2.41:8000", ("192.0.2.41", 8000)),
        ("typed [2001:db8::41]:9000", ("2001:db8::41", 9000)),
    ],
)
def test_an_address_typed_with_a_port_is_taken_as_typed(
    command, choice, target, tmp_path, monkeypatch
):
    ports = Ports(tmp_path, monkeypatch, model=[target[1]])
    assert _ask(command, choice, monkeypatch) == 0
    assert {asked[:2] for asked in ports.asked} == {target}


@COMMANDS
def test_a_certificate_kept_from_before_counts_at_the_door_too(
    command, secondary, tmp_path, monkeypatch, capsys
):
    """The door shows the cluster's authority, the model port the machine's own: one is pinned."""
    ports = Ports(tmp_path, monkeypatch, model=[8000])
    pin = AccountsSecondary.ca_path(PRIMARY["node"])
    pin.parent.mkdir(parents=True)
    pin.write_bytes(ports.pems[8000])
    assert _ask(command, "primary.example", monkeypatch) == 0, capsys.readouterr().out
    assert ports.requested() == [8000], "the door got no request"
    SecondaryPairingRecord.clear()
    del ports.pems[8000]
    ports.asked.clear()
    for choice in ("primary.example", "typed 1"):
        assert _ask(command, choice, monkeypatch) == 1
        assert f"delete {pin}" in capsys.readouterr().out
    assert ports.requested() == []


@pytest.fixture
def certified(tmp_path):
    """Starts a server that says it is the primary.

    It shows one certificate, of a subject and DNS names, on each connection; the last one stays.
    """
    tls = ModelGateTls.ensure(tmp_path / "authority", ["primary.example"])
    pem = (tls / CA_CERT).read_bytes()
    servers = []

    def chain(subject, names):
        authority = x509.load_pem_x509_certificate(pem)
        key = ec.generate_private_key(ec.SECP256R1())
        now = datetime.datetime.now(datetime.UTC)
        alternatives = x509.SubjectAlternativeName([x509.DNSName(name) for name in names])
        leaf = (
            x509.CertificateBuilder()
            .subject_name(x509.Name.from_rfc4514_string(subject))
            .issuer_name(authority.subject)
            .public_key(key.public_key())
            .serial_number(x509.random_serial_number())
            .not_valid_before(now - datetime.timedelta(days=1))
            .not_valid_after(now + datetime.timedelta(days=1))
            .add_extension(
                x509.AuthorityKeyIdentifier.from_issuer_public_key(authority.public_key()),
                critical=False,
            )
            .add_extension(alternatives, critical=False)
            .sign(
                serialization.load_pem_private_key((tls / CA_KEY).read_bytes(), None),
                hashes.SHA256(),
            )
        )
        path = tmp_path / "leaf.pem"
        path.write_bytes(
            leaf.public_bytes(Encoding.PEM)
            + key.private_bytes(Encoding.PEM, PrivateFormat.PKCS8, NoEncryption())
        )
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(path)
        return context

    def start(*shown):
        contexts = [chain(*one) for one in shown]
        asked = []

        class Answers(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                asked.append(self.path)
                info = {
                    "node_id": PRIMARY["node"],
                    "primary_id": PRIMARY["node"],
                    "ca_fingerprint_sha256": ModelGateTls.fingerprint(pem),
                }
                body = pem if self.path == CA_PATH else json.dumps(info).encode()
                self.send_response(HTTPStatus.OK)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            do_POST = do_GET  # noqa: N815 (the name http.server calls)

            def log_message(self, *_args):
                pass

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Answers)
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)

        def select(link, _name, _context):
            link.context = contexts.pop(0) if len(contexts) > 1 else contexts[0]

        context.sni_callback = select
        server.socket = context.wrap_socket(server.socket, server_side=True)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        servers.append(server)
        return server.server_address[1], asked

    yield start, pem
    for server in servers:
        server.shutdown()
        server.server_close()


KNOWN = pytest.mark.parametrize("known", [False, True])
OWN_NAME = ClusterTls.node_name(PRIMARY["node"])
OTHER_NAME = ClusterTls.node_name("22222222-2222-4333-8444-555555555555")
AS_PRIMARY = "CN=ragon-primary,O=ragon-primary"
DOOR = (AS_PRIMARY, ["ragon.local", OWN_NAME])


def _expected(known, pem):
    """The id of the primary that was chosen, its authority pinned; None at a first contact."""
    if not known:
        return None
    pin = AccountsSecondary.ca_path(PRIMARY["node"])
    pin.parent.mkdir(parents=True)
    pin.write_bytes(pem)
    return PRIMARY["node"]


@pytest.mark.usefixtures("secondary")
@KNOWN
def test_another_member_of_the_cluster_is_not_taken_for_its_primary(certified, known):
    """#2095: the cluster's authority certifies every member, so its signature alone is no proof."""
    start, pem = certified
    expected = _expected(known, pem)
    port, asked = start(("CN=node-b,O=ragon-node", [OTHER_NAME]))
    with pytest.raises(OSError, match="not a primary's"):
        SecondaryPairing._connect("127.0.0.1", port, expected)
    assert asked == ([] if known else [CA_PATH]), "nothing is asked of it"
    # The door's own certificate, and one that a machine's own authority made for its model port.
    for shown in (DOOR, ("CN=primary.example", ["primary.example"])):
        port, _ = start(shown)
        assert SecondaryPairing._connect("127.0.0.1", port, expected).node == PRIMARY["node"]


@pytest.mark.usefixtures("secondary")
@KNOWN
@pytest.mark.parametrize("names", [["ragon.local", OTHER_NAME], ["ragon.local"]])
def test_a_primary_whose_certificate_is_of_another_id_is_refused(certified, known, names):
    """#2095: a former primary keeps a primary's certificate and can say the present one's id."""
    start, pem = certified
    expected = _expected(known, pem)
    port, asked = start((AS_PRIMARY, names))
    with pytest.raises(OSError, match=f"does not name node {PRIMARY['node']}"):
        SecondaryPairing._connect("127.0.0.1", port, expected)
    assert asked == ([] if known else [CA_PATH, INFO_PATH]), "nothing but the first reads"


@pytest.mark.usefixtures("secondary")
@KNOWN
def test_every_request_checks_whose_certificate_its_own_connection_shows(certified, known):
    start, pem = certified
    expected = _expected(known, pem)
    reads = [INFO_PATH] if known else [CA_PATH, INFO_PATH]
    port, asked = start(*[DOOR] * len(reads), (AS_PRIMARY, ["ragon.local", OTHER_NAME]))
    link = SecondaryPairing._connect("127.0.0.1", port, expected)
    with pytest.raises(OSError, match="does not name node"):
        link.call("POST", PAIRING_REQUESTS_PATH, {"receipt": "a" * 64})
    assert asked == reads, "the receipt was not sent"


@pytest.mark.usefixtures("secondary")
def test_at_the_doors_port_a_certificate_without_a_role_has_to_name_the_primary_too(
    certified, monkeypatch
):
    start, _pem = certified
    port, asked = start(("CN=primary.example", ["primary.example"]))
    monkeypatch.setattr(flow, "DOOR_PORT", port)
    with pytest.raises(OSError, match="does not name node"):
        SecondaryPairing._connect("127.0.0.1", port, None)
    assert asked == [CA_PATH, INFO_PATH]


@pytest.fixture
def paired_by(secondary, certified, monkeypatch):
    """Ends an approved request at an address; gives what the names lead to, to be changed."""
    start, pem = certified
    monkeypatch.setitem(PRIMARY, "node", PRIMARY_ID)
    names = ["ragon.local", "primary.example", ClusterTls.node_name(PRIMARY_ID)]
    port, _ = start((AS_PRIMARY, names))
    leads_to = dict.fromkeys(("primary.example", "primary.local", "primary"), "127.0.0.1")
    resolve = socket.getaddrinfo

    def resolved(host, *rest, **options):
        return resolve(leads_to.get(str(host).rstrip(".").lower(), host), *rest, **options)

    monkeypatch.setattr(socket, "getaddrinfo", resolved)
    monkeypatch.setattr(NodeBrowser, "browse", lambda **_: [])
    send = SecondaryPairing._send

    def sent(address, port, context, method, path, fields=None):
        if method != "POST":
            return send(address, port, context, method, path, fields)
        status, answer = pair.answers(method, path, fields)
        return status, json.dumps(answer).encode()

    monkeypatch.setattr(SecondaryPairing, "_send", staticmethod(sent))

    def pair(address, fingerprint=None, command=SecondaryPairing, *, meanwhile=None, ends=0):
        """`meanwhile` runs once the primary is verified; `ends` is the exit code."""
        record, primary_key, pair.answers, _ = _used(secondary)
        fingerprint = fingerprint or ModelGateTls.fingerprint(pem)
        record = dataclasses.replace(record, address=address, port=port, ca_fingerprint=fingerprint)
        record.save()
        _hold(primary_key, "full", follows=False)
        call = command._connect(address, port, PRIMARY_ID).call
        if meanwhile:
            meanwhile()
        assert command._finish(call, record) == ends
        assert NodeSettings.pinned_primary() == PRIMARY_ID
        return leads_to

    pair.port = port
    return pair


@pytest.mark.parametrize("command", [SecondaryPairing, ClusterJoin])
@pytest.mark.parametrize("typed", ["primary.example", "Primary.Example."])
def test_a_node_paired_by_a_dns_name_reaches_its_primary_by_it(
    typed, command, paired_by, monkeypatch
):
    """#5516: no announcement crosses a company's networks; the name of the primary does."""
    leads_to = paired_by(typed, command=command)
    by_name = f"https://primary.example:{paired_by.port}"
    assert AccountsSecondary.find_primary(PRIMARY_ID) == by_name
    assert _locate_primary(PRIMARY_ID) == by_name, "the emergency page"

    # The real service over TLS. The address behind the name changes: nothing is done on the node.
    service = AccountsService.build_secondary()
    leads_to["primary.example"] = "127.0.0.3"
    assert service.handle("GET", "/ragon/v1/nodes", {}, b"")[0] == HTTPStatus.SERVICE_UNAVAILABLE
    leads_to["primary.example"] = "127.0.0.1"
    status, _, answer = service.handle("GET", "/ragon/v1/nodes", {}, b"")
    assert (status, answer["node_id"]) == (HTTPStatus.OK, PRIMARY["node"])

    # At home the announcement counts, as before.
    announced = {"node": PRIMARY_ID, "address": "192.0.2.7", "port": "8000"}
    monkeypatch.setattr(NodeBrowser, "browse", lambda **_: [announced])
    assert AccountsSecondary.find_primary(PRIMARY_ID) == "https://192.0.2.7:8000"
    monkeypatch.setattr(NodeBrowser, "browse", lambda **_: [])
    # The name alone proves nothing: it counts for this primary and with its authority pinned.
    assert AccountsSecondary.find_primary("another-primary") is None
    AccountsSecondary.ca_path(PRIMARY_ID).unlink()
    assert AccountsSecondary.find_primary(PRIMARY_ID) is None


def test_a_name_typed_with_the_doors_port_leads_to_the_model_port(paired_by, monkeypatch):
    """The door is asked when the model port is closed, as for an announced primary."""
    monkeypatch.setattr(flow, "DOOR_PORT", paired_by.port)
    paired_by("primary.example")
    assert AccountsSecondary.find_primary(PRIMARY_ID) == "https://primary.example:8000"


@pytest.mark.parametrize("typed", ["127.0.0.1", "primary.local", "primary"])
def test_an_address_or_a_name_of_the_home_network_is_not_kept(typed, paired_by):
    paired_by(typed)
    assert AccountsSecondary.find_primary(PRIMARY_ID) is None
    assert not AccountsSecondary.name_path(PRIMARY_ID).exists()


def test_pairing_by_address_pins_the_approved_accounts_authority(paired_by, certified, monkeypatch):
    _, approved = certified
    unit = AccountsService.unit_dir() / "ragon-accounts.service"
    unit.parent.mkdir(parents=True, exist_ok=True)
    unit.write_text(AccountsService.unit_text())
    calls = []

    def systemctl(*args):
        calls.append(args)
        return 0

    monkeypatch.setattr(AccountsService, "systemctl", systemctl)
    # `follow_role` asks for systemd first; a Mac or Windows host has none.
    which = shutil.which
    monkeypatch.setattr(
        shutil, "which", lambda name, *a, **k: name if name == "systemctl" else which(name, *a, **k)
    )
    paired_by("127.0.0.1")
    assert calls[-1] == ("try-restart", unit.name)
    assert "--secondary" in unit.read_text()
    pin = AccountsSecondary.ca_path(PRIMARY_ID)
    assert pin.is_file()
    assert pin.read_bytes() == approved
    service = AccountsService.build_secondary(f"https://127.0.0.1:{paired_by.port}")
    status, _, answer = service.handle("GET", "/ragon/v1/nodes", {}, b"")
    assert (status, answer["node_id"]) == (HTTPStatus.OK, PRIMARY_ID)


def test_an_authority_the_admin_did_not_approve_is_not_pinned(paired_by):
    """The pairing stands; the name is not kept, because another machine answers at it."""
    paired_by("primary.example", FINGERPRINT)
    assert AccountsSecondary.find_primary(PRIMARY_ID) is None
    assert not AccountsSecondary.ca_path(PRIMARY_ID).exists()


def test_an_authority_pinned_before_is_not_replaced(paired_by):
    pin = AccountsSecondary.ca_path(PRIMARY_ID)
    pin.parent.mkdir(parents=True)
    paired_by("primary.example", meanwhile=lambda: pin.write_bytes(b"pinned before"))
    assert pin.read_bytes() == b"pinned before"
    assert AccountsSecondary.find_primary(PRIMARY_ID) is None


def _leave():
    with NodeAdminRuntime.pin_lock() as pin:
        NodeLeave.clear_credentials(pin, PRIMARY_ID)


@pytest.mark.parametrize(
    "end",
    [
        _leave,
        lambda: NodeAdminRuntime.choose_primary("another-primary"),
        lambda: MovePrimary.drop_ca({"dropCa": PRIMARY_ID}),
    ],
    ids=["left", "changed", "move-undone"],
)
def test_the_name_goes_with_the_authority_it_was_kept_for(end, paired_by, certified):
    """#5516: a later pin of the same primary does not bring the old name back."""
    paired_by("primary.example")
    assert AccountsSecondary.find_primary(PRIMARY_ID)
    end()
    pin = AccountsSecondary.ca_path(PRIMARY_ID)
    assert not pin.exists()
    pin.parent.mkdir(parents=True, exist_ok=True)
    pin.write_bytes(certified[1])
    assert AccountsSecondary.find_primary(PRIMARY_ID) is None


@pytest.mark.parametrize("shown", ["another", "the same"])
def test_the_name_is_kept_only_beside_the_authority_that_is_pinned_then(
    shown, paired_by, certified, tmp_path, monkeypatch
):
    """Another command can change the pin until this one holds the lock."""
    _, approved = certified
    other = (ModelGateTls.ensure(tmp_path / "other", ["primary.example"]) / CA_CERT).read_bytes()
    pin = AccountsSecondary.ca_path(PRIMARY_ID)
    pin.parent.mkdir(parents=True)
    if shown == "another":
        pin.write_bytes(approved)
    lock = NodeAdminRuntime.pin_lock

    @contextmanager
    def after_another():
        with lock() as path:
            if NodeSettings.pinned_primary() == PRIMARY_ID:
                pin.write_bytes(other if shown == "another" else approved)
            yield path

    monkeypatch.setattr(NodeAdminRuntime, "pin_lock", staticmethod(after_another))
    paired_by("primary.example")
    by_name = f"https://primary.example:{paired_by.port}"
    assert pin.read_bytes() == (other if shown == "another" else approved)
    expected = None if shown == "another" else by_name
    assert AccountsSecondary.find_primary(PRIMARY_ID) == expected


def test_the_authority_kept_is_the_one_the_request_was_checked_against(paired_by, monkeypatch):
    """Nothing is fetched again once the pairing is complete: that could fail unnoticed."""

    def refused(*_):
        raise ConnectionRefusedError(111, "Connection refused")

    paired_by(
        "primary.example",
        meanwhile=lambda: monkeypatch.setattr(SecondaryPairing, "_shown_ca", refused),
    )
    by_name = f"https://primary.example:{paired_by.port}"
    assert AccountsSecondary.find_primary(PRIMARY_ID) == by_name


@pytest.mark.parametrize("command", [SecondaryPairing, ClusterJoin])
@pytest.mark.parametrize("missing", [False, True], ids=["remembered", "forgotten"])
def test_a_name_that_could_not_be_saved_is_said_and_saved_by_the_next_run(
    missing, command, paired_by, secondary, monkeypatch, capsys
):
    write, full = ModelGateTls.write_private, [True]

    def written(path, data):
        if full and path == AccountsSecondary.name_path(PRIMARY_ID):
            raise OSError(28, "No space left on device")
        write(path, data)

    monkeypatch.setattr(ModelGateTls, "write_private", written)
    paired_by("primary.example", command=command, ends=1)
    said = capsys.readouterr().out
    assert "No space left on device" in said and f"run `{command.command}` again" in said
    record = SecondaryPairingRecord.read(secondary[0])
    assert record is not None, "what the next run continues from"
    if missing:  # the primary keeps a request for a while only
        _, _, paired_by.answers, _ = _used(secondary, missing=True)
        record.save()
    assert command._resume(record) == 1
    assert SecondaryPairingRecord.read(secondary[0]) == record
    full.clear()
    assert command._resume(record) == 0
    assert SecondaryPairingRecord.read(secondary[0]) is None
    by_name = f"https://primary.example:{paired_by.port}"
    assert AccountsSecondary.find_primary(PRIMARY_ID) == by_name


@COMMANDS
def test_a_primary_that_answers_nowhere_is_named_with_what_to_do(
    command, secondary, tmp_path, monkeypatch, capsys
):
    Ports(tmp_path, monkeypatch, door=False)
    assert _ask(command, "primary.example", monkeypatch) == 1
    said = capsys.readouterr().out
    assert "Could not verify the primary at primary.example." in said
    assert "port 443 (its door): Connection refused" in said
    assert "port 8000: Connection refused" in said
    assert "ragon-admin node door" in said
    assert SecondaryPairingRecord.read(secondary[0]) is None


@COMMANDS
def test_a_key_that_cannot_be_made_is_not_called_the_primarys_fault(
    command, secondary, tmp_path, monkeypatch, capsys
):
    ports = Ports(tmp_path, monkeypatch)
    monkeypatch.setattr(NodePairing, "ensure_key", lambda: None)
    assert _ask(command, "primary.example", monkeypatch) == 1
    said = capsys.readouterr().out
    assert "pairing key" in said and "Could not verify" not in said
    assert ports.requested() == []
