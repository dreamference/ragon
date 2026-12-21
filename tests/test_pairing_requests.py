import json
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from pathlib import Path
from threading import Barrier

import pytest
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

from dreamference.accounts.accounts_oauth import AccountsOauth
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import ROLE_ADMIN, ROLE_USER, AccountsStore
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.node.join_transport import (
    PAIRING_APPROVE_PATH,
    PAIRING_MESSENGER_PATH,
    PAIRING_REQUESTS_PATH,
    PAIRING_STATUS_PATH,
)
from dreamference.node.node_settings import NodeSettings
from dreamference.node.pairing_requests import PairingRequests


def _switch(enabled: bool) -> None:
    config = ConfigPathResolver.user_path()
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text(f"[features]\nnode_pairing_v2 = {str(enabled).lower()}\n")


def _key() -> str:
    return (
        Ed25519PrivateKey.generate()
        .public_key()
        .public_bytes(Encoding.OpenSSH, PublicFormat.OpenSSH)
        .decode("ascii")
    )


def _fields(index: int, public_key: str) -> dict[str, str]:
    return {"node_id": f"node-{index}", "receipt": f"{index:064x}", "public_key": public_key}


def _request(
    service: AccountsOauth,
    path: str,
    fields: dict[str, str] | None = None,
    authorization: str = "",
) -> tuple[int, dict]:
    method = "GET" if fields is None else "POST"
    headers = {"content-type": "application/json", "authorization": authorization}
    status, _, answer = service.handle(method, path, headers, json.dumps(fields).encode())
    return status, answer


def _signin(service: AccountsOauth, username: str, *, admin: bool = True) -> str:
    password = "disposable-fixture-password"
    service.store.create_user(username, password)
    service.store.set_role(username, ROLE_ADMIN if admin else ROLE_USER)
    status, answer = _request(
        service,
        "/oauth/token",
        {
            "grant_type": "password",
            "client_id": "pairing-fixture",
            "username": username,
            "password": password,
        },
    )
    assert status == 200
    return f"Bearer {answer['access_token']}"


@pytest.fixture
def clock() -> list[float]:
    return [1_000.0]


@pytest.fixture
def audit() -> list[str]:
    return []


@pytest.fixture
def store(tmp_path: Path, audit: list[str]):
    store = AccountsStore(tmp_path / "accounts.db", primary_name="fixture", audit_sink=audit.append)
    with closing(store.db):
        yield store


@pytest.fixture
def service(store: AccountsStore, clock: list[float]) -> AccountsOauth:
    NodeSettings.set_self_primary()
    service = AccountsService.build(store)
    service.pairing = PairingRequests(store, now=lambda: clock[0])
    return service


def test_queue_reports_overflow_once_per_episode(
    service: AccountsOauth, clock: list[float], audit: list[str]
) -> None:
    _switch(True)
    admin = _signin(service, "fixture-admin")
    public_key = _key()
    for index in range(1, 6):
        assert _request(service, PAIRING_REQUESTS_PATH, _fields(index, public_key))[0] == 201
    for index in (6, 7):
        assert _request(service, PAIRING_REQUESTS_PATH, _fields(index, public_key))[0] == 429
    status, primary = _request(service, PAIRING_REQUESTS_PATH, authorization=admin)
    assert status == 200
    assert len(primary["requests"]) == 5
    assert primary["overflow"] is True
    assert sum("event=node_pairing_overflow " in line for line in audit) == 1

    clock[0] += 600
    for index in range(6, 11):
        assert _request(service, PAIRING_REQUESTS_PATH, _fields(index, public_key))[0] == 201
    _, primary = _request(service, PAIRING_REQUESTS_PATH, authorization=admin)
    assert primary["overflow"] is False
    assert _request(service, PAIRING_REQUESTS_PATH, _fields(11, public_key))[0] == 429
    assert sum("event=node_pairing_overflow " in line for line in audit) == 2


def test_comparison_code_matches_on_both_sides_without_grant(
    service: AccountsOauth, audit: list[str]
) -> None:
    _switch(True)
    admin = _signin(service, "fixture-admin")
    fields = _fields(1, _key())
    submitted = {**fields, "public_key": fields["public_key"] + " fixture-comment"}
    status, secondary = _request(service, PAIRING_REQUESTS_PATH, submitted)
    assert status == 201 and secondary["status"] == "pending"
    assert (
        secondary["code"]
        == _request(service, PAIRING_STATUS_PATH, {"receipt": fields["receipt"]})[1]["code"]
    )
    status, primary = _request(service, PAIRING_REQUESTS_PATH, authorization=admin)
    assert status == 200
    assert primary["requests"] == [{k: secondary[k] for k in ("id", "node_id", "expires", "code")}]
    assert _request(service, PAIRING_REQUESTS_PATH, fields) == (200, secondary)
    assert _request(service, PAIRING_STATUS_PATH, {"receipt": secondary["code"]})[0] == 404
    assert _request(service, PAIRING_APPROVE_PATH, {"id": secondary["code"]}, admin)[0] == 404
    assert not service.pairing.take_grant(
        fields["receipt"], fields["node_id"], fields["public_key"]
    )
    assert _request(service, PAIRING_REQUESTS_PATH, {**fields, "public_key": _key()})[0] == 409
    invalid = _fields(3, fields["public_key"] + "\n")
    assert _request(service, PAIRING_REQUESTS_PATH, invalid)[0] == 400
    status, other = _request(service, PAIRING_REQUESTS_PATH, _fields(2, _key()))
    assert status == 201 and secondary["code"] != other["code"]
    assert all(secondary["code"] not in line and fields["receipt"] not in line for line in audit)


def test_request_expires_at_ten_minutes(
    service: AccountsOauth, clock: list[float], audit: list[str]
) -> None:
    _switch(True)
    admin = _signin(service, "fixture-admin")
    fields = _fields(1, _key())
    _, secondary = _request(service, PAIRING_REQUESTS_PATH, fields)
    receipt = {"receipt": fields["receipt"]}
    clock[0] += 599
    assert _request(service, PAIRING_STATUS_PATH, receipt)[0] == 200
    clock[0] += 1
    assert _request(service, PAIRING_STATUS_PATH, receipt)[0] == 404
    assert _request(service, PAIRING_APPROVE_PATH, {"id": secondary["id"]}, admin)[0] == 404
    assert not service.pairing.take_grant(
        fields["receipt"], fields["node_id"], fields["public_key"]
    )
    assert not any("event=node_pairing_approved " in line for line in audit)


def test_second_admin_approves_once_with_a_durable_key_bound_grant(
    service: AccountsOauth, clock: list[float], audit: list[str]
) -> None:
    _switch(True)
    first = _signin(service, "fixture-first")
    second = _signin(service, "fixture-second")
    fields = _fields(1, _key())
    _, secondary = _request(service, PAIRING_REQUESTS_PATH, fields)
    request_id = secondary["id"]
    payload = {"id": request_id}
    assert _request(service, PAIRING_APPROVE_PATH, payload, second) == (
        200,
        {"id": request_id, "status": "approved"},
    )
    assert _request(service, PAIRING_APPROVE_PATH, payload, first)[0] == 404
    _, status = _request(service, PAIRING_STATUS_PATH, {"receipt": fields["receipt"]})
    assert status["status"] == "approved"
    assert "code" not in status
    calls = [line for line in audit if "event=node_pairing_approved " in line]
    assert calls == [
        "user=fixture-second event=node_pairing_approved client=node-pairing"
        f" result=request:{request_id},node:{fields['node_id']},time:{clock[0]}"
    ]
    reopened = AccountsStore(service.store.path, primary_name="fixture", audit_sink=audit.append)
    with closing(reopened.db):
        grant = PairingRequests(reopened, now=lambda: clock[0])
        row = reopened.db.execute(
            "SELECT admin_id, admin_name, node_id, approved_at, code FROM pairing_requests"
            " WHERE id = ?",
            (request_id,),
        ).fetchone()
        assert tuple(row) == (
            reopened.user_by_name("fixture-second")["user_id"],
            "fixture-second",
            fields["node_id"],
            clock[0],
            None,
        )
        assert not grant.take_grant(fields["receipt"], fields["node_id"], _key())
        assert not grant.take_grant(fields["receipt"], "node-other", fields["public_key"])
        assert not grant.take_grant(secondary["code"], fields["node_id"], fields["public_key"])
        assert grant.take_grant(fields["receipt"], fields["node_id"], fields["public_key"])
        assert not grant.take_grant(fields["receipt"], fields["node_id"], fields["public_key"])


def test_approval_requires_live_human_admin_session(service: AccountsOauth) -> None:
    _switch(True)
    _signin(service, "fixture-admin")
    regular = _signin(service, "fixture-regular", admin=False)
    removed_role = _signin(service, "fixture-demoted")
    revoked = _signin(service, "fixture-revoked")
    api_key = service.store.mint_key("fixture-admin")
    service.store.set_role("fixture-demoted", ROLE_USER)
    assert (
        service.store.revoke_sessions(service.store.user_by_name("fixture-revoked")["user_id"]) == 1
    )
    fields = _fields(1, _key())
    _, secondary = _request(service, PAIRING_REQUESTS_PATH, fields)
    payload = {"id": secondary["id"], "admin": "fixture-admin"}
    for authorization in ("", regular, removed_role, revoked, f"Bearer {api_key}"):
        assert _request(service, PAIRING_REQUESTS_PATH, authorization=authorization)[0] == 403
        assert _request(service, PAIRING_APPROVE_PATH, payload, authorization)[0] == 403
    assert not service.pairing.take_grant(
        fields["receipt"], fields["node_id"], fields["public_key"]
    )


def test_switch_defaults_off_and_denies_writes_after_disable(service: AccountsOauth) -> None:
    admin = _signin(service, "fixture-admin")
    fields = _fields(1, _key())
    assert _request(service, PAIRING_REQUESTS_PATH, fields)[0] == 404
    _switch(True)
    assert _request(service, PAIRING_REQUESTS_PATH, fields)[0] == 201
    _, secondary = _request(service, PAIRING_REQUESTS_PATH, _fields(2, fields["public_key"]))
    _switch(False)
    assert _request(service, PAIRING_REQUESTS_PATH, _fields(3, fields["public_key"]))[0] == 404
    assert _request(service, PAIRING_REQUESTS_PATH, authorization=admin)[0] == 404
    assert _request(service, PAIRING_STATUS_PATH, {"receipt": fields["receipt"]})[0] == 404
    assert _request(service, PAIRING_APPROVE_PATH, {"id": secondary["id"]}, admin)[0] == 404
    _switch(True)
    assert _request(service, PAIRING_APPROVE_PATH, {"id": secondary["id"]}, admin)[0] == 200
    _switch(False)
    assert not service.pairing.take_grant(f"{2:064x}", "node-2", fields["public_key"])


def test_secondary_does_not_host_the_primary_queue(service: AccountsOauth) -> None:
    _switch(True)
    NodeSettings.set_pinned_primary("node-primary")
    assert _request(service, PAIRING_REQUESTS_PATH, _fields(1, _key()))[0] == 404


def test_racing_admin_decisions_commit_one_approval(
    service: AccountsOauth, clock: list[float], audit: list[str]
) -> None:
    _switch(True)
    actors = [_signin(service, "fixture-first"), _signin(service, "fixture-second")]
    _, secondary = _request(service, PAIRING_REQUESTS_PATH, _fields(1, _key()))
    barrier = Barrier(len(actors), timeout=5)

    def decide(actor: str) -> int:
        store = AccountsStore(service.store.path, primary_name="fixture", audit_sink=audit.append)
        with closing(store.db):
            worker = AccountsOauth(store, service.signer)
            worker.pairing = PairingRequests(store, now=lambda: clock[0])
            barrier.wait()
            return _request(worker, PAIRING_APPROVE_PATH, {"id": secondary["id"]}, actor)[0]

    with ThreadPoolExecutor(max_workers=len(actors)) as executor:
        assert sorted(executor.map(decide, actors)) == [200, 404]
    assert sum("event=node_pairing_approved " in line for line in audit) == 1


def _messenger(service: AccountsOauth, username: str, kind: str, identity: str) -> str:
    user = service.store.user_by_name(username)
    assert user is not None
    binding = service.bindings.bind(user, kind, identity)
    return f"Bearer {binding['key']}"


@pytest.mark.parametrize("kind", ["telegram", "discord", "matrix", "signal"])
def test_messenger_switch_and_comparison_code(service: AccountsOauth, kind: str) -> None:
    _signin(service, "fixture-admin")
    authorization = _messenger(service, "fixture-admin", kind, "fixture-sender")
    fields = {"kind": kind, "identity": "fixture-sender"}
    assert _request(service, PAIRING_MESSENGER_PATH, fields, authorization)[0] == 404
    _switch(True)
    status, secondary = _request(service, PAIRING_REQUESTS_PATH, _fields(1, _key()))
    assert status == 201
    status, pending = _request(service, PAIRING_MESSENGER_PATH, fields, authorization)
    assert status == 200
    assert pending["requests"] == [
        {field: secondary[field] for field in ("id", "node_id", "code", "expires")}
    ]
    _switch(False)
    fields["id"] = secondary["id"]
    assert _request(service, PAIRING_MESSENGER_PATH, fields, authorization)[0] == 404


def test_messenger_approval_binds_request_and_audits_once(
    service: AccountsOauth, audit: list[str]
) -> None:
    _switch(True)
    _signin(service, "fixture-admin")
    authorization = _messenger(service, "fixture-admin", "telegram", "701")
    primary_key = _key()
    other_key = _key()
    fields = _fields(1, primary_key)
    other = _fields(2, other_key)
    _, selected = _request(service, PAIRING_REQUESTS_PATH, fields)
    _, unselected = _request(service, PAIRING_REQUESTS_PATH, other)
    assert selected["id"] != unselected["id"]
    action = {"kind": "telegram", "identity": "701", "id": selected["id"]}
    assert _request(service, PAIRING_MESSENGER_PATH, action, authorization) == (
        200,
        {"status": "approved", "id": selected["id"]},
    )
    assert _request(service, PAIRING_MESSENGER_PATH, action, authorization)[0] == 404
    assert not service.pairing.take_grant(other["receipt"], other["node_id"], other_key)
    assert not service.pairing.take_grant(fields["receipt"], fields["node_id"], other_key)
    assert service.pairing.take_grant(fields["receipt"], fields["node_id"], primary_key)
    assert not service.pairing.take_grant(fields["receipt"], fields["node_id"], primary_key)
    events = [entry for entry in audit if "event=node_pairing_approved " in entry]
    assert len(events) == 1
    assert "user=fixture-admin" in events[0]
    assert f"request:{selected['id']},node:{fields['node_id']}" in events[0]
    assert selected["code"] not in events[0]


def test_messenger_approval_refuses_wrong_sender_and_stale_bindings(
    service: AccountsOauth, audit: list[str]
) -> None:
    _switch(True)
    session = _signin(service, "fixture-admin")
    _signin(service, "fixture-user", admin=False)
    admin = _messenger(service, "fixture-admin", "discord", "701")
    regular = _messenger(service, "fixture-user", "discord", "702")
    _, pending = _request(service, PAIRING_REQUESTS_PATH, _fields(1, _key()))
    actor = {"kind": "discord", "identity": "701"}
    for authorization, sender in (
        (admin, {**actor, "identity": "702"}),
        (admin, {**actor, "kind": "telegram"}),
        (regular, {**actor, "identity": "702"}),
        (session, actor),
    ):
        assert _request(service, PAIRING_MESSENGER_PATH, sender, authorization)[0] == 403
        action = {**sender, "id": pending["id"]}
        assert _request(service, PAIRING_MESSENGER_PATH, action, authorization)[0] == 403
    replacement = _messenger(service, "fixture-admin", "discord", "701")
    action = {**actor, "id": pending["id"]}
    assert _request(service, PAIRING_MESSENGER_PATH, action, admin)[0] == 403
    _signin(service, "fixture-other-admin")
    service.store.set_role("fixture-admin", ROLE_USER)
    assert _request(service, PAIRING_MESSENGER_PATH, action, replacement)[0] == 403
    assert not any("event=node_pairing_approved " in entry for entry in audit)


def test_messenger_approval_refuses_at_expiry(
    service: AccountsOauth, clock: list[float], audit: list[str]
) -> None:
    _switch(True)
    _signin(service, "fixture-admin")
    authorization = _messenger(service, "fixture-admin", "telegram", "701")
    _, pending = _request(service, PAIRING_REQUESTS_PATH, _fields(1, _key()))
    actor = {"kind": "telegram", "identity": "701"}
    assert _request(service, PAIRING_MESSENGER_PATH, actor, authorization)[1]["requests"]
    clock[0] = pending["expires"]
    action = {**actor, "id": pending["id"]}
    assert _request(service, PAIRING_MESSENGER_PATH, action, authorization)[0] == 404
    assert _request(service, PAIRING_MESSENGER_PATH, actor, authorization)[1]["requests"] == []
    assert not any("event=node_pairing_approved " in entry for entry in audit)
