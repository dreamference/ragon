import argparse
import json
import os
import sqlite3
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
from pathlib import Path
from threading import Barrier
from typing import NamedTuple
from unittest.mock import Mock

import pytest
from conftest import A_RAGON_ADMIN, only_its_user_reads
from cryptography import x509
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.serialization import (
    Encoding,
    NoEncryption,
    PrivateFormat,
    PublicFormat,
)

from dreamference.accounts.accounts_admin import AccountsAdmin
from dreamference.accounts.accounts_cutover import AccountsCutover
from dreamference.accounts.accounts_migrate import AccountsMigrate
from dreamference.accounts.accounts_oauth import NODES_PATH, AccountsOauth
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import ROLE_ADMIN, ROLE_USER, AccountsStore
from dreamference.config import config_path_resolver
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.node.cluster_certificate_timer import ClusterCertificateTimer
from dreamference.node.door_node_list import DoorNodeList
from dreamference.node.join_transport import (
    PAIRING_APPROVE_PATH,
    PAIRING_COMPLETE_PATH,
    PAIRING_MESSENGER_PATH,
    PAIRING_PREPARE_PATH,
    PAIRING_REQUESTS_PATH,
    PAIRING_STATUS_PATH,
)
from dreamference.node.node_admin_hop import NodeAdminHop
from dreamference.node.node_admin_runtime import NodeAdminRuntime
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_certificate_receiver import NodeCertificateReceiver
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import KEY_RESTRICTIONS, PAIRING_PROBE_PREFIX, NodePairing
from dreamference.node.node_pool_check import NodePoolCheck
from dreamference.node.node_pool_timer import NodePoolTimer
from dreamference.node.node_remove import NodeRemove
from dreamference.node.node_serve import NodeServe
from dreamference.node.node_settings import ROLE_SINGLE, NodeSettings
from dreamference.node.pairing_completion import PairingCompletion
from dreamference.node.pairing_proof import PairingProof
from dreamference.node.pairing_requests import GRANT_TTL_S, PairingRequests
from dreamference.node.removed_nodes import RemovedNodes
from dreamference.node.secondary_pairing import SecondaryPairing
from dreamference.node.secondary_pairing_record import SecondaryPairingRecord
from dreamference.node.service_key import ServiceKey
from dreamference.vllm_server import model_gate

ADMIN_COMMAND = rf"\"{A_RAGON_ADMIN}\"" if sys.platform == "win32" else A_RAGON_ADMIN


@pytest.fixture(autouse=True)
def certificate_timer(monkeypatch, tmp_path):
    """No timer starts a systemd unit here; test_cluster_certificates.py proves that they do."""
    monkeypatch.setattr(ClusterCertificateTimer, "install", classmethod(lambda cls: True))
    monkeypatch.setattr(NodePoolTimer, "look_now", classmethod(lambda cls: True))
    monkeypatch.setattr(model_gate, "GATE_DIR", tmp_path / "gate-state")


def test_pairing_requests_imports_without_accounts() -> None:
    result = subprocess.run(
        [
            sys.executable,
            "-c",
            "import sys\n"
            "from dreamference.node.pairing_requests import PairingRequests, REQUEST_ID\n"
            "assert 'dreamference.accounts' not in sys.modules",
        ],
        cwd=Path(__file__).resolve().parents[1],
        capture_output=True,
        text=True,
        check=False,
        timeout=30,
    )
    assert result.returncode == 0, result.stderr


@pytest.mark.parametrize(
    "entry_point",
    [
        "from dreamference.node.pairing_completion import PairingCompletion",
        "from dreamference.node.pairing_requests import PairingRequests",
        "from dreamference.node.node_admin_runtime import NodeAdminRuntime",
        "from dreamference.node.node_admin_hop import NodeAdminHop",
        "from dreamference.node.node_pairing_admin import NodePairingAdmin",
        """
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat
from dreamference.node.node_serve import NodeServe
from dreamference.node.node_settings import NODE_PAIRING_V2, NodeSettings
from dreamference.config.config_path_resolver import ConfigPathResolver
config = ConfigPathResolver.user_path()
config.parent.mkdir(parents=True, exist_ok=True)
config.write_text("[features]\\nnode_pairing_v2 = false\\n")
assert not NodeSettings.features()[NODE_PAIRING_V2]
NodeServe.admin_executable = lambda: __import__("os").environ["TEST_ADMIN"]
key = Ed25519PrivateKey.generate().public_key().public_bytes(Encoding.OpenSSH, PublicFormat.OpenSSH)
assert NodeServe.authorize(key.decode("ascii"), issue_wipe=False)
""",
    ],
    ids=[
        "completion",
        "requests",
        "admin-runtime",
        "admin-hop",
        "pairing-admin",
        "authorize-switch-off",
    ],
)
def test_fresh_pairing_entry_points(entry_point: str) -> None:
    result = subprocess.run(
        [
            sys.executable,
            "-c",
            "import sys\nassert 'dreamference.accounts' not in sys.modules\n" + entry_point,
        ],
        cwd=Path(__file__).resolve().parents[1],
        capture_output=True,
        # `ragon-admin` sets its output to UTF-8 itself (tests/test_cli_entry_points.py); these
        # snippets call the classes, and a pipe on Windows is cp1252 (bug #1379).
        encoding="utf-8",
        env={**os.environ, "PYTHONIOENCODING": "utf-8", "TEST_ADMIN": A_RAGON_ADMIN},
        check=False,
        timeout=30,
    )
    assert result.returncode == 0, result.stderr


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
    access, _ = _signin_tokens(service, username, admin=admin)
    return f"Bearer {access}"


def _signin_tokens(service: AccountsOauth, username: str, *, admin: bool) -> tuple[str, str]:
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
    return answer["access_token"], answer["refresh_token"]


def _expired_session(service: AccountsOauth, username: str, *, admin: bool) -> tuple[str, str]:
    access, refresh = _signin_tokens(service, username, admin=admin)
    claims = service.signer.verify(access)
    assert claims is not None
    claims["exp"] = claims["iat"]
    return f"Bearer {service.signer.sign(claims)}", refresh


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
    service.rotation.clock = lambda: clock[0]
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


def test_a_clean_install_takes_pairing_requests(service: AccountsOauth) -> None:
    ConfigPathResolver.user_path().unlink(missing_ok=True)
    assert _request(service, PAIRING_REQUESTS_PATH, _fields(1, _key()))[0] == 201


def test_opt_out_denies_writes_until_taken_back(service: AccountsOauth) -> None:
    admin = _signin(service, "fixture-admin")
    fields = _fields(1, _key())
    _switch(False)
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


@pytest.mark.parametrize(
    ("method", "path"),
    [
        ("POST", PAIRING_REQUESTS_PATH),
        ("GET", PAIRING_REQUESTS_PATH),
        ("POST", PAIRING_STATUS_PATH),
        ("POST", PAIRING_APPROVE_PATH),
        ("POST", PAIRING_PREPARE_PATH),
        ("POST", PAIRING_COMPLETE_PATH),
    ],
)
def test_non_primary_accounts_service_refuses_pairing_routes(
    service: AccountsOauth, method: str, path: str
) -> None:
    _switch(True)
    NodeSettings.path().unlink()
    assert NodeSettings.role() == ROLE_SINGLE
    status, _, body = service.handle(method, path, {}, b"{}")
    assert status == 404
    assert body["error"]["code"] == "unknown_url"


@pytest.mark.parametrize("enabled", [False, True])
@pytest.mark.parametrize(
    ("method", "path"),
    [
        ("POST", PAIRING_REQUESTS_PATH),
        ("GET", PAIRING_REQUESTS_PATH),
        ("POST", PAIRING_STATUS_PATH),
        ("POST", PAIRING_APPROVE_PATH),
        ("POST", PAIRING_PREPARE_PATH),
        ("POST", PAIRING_COMPLETE_PATH),
        ("GET", "/ragon/v1/nodes/pairing"),
        ("POST", f"{PAIRING_REQUESTS_PATH}/?view=local"),
    ],
)
def test_pinned_secondary_refuses_pairing_routes_locally(
    monkeypatch: pytest.MonkeyPatch, method: str, path: str, *, enabled: bool
) -> None:
    _switch(enabled)
    NodeSettings.set_pinned_primary("node-primary")
    secondary = AccountsService.build_secondary("https://primary.example")
    transport = Mock(return_value=(200, {}))
    monkeypatch.setattr(secondary, "transport", transport)

    status, _, body = secondary.handle(method, path, {}, b"{}")
    assert status == 404
    assert body["error"]["code"] == "unknown_url"
    transport.assert_not_called()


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


@pytest.mark.parametrize("fault", ["primary-stops", "journal-refuses"])
def test_an_approval_whose_audit_line_was_lost_is_recorded_after_the_restart(
    service: AccountsOauth, clock: list[float], audit: list[str], monkeypatch, fault: str
) -> None:
    _switch(True)
    admin = _signin(service, "fixture-admin")
    _, secondary = _request(service, PAIRING_REQUESTS_PATH, _fields(1, _key()))
    approved_at = clock[0]
    payload = {"id": secondary["id"]}

    def lose(_line: str) -> bool:
        if fault == "primary-stops":
            raise KeyboardInterrupt
        return False

    with monkeypatch.context() as broken:
        broken.setattr(service.store, "audit_sink", lose)
        if fault == "primary-stops":
            with pytest.raises(KeyboardInterrupt):
                _request(service, PAIRING_APPROVE_PATH, payload, admin)
        else:
            assert _request(service, PAIRING_APPROVE_PATH, payload, admin)[0] == 200
    assert not any("event=node_pairing_approved " in line for line in audit)

    clock[0] += 5 * GRANT_TTL_S
    reopened = AccountsStore(service.store.path, primary_name="fixture", audit_sink=audit.append)
    with closing(reopened.db):
        again = AccountsService.build(reopened)
        again.pairing.now = lambda: clock[0]
        lines = [line for line in audit if "event=node_pairing_approved " in line]
        assert lines == [
            "user=fixture-admin event=node_pairing_approved client=node-pairing"
            f" result=request:{secondary['id']},node:node-1,time:{approved_at},repeat:possible"
        ]
        again.pairing.pending()
        AccountsService.build(reopened)
    assert sum("event=node_pairing_approved " in line for line in audit) == 1


def test_a_refused_audit_line_is_told_and_sent_again_while_the_service_runs(
    service: AccountsOauth, audit: list[str], monkeypatch, caplog
) -> None:
    _switch(True)
    admin = _signin(service, "fixture-admin")
    requests = [
        _request(service, PAIRING_REQUESTS_PATH, _fields(index, _key()))[1] for index in (1, 2)
    ]
    with monkeypatch.context() as broken:
        broken.setattr(service.store, "audit_sink", lambda _line: False)
        for request in requests:
            assert _request(service, PAIRING_APPROVE_PATH, {"id": request["id"]}, admin)[0] == 200
    assert "audit" in caplog.text
    caplog.clear()
    service.store.db.execute("PRAGMA busy_timeout = 0")
    with closing(sqlite3.connect(service.store.path)) as busy:
        busy.execute("BEGIN IMMEDIATE")
        service.pairing.record_approvals()
    assert "still due" in caplog.text
    assert not any("event=node_pairing_approved " in line for line in audit)
    assert _request(service, PAIRING_REQUESTS_PATH, authorization=admin)[0] == 200
    lines = [line for line in audit if "event=node_pairing_approved " in line]
    assert [line.partition("request:")[2].partition(",")[0] for line in lines] == [
        request["id"] for request in requests
    ]


def test_a_stop_after_the_journal_took_a_line_repeats_that_line_alone_and_marks_it(
    service: AccountsOauth, audit: list[str], monkeypatch
) -> None:
    _switch(True)
    admin = _signin(service, "fixture-admin")
    first, second = _approve_unrecorded(service, admin, (1, 2), monkeypatch)

    def drain(stop_after: str) -> None:
        def take_then_stop(line: str) -> None:
            audit.append(line)
            if f"request:{stop_after}," in line:
                raise KeyboardInterrupt

        store = AccountsStore(service.store.path, primary_name="fixture", audit_sink=take_then_stop)
        with closing(store.db):
            PairingRequests(store).record_approvals()

    with pytest.raises(KeyboardInterrupt):
        drain(second)
    assert _approval_lines(audit) == [(first, False), (second, False)]
    drain("none")
    drain("none")
    # The first line was confirmed on its own, so only the uncertain one goes out again.
    assert _approval_lines(audit) == [(first, False), (second, False), (second, True)]


def test_an_older_audit_queue_drains_on_startup_and_new_events_are_unmarked(
    service: AccountsOauth, monkeypatch: pytest.MonkeyPatch, audit: list[str]
) -> None:
    _switch(True)
    admin = _signin(service, "fixture-admin")
    _, request = _request(service, PAIRING_REQUESTS_PATH, _fields(1, _key()))
    with monkeypatch.context() as queued:
        queued.setattr(service.pairing, "record_approvals", lambda: None)
        assert _request(service, PAIRING_APPROVE_PATH, {"id": request["id"]}, admin)[0] == 200

    with service.store.db as db:
        db.execute("DROP TABLE pairing_audit_due")
        db.execute("CREATE TABLE pairing_audit_due (id TEXT PRIMARY KEY)")
        db.execute("INSERT INTO pairing_audit_due VALUES (?)", (request["id"],))

    reopened = AccountsStore(service.store.path, primary_name="fixture", audit_sink=audit.append)
    with closing(reopened.db):
        restarted = AccountsService.build(reopened)
        new_admin = _signin(restarted, "fixture-new-admin")
        _, fresh = _request(restarted, PAIRING_REQUESTS_PATH, _fields(2, _key()))
        assert _request(restarted, PAIRING_APPROVE_PATH, {"id": fresh["id"]}, new_admin)[0] == 200
        AccountsService.build(reopened)
    older, current = [line for line in audit if "event=node_pairing_approved " in line]
    assert f"request:{request['id']}," in older and older.endswith(",repeat:possible")
    assert f"request:{fresh['id']}," in current and not current.endswith(",repeat:possible")


def _approve_unrecorded(service: AccountsOauth, admin: str, indexes, monkeypatch) -> list[str]:
    """Approves a request of each node; the journal is not tried yet."""
    ids = []
    with monkeypatch.context() as queued:
        queued.setattr(service.pairing, "record_approvals", lambda: None)
        for index in indexes:
            _, request = _request(service, PAIRING_REQUESTS_PATH, _fields(index, _key()))
            assert _request(service, PAIRING_APPROVE_PATH, {"id": request["id"]}, admin)[0] == 200
            ids.append(request["id"])
    return ids


def _approval_lines(lines: list[str]) -> list[tuple[str, bool]]:
    """The request of each approval line, and whether the line says that it may be a repeat."""
    return [
        (line.partition("request:")[2][:32], line.endswith(",repeat:possible"))
        for line in lines
        if "event=node_pairing_approved " in line
    ]


def test_an_approval_that_cannot_note_its_line_is_not_given(
    service: AccountsOauth, audit: list[str]
) -> None:
    _switch(True)
    admin = _signin(service, "fixture-admin")
    _, request = _request(service, PAIRING_REQUESTS_PATH, _fields(1, _key()))
    db = service.store.db
    db.execute(
        "CREATE TRIGGER full BEFORE INSERT ON pairing_audit_due"
        " BEGIN SELECT RAISE(ABORT, 'no room'); END"
    )
    with pytest.raises(sqlite3.Error, match="no room"):
        _request(service, PAIRING_APPROVE_PATH, {"id": request["id"]}, admin)
    [pending] = _request(service, PAIRING_REQUESTS_PATH, authorization=admin)[1]["requests"]
    assert pending["id"] == request["id"]
    assert _approval_lines(audit) == []


def test_a_line_the_journal_refuses_holds_back_no_other(
    service: AccountsOauth, audit: list[str], monkeypatch
) -> None:
    _switch(True)
    admin = _signin(service, "fixture-admin")
    first, second = _approve_unrecorded(service, admin, (1, 2), monkeypatch)
    with monkeypatch.context() as broken:
        refused: list[str] = []
        broken.setattr(service.store, "audit_sink", lambda line: bool(refused.append(line)))
        service.pairing.record_approvals()
        assert [each for each, _ in _approval_lines(refused)] == [first, second]
        broken.setattr(
            service.store,
            "audit_sink",
            lambda line: False if f"request:{first}," in line else audit.append(line),
        )
        service.pairing.record_approvals()
    assert _approval_lines(audit) == [(second, True)]
    service.pairing.record_approvals()
    assert _approval_lines(audit) == [(second, True), (first, True)]


def test_a_slow_journal_bounds_a_drain_and_every_line_gets_its_turn(
    service: AccountsOauth, audit: list[str], monkeypatch
) -> None:
    _switch(True)
    admin = _signin(service, "fixture-admin")
    ids = _approve_unrecorded(service, admin, (1, 2, 3), monkeypatch)
    elapsed, tries = [0.0], []
    service.pairing.monotonic = lambda: elapsed[0]

    def slow(line: str) -> bool | None:
        elapsed[0] += 5.0
        tries.append(line)
        return False if len(tries) == 1 else audit.append(line)

    monkeypatch.setattr(service.store, "audit_sink", slow)
    for index in range(4, 9):
        _, request = _request(service, PAIRING_REQUESTS_PATH, _fields(index, _key()))
        before = len(tries)
        assert _request(service, PAIRING_APPROVE_PATH, {"id": request["id"]}, admin)[0] == 200
        assert len(tries) == before + 1, "a drain that used up its time starts no further line"
        ids.append(request["id"])
    # The refused line waits behind those that were due with it and the one that came before it
    # was tried, and not behind the ones that keep coming.
    refused, *ahead = ids[:4]
    assert _approval_lines(audit) == [*((each, False) for each in ahead), (refused, True)]


def test_two_senders_in_reversed_order_mark_the_second_copy(
    service: AccountsOauth, audit: list[str], monkeypatch
) -> None:
    _switch(True)
    admin = _signin(service, "fixture-admin")
    [request_id] = _approve_unrecorded(service, admin, (1,), monkeypatch)
    statements: list[str] = []

    def stop(line: str) -> None:
        audit.append(line)
        raise KeyboardInterrupt

    def other_sender(statement: str) -> None:
        """Runs whole between the first sender's count and its send."""
        statements.append(statement)
        if len(statements) < 2 or statements[-2] != "COMMIT" or "COMMIT" in statements[:-2]:
            return
        store = AccountsStore(service.store.path, primary_name="fixture", audit_sink=stop)
        with closing(store.db), pytest.raises(KeyboardInterrupt):
            PairingRequests(store).record_approvals()

    service.store.db.set_trace_callback(other_sender)
    service.pairing.record_approvals()
    service.store.db.set_trace_callback(None)
    assert _approval_lines(audit) == [(request_id, True), (request_id, True)]


def test_two_processes_can_upgrade_an_audit_queue_at_once(
    service: AccountsOauth, audit: list[str], monkeypatch
) -> None:
    _switch(True)
    admin = _signin(service, "fixture-admin")
    [request_id] = _approve_unrecorded(service, admin, (1,), monkeypatch)
    with service.store.db as db:
        db.execute("DROP TABLE pairing_audit_due")
        db.execute("CREATE TABLE pairing_audit_due (id TEXT PRIMARY KEY)")
        db.execute("INSERT INTO pairing_audit_due VALUES (?)", (request_id,))
    barrier = Barrier(2, timeout=30)

    class Racing(sqlite3.Connection):
        def execute(self, sql, *args):
            if sql == "BEGIN IMMEDIATE":  # Both have seen the older table by now.
                barrier.wait()
            return super().execute(sql, *args)

    connect = sqlite3.connect
    with monkeypatch.context() as racing:
        racing.setattr(
            sqlite3, "connect", lambda *args, **kwargs: connect(*args, **kwargs, factory=Racing)
        )

        def reopen(_index: int) -> None:
            AccountsStore(service.store.path, primary_name="fixture").db.close()

        with ThreadPoolExecutor(max_workers=2) as executor:
            list(executor.map(reopen, range(2)))
    service.pairing.record_approvals()
    assert _approval_lines(audit) == [(request_id, True)]


@pytest.mark.parametrize(
    ("logger", "written"),
    [(0, True), (1, False), (FileNotFoundError("logger"), False)],
    ids=["written", "refused", "no-logger"],
)
def test_the_journal_says_whether_it_took_the_line(monkeypatch, logger, written) -> None:
    def run(argv, **_kwargs):
        if isinstance(logger, Exception):
            raise logger
        return subprocess.CompletedProcess(argv, logger)

    monkeypatch.setattr(subprocess, "run", run)
    assert AccountsStore._journal("a line") is written


@contextmanager
def _node_home(monkeypatch: pytest.MonkeyPatch, home: Path):
    with monkeypatch.context() as env:
        env.setenv("HOME", str(home))
        env.setenv("USERPROFILE", str(home))
        env.setattr(
            config_path_resolver,
            "GLOBAL_DREAMFERENCE_CONFIG_PATH",
            home / ".config" / "dreamference" / "config.toml",
        )
        yield


class CompletionFixture(NamedTuple):
    primary_home: Path
    secondary_home: Path
    primary_id: str
    secondary_id: str
    service: AccountsOauth
    admin: str
    primary_ssh_key: str
    fields: dict[str, str]
    code: str


@pytest.fixture
def completion_pair(tmp_path, monkeypatch, clock, audit):
    with _completion_pair(
        tmp_path / "primary", tmp_path / "secondary", monkeypatch, clock, audit
    ) as pair:
        yield pair


@contextmanager
def _completion_pair(primary_home, secondary_home, monkeypatch, clock, audit):
    with _node_home(monkeypatch, secondary_home):
        _switch(True)
        secondary_id = NodeIdentity.ensure()
        identity_path = NodePairing.key_path()
        if not identity_path.exists():
            identity = Ed25519PrivateKey.generate()
            identity_path.parent.mkdir()
            identity_path.write_bytes(
                identity.private_bytes(Encoding.PEM, PrivateFormat.OpenSSH, NoEncryption())
            )
        identity = serialization.load_ssh_private_key(identity_path.read_bytes(), password=None)
        identity_public = identity.public_key().public_bytes(Encoding.OpenSSH, PublicFormat.OpenSSH)
    with _node_home(monkeypatch, primary_home):
        _switch(True)
        primary_id = NodeIdentity.ensure()
        NodeSettings.set_self_primary()
        primary_ssh_key = _key()
        key_path = NodePairing.key_path()
        key_path.parent.mkdir()
        key_path.touch()  # The recording subprocess is the sole consumer of this placeholder.
        key_path.with_suffix(".pub").write_text(primary_ssh_key)
        store = AccountsStore(
            AccountsStore.default_path(),
            primary_name="fixture",
            audit_sink=audit.append,
        )
        with closing(store.db):
            service = AccountsService.build(store)
            service.pairing = PairingRequests(store, now=lambda: clock[0])
            admin = _signin(service, "fixture-owner")
            fields = _fields(1, identity_public.decode("ascii"))
            fields["node_id"] = secondary_id
            status, pending = _request(service, PAIRING_REQUESTS_PATH, fields)
            assert status == 201
            fields.update(
                id=pending["id"],
                primary_id=primary_id,
                ssh_user="fixture-account",
                host_key=_key(),
            )
            with _node_home(monkeypatch, secondary_home):
                proof = PairingProof.sign(fields)
                assert proof is not None
            fields["proof"] = proof
            yield CompletionFixture(
                primary_home,
                secondary_home,
                primary_id,
                secondary_id,
                service,
                admin,
                primary_ssh_key,
                fields,
                pending["code"],
            )


def _approve(pair: CompletionFixture) -> None:
    assert (
        _request(pair.service, PAIRING_APPROVE_PATH, {"id": pair.fields["id"]}, pair.admin)[0]
        == 200
    )


def _used_at(pair: CompletionFixture) -> float | None:
    return pair.service.store.db.execute(
        "SELECT used_at FROM pairing_requests WHERE id = ?",
        (pair.fields["id"],),
    ).fetchone()[0]


def test_completion_requires_approved_request(completion_pair, monkeypatch):
    pair = completion_pair

    def unexpected_probe(_record, _public_key):
        pytest.fail("A refused request reached SSH.")

    monkeypatch.setattr(NodePairing, "verify_approved_peer", unexpected_probe)
    for endpoint in (PAIRING_PREPARE_PATH, PAIRING_COMPLETE_PATH):
        assert _request(pair.service, endpoint, pair.fields)[0] == 404
    _approve(pair)
    for invalid in (
        {"receipt": pair.code},
        {"receipt": "f" * 64},
        {"public_key": _key()},
        {"node_id": "node-other"},
        {"primary_id": "node-other"},
        {"id": "0" * 32},
    ):
        for endpoint in (PAIRING_PREPARE_PATH, PAIRING_COMPLETE_PATH):
            assert _request(pair.service, endpoint, {**pair.fields, **invalid})[0] == 404
    assert _used_at(pair) is None
    assert not NodePairing.record_path(pair.secondary_id).exists()


def test_completion_proof_binds_listener_and_login(completion_pair, monkeypatch):
    pair = completion_pair
    _approve(pair)

    def unexpected_probe(_record, _public_key):
        pytest.fail("A completion with an invalid proof reached SSH.")

    monkeypatch.setattr(NodePairing, "verify_approved_peer", unexpected_probe)
    for change in (
        {"host_key": _key()},
        {"ssh_user": "another-account"},
        {"proof": "0" * 128},
    ):
        status, _ = _request(pair.service, PAIRING_COMPLETE_PATH, {**pair.fields, **change})
        assert status == 404
    assert _used_at(pair) is None
    assert not NodePairing.record_path(pair.secondary_id).exists()


def test_completion_rechecks_expiry_after_verification(completion_pair, monkeypatch, clock):
    pair = completion_pair
    _approve(pair)

    def verify_at_expiry(_record, _public_key):
        clock[0] += GRANT_TTL_S
        return True

    monkeypatch.setattr(NodePairing, "verify_approved_peer", verify_at_expiry)
    assert _request(pair.service, PAIRING_COMPLETE_PATH, pair.fields)[0] == 404
    assert _request(pair.service, PAIRING_PREPARE_PATH, pair.fields)[0] == 404
    assert _request(pair.service, PAIRING_COMPLETE_PATH, pair.fields)[0] == 404
    assert _used_at(pair) is None
    assert not NodePairing.record_path(pair.secondary_id).exists()


def test_completion_switch_is_checked_on_both_nodes(completion_pair, monkeypatch):
    pair = completion_pair
    _approve(pair)
    _switch(False)
    for endpoint in (PAIRING_PREPARE_PATH, PAIRING_COMPLETE_PATH):
        assert _request(pair.service, endpoint, pair.fields)[0] == 404
    assert _used_at(pair) is None
    assert not NodePairing.record_path(pair.secondary_id).exists()

    def unexpected_post(_path, _fields):
        pytest.fail("The disabled installer adapter contacted the primary.")

    with _node_home(monkeypatch, pair.secondary_home):
        _switch(False)
        assert not PairingCompletion(pair.primary_id, unexpected_post).complete(
            request_id=pair.fields["id"],
            receipt=pair.fields["receipt"],
            public_key=pair.fields["public_key"],
            host_key=pair.fields["host_key"],
            ssh_user=pair.fields["ssh_user"],
        )
        assert not NodeServe.authorized_keys().exists()


def _record_locked_probe(argv, kwargs, pair, monkeypatch):
    known_hosts = next(
        arg.split("=", 1)[1] for arg in argv if arg.startswith("UserKnownHostsFile=")
    )
    alias = NodePairing.host_alias(pair.secondary_id)
    assert Path(known_hosts).read_text() == f"{alias} {pair.fields['host_key']}\n"
    assert "StrictHostKeyChecking=yes" in argv
    assert "GlobalKnownHostsFile=none" in argv
    assert "PreferredAuthentications=publickey" in argv
    assert argv[-1] == "info"
    assert kwargs["timeout"] > 0
    with _node_home(monkeypatch, pair.secondary_home):
        assert not NodeAdminHop.primary_key_path().exists()
        [line] = NodeServe.authorized_keys().read_text().splitlines()
        tag = PAIRING_PROBE_PREFIX + NodeServe.key_tag(pair.primary_ssh_key)
        assert line.startswith(f'command="{ADMIN_COMMAND} node serve-job --key {tag}"')
        assert f",{KEY_RESTRICTIONS} {pair.primary_ssh_key} " in line
        assert NodeServe.serve("info", key_tag=tag) == 0
        assert NodeServe.serve("stop", key_tag=tag) == 2


def _assert_primary_membership(pair, clock, audit):
    [record] = NodePairing.paired()
    assert record["node"] == pair.secondary_id
    assert record["user"] == pair.fields["ssh_user"]
    assert (
        NodePairing.known_hosts().read_text()
        == f"{NodePairing.host_alias(pair.secondary_id)} {pair.fields['host_key']}\n"
    )
    assert _used_at(pair) == clock[0]
    assert sum("event=node_pairing_approved " in line for line in audit) == 1
    NodePairing.record_path(pair.secondary_id).unlink()
    assert _request(pair.service, PAIRING_COMPLETE_PATH, pair.fields)[0] == 404
    assert NodePairing.paired() == []


def _assert_secondary_membership(pair, adapter, options):
    [line] = NodeServe.authorized_keys().read_text().splitlines()
    tag = NodeServe.key_tag(pair.primary_ssh_key)
    assert f'--key {tag}",{KEY_RESTRICTIONS}' in line
    assert NodeServe.unauthorize(tag)
    assert not adapter.complete(**options)
    assert not NodeServe.authorized_keys().read_text()


def _ssh_only(stub):
    """Stands `stub` in for ssh alone: on Windows other programs make a file private."""
    run = subprocess.run

    def call(argv, **kwargs):
        if not any(arg.startswith("UserKnownHostsFile=") for arg in argv):
            return run(argv, **kwargs)
        return stub(argv, **kwargs)

    return call


@pytest.mark.parametrize("interruption", ["probe", "record", "reply"])
def test_completion_retries_with_one_locked_pairing(
    completion_pair,
    monkeypatch,
    clock,
    audit,
    interruption,
):
    pair = completion_pair
    _approve(pair)
    probes = []
    writes = []
    save_peer = NodePairing.save_approved_peer

    def save_then_interrupt(record):
        save_peer(record)
        writes.append(record)
        if interruption == "record":
            raise OSError("interrupted after publishing the atomic record")

    def record_ssh(argv, **kwargs):
        _record_locked_probe(argv, kwargs, pair, monkeypatch)
        probes.append(argv)
        answer = "node-other" if interruption == "probe" and len(probes) == 1 else pair.secondary_id
        return subprocess.CompletedProcess(argv, 0, json.dumps({"node": answer}), "")

    replies = []

    def post(path, fields):
        with _node_home(monkeypatch, pair.primary_home):
            result = _request(pair.service, path, dict(fields))
        if path == PAIRING_COMPLETE_PATH:
            replies.append(result[0])
            if interruption == "reply" and len(replies) == 1:
                raise OSError("interrupted before the installer received the reply")
        return result

    monkeypatch.setattr(NodePairing, "save_approved_peer", save_then_interrupt)
    monkeypatch.setattr(NodePairing, "_advertised", lambda _node: {"address": "fixture.invalid"})
    monkeypatch.setattr(NodeServe, "admin_executable", lambda: A_RAGON_ADMIN)
    monkeypatch.setattr(subprocess, "run", _ssh_only(record_ssh))
    monkeypatch.setattr(NodeServe, "run_admin", lambda _operation: pytest.fail("unexpected action"))
    with _node_home(monkeypatch, pair.secondary_home):
        adapter = PairingCompletion(pair.primary_id, post)
        options = {
            "request_id": pair.fields["id"],
            "receipt": pair.fields["receipt"],
            "public_key": pair.fields["public_key"],
            "host_key": pair.fields["host_key"],
            "ssh_user": pair.fields["ssh_user"],
        }
        if interruption == "probe":
            assert not adapter.complete(**options)
        else:
            with pytest.raises(OSError, match="interrupted"):
                adapter.complete(**options)
        assert not NodeSettings.pinned_primary()
        assert _used_at(pair) == (clock[0] if interruption == "reply" else None)
        pending = NodeSettings.path().with_name("pairing-completion.json")
        assert pending.is_file()
        assert only_its_user_reads(pending)
        assert PairingCompletion(pair.primary_id, post).resume()
        assert not pending.exists()
        assert adapter.complete(**options)
        assert NodeSettings.pinned_primary() == pair.primary_id
        assert NodeAdminRuntime.read_pin(NodeAdminHop.primary_key_path())[0] == pair.primary_id
        _assert_secondary_membership(pair, adapter, options)

    assert len(probes) == (2 if interruption == "probe" else 1)
    assert replies == {"probe": [409, 200], "record": [200], "reply": [200, 200]}[interruption]
    assert len(writes) == 1
    _assert_primary_membership(pair, clock, audit)


def _finish_on_the_secondary(pair, monkeypatch):
    """The secondary finishes its approved request; its SSH check is not what these tests are about."""
    monkeypatch.setattr(NodePairing, "verify_approved_peer", lambda *_: True)
    monkeypatch.setattr(NodeServe, "admin_executable", lambda: A_RAGON_ADMIN)

    def post(path, fields):
        with _node_home(monkeypatch, pair.primary_home):
            return _request(pair.service, path, dict(fields))

    with _node_home(monkeypatch, pair.secondary_home):
        assert PairingCompletion(pair.primary_id, post).complete(
            request_id=pair.fields["id"],
            receipt=pair.fields["receipt"],
            public_key=pair.fields["public_key"],
            host_key=pair.fields["host_key"],
            ssh_user=pair.fields["ssh_user"],
        )
        return ServiceKey.read()


def _migrated(pair, monkeypatch):
    """`node migrate` on the primary, then `node primary` on the secondary."""
    monkeypatch.setattr(AccountsMigrate, "advertise", classmethod(lambda cls: None))
    AccountsMigrate.migrate(pair.service.store, pair.primary_id, [pair.secondary_id])
    answer = _request(pair.service, NODES_PATH, {"node_id": pair.secondary_id})
    with _node_home(monkeypatch, pair.secondary_home):
        NodeSettings.set_pinned_primary(pair.primary_id)
    return answer


def test_an_approved_pairing_gives_a_migrated_secondary_its_service_key(
    completion_pair, monkeypatch
):
    pair = completion_pair
    _migrated(pair, monkeypatch)
    _approve(pair)
    key = _finish_on_the_secondary(pair, monkeypatch)
    assert key is not None, "the secondary holds no service key"
    holder = pair.service.store.verify_key(key)
    assert holder is not None and holder["service"] and holder["key_name"] == "node"
    assert holder["username"] == AccountsStore.service_name(pair.secondary_id)


def test_only_an_approved_pairing_gives_a_reserved_account_its_key(completion_pair, monkeypatch):
    pair = completion_pair
    status, answer = _migrated(pair, monkeypatch)
    assert status == 200 and answer["created"] is False and "key" not in answer
    wanted = {**pair.fields, "service_key": "wanted"}
    assert _request(pair.service, PAIRING_COMPLETE_PATH, wanted)[0] == 404
    _approve(pair)
    monkeypatch.setattr(NodePairing, "verify_approved_peer", lambda *_: True)
    assert "service_key" not in _request(pair.service, PAIRING_PREPARE_PATH, wanted)[1]
    status, _ = _request(pair.service, PAIRING_COMPLETE_PATH, {**wanted, "proof": "0" * 128})
    assert status == 404
    account = pair.service.store.user_by_name(AccountsStore.service_name(pair.secondary_id))
    assert pair.service.store.keys(account["user_id"]) == []
    # A node that asks for none, as an earlier release, uses up nothing.
    assert "service_key" not in _request(pair.service, PAIRING_COMPLETE_PATH, pair.fields)[1]
    first = _request(pair.service, PAIRING_COMPLETE_PATH, wanted)[1]["service_key"]
    status, again = _request(pair.service, PAIRING_COMPLETE_PATH, wanted)
    assert status == 200 and "service_key" not in again, "one approval gives one key"
    assert pair.service.store.verify_key(first) is not None
    status, answer = _request(pair.service, NODES_PATH, {"node_id": pair.secondary_id})
    assert status == 200 and "key" not in answer


def test_a_revoked_service_key_is_not_replaced_by_a_later_approval(
    completion_pair, monkeypatch, caplog, capsys
):
    pair = completion_pair
    _migrated(pair, monkeypatch)
    store, name = pair.service.store, AccountsStore.service_name(pair.secondary_id)
    key = store.mint_key(name, "node")
    store.revoke_key(name, "node")
    _approve(pair)
    assert _finish_on_the_secondary(pair, monkeypatch) is None
    assert store.verify_key(key) is None
    assert store.keys(store.user_by_name(name)["user_id"]) == []
    assert f"ragon-admin node user key {name} --name node" in caplog.text
    # What it names works: the admin makes the new key.
    args = argparse.Namespace(name=name, key_name="node", revoke=None, json=True)
    capsys.readouterr()
    AccountsAdmin._do_key(args, store)
    made = json.loads(capsys.readouterr().out)["key"]
    assert store.verify_key(made)["username"] == name


def test_a_machine_that_was_never_registered_gets_its_service_key_too(completion_pair, monkeypatch):
    pair = completion_pair
    _approve(pair)
    key = _finish_on_the_secondary(pair, monkeypatch)
    name = AccountsStore.service_name(pair.secondary_id)
    assert pair.service.store.verify_key(key)["username"] == name


def test_a_service_key_is_kept_when_the_last_step_here_fails(completion_pair, monkeypatch):
    pair = completion_pair
    _migrated(pair, monkeypatch)
    _approve(pair)
    with monkeypatch.context() as failing:
        failing.setattr(NodeServe, "finish_pairing", lambda _key: False)
        with pytest.raises(AssertionError):
            _finish_on_the_secondary(pair, failing)
    key = _finish_on_the_secondary(pair, monkeypatch)
    assert key is not None and pair.service.store.verify_key(key) is not None


def _complete_on_the_secondary(pair, monkeypatch, *, answered=lambda: None, resume=False):
    """Whether the secondary finishes; `answered` runs on it as the primary's last answer arrives."""
    monkeypatch.setattr(NodePairing, "verify_approved_peer", lambda *_: True)
    monkeypatch.setattr(NodeServe, "admin_executable", lambda: A_RAGON_ADMIN)

    def post(path, fields):
        with _node_home(monkeypatch, pair.primary_home):
            result = _request(pair.service, path, dict(fields))
        if path == PAIRING_COMPLETE_PATH:
            assert "service_key" in result[1], "the primary gave no key"
            answered()
        return result

    completion = PairingCompletion(pair.primary_id, post)
    if resume:
        return completion.resume()
    names = ("receipt", "public_key", "host_key", "ssh_user")
    return completion.complete(
        request_id=pair.fields["id"], **{name: pair.fields[name] for name in names}
    )


def _kept_keys():
    """Every file of this node's settings that holds a service key."""
    folder = NodeSettings.path().parent
    return [file.name for file in folder.iterdir() if b"sk-ragon-" in file.read_bytes()]


@pytest.mark.parametrize("moment", ["answer", "confirmation"])
@pytest.mark.parametrize("migrated", [True, False], ids=["follows", "alone"])
def test_a_primary_chosen_during_the_completion_never_gets_the_former_ones_service_key(
    migrated, moment, completion_pair, monkeypatch
):
    pair, other = completion_pair, "99999999-9999-4999-8999-999999999999"
    if migrated:
        _migrated(pair, monkeypatch)
    _approve(pair)
    follow = NodeAdminRuntime.follow_authorized_primary

    def switch():
        NodeAdminRuntime.choose_primary(other)

    def switch_then_follow(*args, **kwargs):
        switch()
        return follow(*args, **kwargs)

    with _node_home(monkeypatch, pair.secondary_home):
        if moment == "confirmation":
            monkeypatch.setattr(NodeAdminRuntime, "follow_authorized_primary", switch_then_follow)
        answered = switch if moment == "answer" else lambda: None
        assert not _complete_on_the_secondary(pair, monkeypatch, answered=answered)
        assert NodeSettings.pinned_primary() == other
        assert ServiceKey.read() is None and _kept_keys() == []


def test_a_completion_whose_ssh_key_is_gone_for_good_leaves_no_service_key(
    completion_pair, monkeypatch
):
    pair = completion_pair
    _migrated(pair, monkeypatch)
    _approve(pair)
    with _node_home(monkeypatch, pair.secondary_home):
        assert not _complete_on_the_secondary(
            pair, monkeypatch, answered=lambda: NodeServe.authorized_keys().write_text("")
        )
        assert not NodeAdminRuntime.followed()
        assert ServiceKey.read() is None and _kept_keys() == []


@pytest.mark.parametrize("resume", [False, True], ids=["again", "resumed"])
def test_a_service_key_is_used_only_once_the_pairing_is_confirmed(
    resume, completion_pair, monkeypatch
):
    pair = completion_pair
    _migrated(pair, monkeypatch)
    _approve(pair)
    with _node_home(monkeypatch, pair.secondary_home):
        with monkeypatch.context() as failing:
            failing.setattr(NodeServe, "finish_pairing", lambda _key: False)
            assert not _complete_on_the_secondary(pair, failing)
        assert ServiceKey.read() is None, "the pairing is not confirmed"
        assert _kept_keys() == ["pairing-completion.json"]
        assert only_its_user_reads(NodeSettings.path().with_name("pairing-completion.json"))
        assert _complete_on_the_secondary(pair, monkeypatch, resume=resume)
        key = ServiceKey.read()
        assert key is not None and _kept_keys() == ["service-key"]
    assert pair.service.store.verify_key(key) is not None


@pytest.mark.parametrize("migrated", [True, False], ids=["follows", "alone"])
@pytest.mark.parametrize("resume", [False, True], ids=["again", "resumed"])
def test_a_service_key_that_could_not_be_written_is_installed_by_the_next_run(
    resume, migrated, completion_pair, monkeypatch, clock, caplog
):
    pair = completion_pair
    if migrated:
        _migrated(pair, monkeypatch)
    _approve(pair)
    installed = []
    monkeypatch.setattr(PairingCompletion, "_install_certificate", installed.append)

    def full_disk(_key):
        raise OSError("no space left on device")

    with _node_home(monkeypatch, pair.secondary_home):
        with monkeypatch.context() as failing:
            failing.setattr(ServiceKey, "write", full_disk)
            assert not _complete_on_the_secondary(pair, failing), "the key is not in use"
        assert len(installed) == 1, "only this answer brings the certificate"
        assert ServiceKey.read() is None and _kept_keys() == ["pairing-completion.json"]
        assert NodeSettings.pinned_primary() == pair.primary_id
        assert "An admin can make a new one" not in caplog.text, "the key is still here"
        clock[0] += GRANT_TTL_S + 1
        assert _complete_on_the_secondary(pair, monkeypatch, resume=resume)
        key = ServiceKey.read()
        assert key is not None and _kept_keys() == ["service-key"]
    assert pair.service.store.verify_key(key) is not None


def test_a_service_key_from_a_lost_completion_reply_is_recovered(completion_pair, monkeypatch):
    pair = completion_pair
    _migrated(pair, monkeypatch)
    _approve(pair)

    class ReplyLostError(Exception):
        pass

    def drop_answer():
        raise ReplyLostError

    with _node_home(monkeypatch, pair.secondary_home):
        with pytest.raises(ReplyLostError):
            _complete_on_the_secondary(pair, monkeypatch, answered=drop_answer)
        assert ServiceKey.read() is None

    with _node_home(monkeypatch, pair.primary_home):
        reopened = AccountsStore(pair.service.store.path)
    with closing(reopened.db):
        monkeypatch.setattr(pair.service, "pairing", PairingRequests(reopened))
        retry = {**pair.fields, "service_key": "service_key_retry"}
        with _node_home(monkeypatch, pair.primary_home):
            assert _request(pair.service, PAIRING_COMPLETE_PATH, retry)[0] == 404

        with _node_home(monkeypatch, pair.secondary_home):
            assert _complete_on_the_secondary(pair, monkeypatch, resume=True)
            recovered = ServiceKey.read()
            proof = PairingProof.sign(retry)
        assert recovered is not None
        holder = reopened.verify_key(recovered)
        assert holder is not None and holder["username"] == AccountsStore.service_name(
            pair.secondary_id
        )
        with _node_home(monkeypatch, pair.primary_home):
            status, answer = _request(
                pair.service, PAIRING_COMPLETE_PATH, {**retry, "proof": proof}
            )
            assert status == 200 and "service_key" not in answer


def test_a_service_key_that_could_not_be_staged_is_still_installed(completion_pair, monkeypatch):
    pair, save = completion_pair, PairingCompletion._save_attempt
    _migrated(pair, monkeypatch)
    _approve(pair)

    def no_staging(path, attempt):
        if "service_key" in attempt:
            raise OSError("no space left on device")
        save(path, attempt)

    monkeypatch.setattr(PairingCompletion, "_save_attempt", staticmethod(no_staging))
    with _node_home(monkeypatch, pair.secondary_home):
        assert _complete_on_the_secondary(pair, monkeypatch)
        key = ServiceKey.read()
    assert key is not None and pair.service.store.verify_key(key) is not None


def _mint_and_revoke_elsewhere(store, name):
    """Another program mints this account's key and takes it back; False when the store is taken."""
    with closing(sqlite3.connect(store.path, timeout=0)) as other:
        AccountsCutover.admit(other)
        try:
            with other:
                other.execute(
                    "INSERT INTO keys (key_hash, user_id, key_name, created, revoked)"
                    " SELECT 'elsewhere', user_id, 'node', 1, 2 FROM users WHERE username = ?",
                    (name,),
                )
        except sqlite3.OperationalError as error:
            assert "locked" in str(error)
            return False
    return True


def test_a_first_service_key_is_looked_up_and_made_in_one_step(completion_pair, monkeypatch):
    store, node = completion_pair.service.store, completion_pair.secondary_id
    name = store.ensure_service_account(node)["username"]
    insert, got_in = store._insert_key, []

    def insert_late(*args):
        got_in.append(_mint_and_revoke_elsewhere(store, name))
        return insert(*args)

    monkeypatch.setattr(store, "_insert_key", insert_late)
    key = store.first_node_key(node)
    assert got_in == [False], "a key was made and revoked between the look and the new key"
    assert store.verify_key(key)["username"] == name
    store.revoke_key(name, "node")
    assert store.first_node_key(node) is None


def _reserve_elsewhere(store, node, *, keyed):
    """Another program makes this node's account; False when the store is taken."""
    name = AccountsStore.service_name(node)
    with closing(sqlite3.connect(store.path, timeout=0)) as other:
        AccountsCutover.admit(other)
        try:
            with other:
                other.execute(
                    "INSERT INTO people (user_id, username, username_lower, password_hash, role,"
                    " service, must_change, created) VALUES ('elsewhere', ?, ?, '', 'user', 1, 0, 1)",
                    (name, name),
                )
        except sqlite3.OperationalError as error:
            assert "locked" in str(error)
            return False
    return not keyed or _mint_and_revoke_elsewhere(store, name)


@pytest.mark.parametrize("keyed", [False, True], ids=["reserved", "keyed-and-revoked"])
def test_a_node_that_registers_gets_no_key_beside_an_earlier_one(completion_pair, keyed):
    store = completion_pair.service.store
    node = "88888888-8888-4888-8888-888888888888"
    looked, got_in = [], []

    def after_the_look(statement):
        if looked and not got_in:
            got_in.append(_reserve_elsewhere(store, node, keyed=keyed))
        if "FROM users" in statement:
            looked.append(statement)

    store.db.set_trace_callback(after_the_look)
    try:
        status, answer = _request(completion_pair.service, NODES_PATH, {"node_id": node})
    finally:
        store.db.set_trace_callback(None)
    (earlier,) = got_in
    assert status in (200, 201)
    assert ("key" in answer) is not earlier, "the account was there first, or this request made it"
    assert answer["created"] is not earlier
    if not earlier:
        assert store.verify_key(answer["key"])["username"] == store.service_name(node)
    again = _request(completion_pair.service, NODES_PATH, {"node_id": node})
    assert again[0] == 200 and "key" not in again[1]


def test_a_migrated_secondary_paired_the_old_way_gets_its_key_once_its_old_pairing_is_removed(
    completion_pair, monkeypatch
):
    pair = completion_pair
    _migrated(pair, monkeypatch)
    NodePairing.save_approved_peer(
        {"node": pair.secondary_id, "name": "old", "user": "fixture-account", "ssh_port": 22}
    )
    _approve(pair)
    # The command on the secondary names the removal (SecondaryPairing._unfinished).
    assert _request(pair.service, PAIRING_PREPARE_PATH, pair.fields)[0] == 409
    _remove_member(pair, monkeypatch)
    key = _finish_on_the_secondary(pair, monkeypatch)
    assert key is not None and pair.service.store.verify_key(key) is not None


def _commit_record_only(pair, monkeypatch):
    """The primary publishes the member and stops before it notes that the approval is used."""
    save_peer = NodePairing.save_approved_peer

    def stop_after_the_record(record):
        save_peer(record)
        raise OSError("the primary stopped after publishing the record")

    with monkeypatch.context() as stopped:
        stopped.setattr(NodePairing, "save_approved_peer", stop_after_the_record)
        with pytest.raises(OSError, match="primary stopped"):
            pair.service.pairing.complete(pair.fields)


def _committed_pair(pair, monkeypatch, *, recorded_only=False):
    """The primary has the member; the secondary never got the answer."""
    _approve(pair)
    monkeypatch.setattr(NodePairing, "verify_approved_peer", lambda *_: True)
    if recorded_only:
        _commit_record_only(pair, monkeypatch)
    else:
        assert _request(pair.service, PAIRING_COMPLETE_PATH, pair.fields)[0] == 200
    assert NodePairing.record_path(pair.secondary_id).is_file()


def _ask_again(pair, monkeypatch, clock, *, home=None):
    """A fresh, approved request of the same node id, a second later."""
    clock[0] += 1
    fields = {**pair.fields, "receipt": f"{2:064x}"}
    status, pending = _request(pair.service, PAIRING_REQUESTS_PATH, fields)
    assert status == 201
    fields["id"] = pending["id"]
    with _node_home(monkeypatch, home or pair.secondary_home):
        fields["proof"] = PairingProof.sign(fields)
    fresh = pair._replace(fields=fields)
    _approve(fresh)
    return fresh


@pytest.mark.parametrize("recorded_only", [False, True], ids=["committed", "record-only"])
def test_a_committed_membership_is_recovered_after_the_grant_expired(
    completion_pair, monkeypatch, clock, recorded_only
):
    pair = completion_pair
    _committed_pair(pair, monkeypatch, recorded_only=recorded_only)
    monkeypatch.setattr(
        NodePairing, "verify_approved_peer", lambda *_: pytest.fail("a member was probed again")
    )
    clock[0] += GRANT_TTL_S + 1
    # Any other use of the queue sweeps the expired receipts.
    assert _request(pair.service, PAIRING_REQUESTS_PATH, authorization=pair.admin)[0] == 200
    receipt = {"receipt": pair.fields["receipt"]}
    assert _request(pair.service, PAIRING_STATUS_PATH, receipt)[1]["status"] == "approved"
    for changed in ({"proof": "0" * 128}, {"public_key": _key()}, {"host_key": _key()}):
        status, _ = _request(pair.service, PAIRING_COMPLETE_PATH, {**pair.fields, **changed})
        assert status == 404
    for endpoint in (PAIRING_PREPARE_PATH, PAIRING_COMPLETE_PATH):
        assert _request(pair.service, endpoint, pair.fields)[0] == 200
    assert _used_at(pair) is not None
    assert [record["node"] for record in NodePairing.paired()] == [pair.secondary_id]

    # The membership is what keeps the receipt: without it the expired grant is over for good.
    record = NodePairing.record_path(pair.secondary_id)
    member = record.read_text()
    record.unlink()
    assert _request(pair.service, PAIRING_REQUESTS_PATH, authorization=pair.admin)[0] == 200
    record.write_text(member)
    assert _request(pair.service, PAIRING_STATUS_PATH, receipt)[0] == 404
    assert _request(pair.service, PAIRING_COMPLETE_PATH, pair.fields)[0] == 404


def test_a_fresh_request_of_the_same_machine_takes_over_its_unfinished_membership(
    completion_pair, monkeypatch, clock
):
    pair = completion_pair
    _committed_pair(pair, monkeypatch)
    fresh = _ask_again(pair, monkeypatch, clock)
    probes = []
    monkeypatch.setattr(
        NodePairing, "verify_approved_peer", lambda *_: probes.append(1) or len(probes) > 1
    )
    old_record = NodePairing.record_path(pair.secondary_id).read_text()
    assert _request(fresh.service, PAIRING_COMPLETE_PATH, fresh.fields)[0] == 409
    assert NodePairing.record_path(pair.secondary_id).read_text() == old_record
    assert _request(fresh.service, PAIRING_PREPARE_PATH, fresh.fields)[0] == 200
    assert _request(fresh.service, PAIRING_COMPLETE_PATH, fresh.fields)[0] == 200
    assert len(probes) == 2, "the new request is checked over SSH like the first"
    [record] = NodePairing.paired()
    assert record["pairing_request"] == record["pairing"] == fresh.fields["id"]
    # The request it replaced cannot take the membership back.
    assert _request(pair.service, PAIRING_COMPLETE_PATH, pair.fields)[0] == 409
    [record] = NodePairing.paired()
    assert record["pairing_request"] == fresh.fields["id"]


@pytest.mark.parametrize("difference", ["node-key", "host-key"])
def test_a_fresh_request_of_another_machine_cannot_take_over_a_member(
    completion_pair, monkeypatch, clock, tmp_path, difference
):
    pair = completion_pair
    _committed_pair(pair, monkeypatch)
    member = NodePairing.record_path(pair.secondary_id).read_text()
    home = pair.secondary_home
    if difference == "node-key":
        private = Ed25519PrivateKey.generate()
        home = tmp_path / "another-machine"
        with _node_home(monkeypatch, home):
            NodePairing.key_path().parent.mkdir(parents=True)
            NodePairing.key_path().write_bytes(
                private.private_bytes(Encoding.PEM, PrivateFormat.OpenSSH, NoEncryption())
            )
        public = private.public_key().public_bytes(Encoding.OpenSSH, PublicFormat.OpenSSH)
        changed = pair._replace(fields={**pair.fields, "public_key": public.decode("ascii")})
    else:
        changed = pair._replace(fields={**pair.fields, "host_key": _key()})
    fresh = _ask_again(changed, monkeypatch, clock, home=home)
    assert _request(fresh.service, PAIRING_COMPLETE_PATH, fresh.fields)[0] == 409
    assert NodePairing.record_path(pair.secondary_id).read_text() == member
    assert _used_at(fresh) is None


def _remove(pair, monkeypatch):
    # The revocation asks a root helper; test_cluster_certificates.py runs it.
    monkeypatch.setattr(NodeCertificate, "revoke", classmethod(lambda cls, node_id: None))
    return NodeRemove.remove(pair.secondary_id, pair.service.store, local_only=True)


def _remove_member(pair, monkeypatch):
    result = _remove(pair, monkeypatch)
    assert result["removed"], result
    assert NodePairing.paired() == []


def test_a_removed_node_cannot_come_back_with_the_approval_it_had(completion_pair, monkeypatch):
    pair = completion_pair
    _committed_pair(pair, monkeypatch, recorded_only=True)
    assert _used_at(pair) is None, "the primary stopped before it noted the use"
    _remove_member(pair, monkeypatch)
    for endpoint in (PAIRING_PREPARE_PATH, PAIRING_COMPLETE_PATH):
        assert _request(pair.service, endpoint, pair.fields)[0] == 404
    receipt = {"receipt": pair.fields["receipt"]}
    assert _request(pair.service, PAIRING_STATUS_PATH, receipt)[0] == 404
    assert NodePairing.paired() == []


def test_a_removal_keeps_a_later_approval_of_the_same_machine(completion_pair, monkeypatch, clock):
    pair = completion_pair
    _committed_pair(pair, monkeypatch, recorded_only=True)
    clock[0] += GRANT_TTL_S
    fresh = _ask_again(pair, monkeypatch, clock)
    _remove_member(pair, monkeypatch)
    assert _request(pair.service, PAIRING_COMPLETE_PATH, pair.fields)[0] == 404
    assert _request(fresh.service, PAIRING_COMPLETE_PATH, fresh.fields)[0] == 200
    [record] = NodePairing.paired()
    assert record["pairing_request"] == fresh.fields["id"]


def test_a_removal_that_cannot_end_the_approval_keeps_the_node_and_says_so(
    completion_pair, monkeypatch
):
    pair = completion_pair
    _committed_pair(pair, monkeypatch, recorded_only=True)

    def locked(_self, _request_id):
        raise sqlite3.OperationalError("database is locked")

    monkeypatch.setattr(PairingRequests, "end_approval", locked)
    result = _remove(pair, monkeypatch)
    assert not result["removed"] and result["failed"] == ["pairing-approval"]
    assert [record["node"] for record in NodePairing.paired()] == [pair.secondary_id]


def _cut_off_removal(pair, monkeypatch, where, name):
    """The removal is killed when it calls `name`."""

    def killed(*_args, **_kwargs):
        raise KeyboardInterrupt

    with monkeypatch.context() as patched:
        patched.setattr(where, name, killed)
        with pytest.raises(KeyboardInterrupt):
            _remove(pair, monkeypatch)
    assert NodePairing.removal_path(pair.secondary_id).is_file()


def _member(pair) -> dict:
    return json.loads(NodePairing.record_path(pair.secondary_id).read_text())


def test_a_removal_that_finds_a_newer_pairing_removes_nothing(completion_pair, monkeypatch, clock):
    pair = completion_pair
    _committed_pair(pair, monkeypatch)
    fresh = _ask_again(pair, monkeypatch, clock)
    member_lock, late = getattr(NodePairing, "member_lock", None), [fresh]

    @contextmanager
    def paired_again_first(node_id, **options):
        if late:
            assert _request(late.pop().service, PAIRING_COMPLETE_PATH, fresh.fields)[0] == 200
        with member_lock(node_id, **options):
            yield

    monkeypatch.setattr(NodePairing, "member_lock", paired_again_first, raising=False)
    monkeypatch.setattr(
        NodeRemove, "_revoke", lambda *_: pytest.fail("the newer pairing lost its keys")
    )
    pins = NodePairing.known_hosts().read_text()
    result = _remove(pair, monkeypatch)
    assert not result["removed"] and result["revoked"] == []
    assert "paired again" in result["message"]
    assert _member(pair)["pairing_request"] == fresh.fields["id"]
    assert NodePairing.is_member(pair.secondary_id)
    assert NodePairing.known_hosts().read_text() == pins


@pytest.mark.parametrize("local_only", [False, True], ids=["asked", "local-only"])
def test_a_replacement_completed_during_a_removal_survives_it(
    completion_pair, monkeypatch, clock, local_only
):
    pair = completion_pair
    _committed_pair(pair, monkeypatch)
    fresh = _ask_again(pair, monkeypatch, clock)
    monkeypatch.setattr(NodeCertificate, "revoke", classmethod(lambda cls, node_id: None))
    monkeypatch.setattr(NodePoolTimer, "install", classmethod(lambda cls: True))
    touched: list[str] = []
    monkeypatch.setattr(
        NodePairing, "verify_approved_peer", lambda *_: touched.append("probe") or True
    )
    publish, expect = NodePairing.publish, NodePoolCheck.expect
    monkeypatch.setattr(
        NodePairing, "publish", lambda *a, **k: touched.append("publish") or publish(*a, **k)
    )
    monkeypatch.setattr(
        NodePoolCheck, "expect", lambda node_id: touched.append("expect") or expect(node_id)
    )
    tries: list[tuple[str, int]] = []

    def complete(when: str) -> None:
        for _ in range(2):
            status, _answer = _request(fresh.service, PAIRING_COMPLETE_PATH, fresh.fields)
            tries.append((when, status))

    end_approval = PairingRequests.end_approval

    def around_the_approval(queue, request_id):
        complete("approval open")
        end_approval(queue, request_id)
        complete("approval ended")

    def told(_removal):
        complete("node told")
        return True, ""

    monkeypatch.setattr(PairingRequests, "end_approval", around_the_approval)
    monkeypatch.setattr(RemovedNodes, "_ask", told)
    result = NodeRemove.remove(pair.secondary_id, pair.service.store, local_only=local_only)
    assert result["removed"], result
    steps = ["approval open", "approval ended", *([] if local_only else ["node told"])]
    assert tries == [(step, 503) for step in steps for _ in range(2)]
    assert touched == [], "a completion that waits for a removal changes nothing"
    assert NodePairing.paired() == []

    assert _request(fresh.service, PAIRING_COMPLETE_PATH, fresh.fields)[0] == 200
    assert _member(pair)["pairing_request"] == fresh.fields["id"]
    assert NodePairing.is_member(pair.secondary_id)
    assert _request(fresh.service, PAIRING_COMPLETE_PATH, fresh.fields)[0] == 200


class PushSession:
    """The bootstrap login of a push; the node says yes to all, and `during` runs meanwhile."""

    host, user, ssh_port = "box.example", "fixture-account", 22

    def __init__(self, run_dir: Path, host_key: str, during) -> None:
        self.run_dir, self.host_key, self.during = run_dir, host_key, during

    def host_key_lines(self) -> list[str]:
        return [self.host_key]

    def run(
        self, _command: str, input_text: str = "", timeout: float | None = None
    ) -> subprocess.CompletedProcess:
        self.during()
        return subprocess.CompletedProcess([], 0, "", "")


@pytest.mark.parametrize("first", ["push", "request"])
def test_a_push_and_a_request_for_one_machine_leave_one_membership(
    completion_pair, monkeypatch, clock, tmp_path, first
):
    pair = completion_pair
    _committed_pair(pair, monkeypatch)
    _remove_member(pair, monkeypatch)
    fresh = _ask_again(pair, monkeypatch, clock)
    monkeypatch.setattr(NodePairing, "_verified_push", lambda *_: True)
    statuses: list[int] = []

    def complete() -> int:
        return _request(fresh.service, PAIRING_COMPLETE_PATH, fresh.fields)[0]

    with ThreadPoolExecutor(max_workers=1) as executor:

        def during() -> None:
            statuses.append(executor.submit(complete).result(timeout=20))

        def push() -> bool:
            session = PushSession(tmp_path, pair.fields["host_key"], during)
            record = {"node": pair.secondary_id, "name": "box", "user": session.user}
            record |= {"ssh_port": 22, "address": session.host, "address_fixed": True}
            return NodePairing._enroll_push(
                session, "admin", {**record, "paired_by_push": True}, pair.primary_ssh_key, "follow"
            )

        if first == "push":
            assert push()
            assert statuses and set(statuses) == {503}
            assert complete() == 409
            assert _member(pair)["paired_by_push"] is True
        else:
            assert complete() == 200
            assert not push()
            assert statuses == [], "the push stops before it asks the node for anything"
            assert _member(pair)["pairing_request"] == fresh.fields["id"]
    assert len(NodePairing.paired()) == 1 and NodePairing.is_member(pair.secondary_id)


def test_a_stale_cleanup_leaves_a_newer_record_and_its_host_pin(
    completion_pair, monkeypatch, clock
):
    pair = completion_pair
    _committed_pair(pair, monkeypatch)
    stale = _member(pair)
    fresh = _ask_again(pair, monkeypatch, clock)
    assert _request(fresh.service, PAIRING_COMPLETE_PATH, fresh.fields)[0] == 200
    newer, pins = _member(pair), NodePairing.known_hosts().read_text()
    with pytest.raises(OSError, match="meanwhile"):
        NodePairing.forget(stale, ask_node=False)
    assert _member(pair) == newer
    assert NodePairing.known_hosts().read_text() == pins
    assert NodePairing.host_alias(pair.secondary_id) in pins


def test_a_cleanup_without_a_record_leaves_the_host_pin(completion_pair, monkeypatch):
    pair = completion_pair
    _committed_pair(pair, monkeypatch)
    record, pins = _member(pair), NodePairing.known_hosts().read_text()
    assert NodePairing.host_alias(pair.secondary_id) in pins
    NodePairing.record_path(pair.secondary_id).unlink()
    with pytest.raises(OSError, match="meanwhile"):
        NodePairing.forget(record, ask_node=False)
    assert NodePairing.known_hosts().read_text() == pins


def test_a_name_refresh_of_an_older_pairing_keeps_the_newer_record(
    completion_pair, monkeypatch, clock
):
    pair = completion_pair
    _committed_pair(pair, monkeypatch)
    stale = _member(pair)
    NodePairing._refresh_name(stale, "renamed")
    assert _member(pair)["name"] == "renamed", "its own record takes the new name"
    fresh = _ask_again(pair, monkeypatch, clock)
    assert _request(fresh.service, PAIRING_COMPLETE_PATH, fresh.fields)[0] == 200
    newer = _member(pair)
    NodePairing._refresh_name(stale, "renamed-later")
    assert _member(pair) == newer


def test_a_killed_removal_does_not_block_a_fresh_approval(completion_pair, monkeypatch, clock):
    pair = completion_pair
    _committed_pair(pair, monkeypatch)
    _cut_off_removal(pair, monkeypatch, NodePairing, "forget")
    fresh = _ask_again(pair, monkeypatch, clock)
    assert _request(fresh.service, PAIRING_COMPLETE_PATH, fresh.fields)[0] == 200
    assert _member(pair)["pairing_request"] == fresh.fields["id"]
    assert NodePairing.is_member(pair.secondary_id)


def test_a_publication_stopped_halfway_is_finished_by_the_retry(
    completion_pair, monkeypatch, clock
):
    pair = completion_pair
    _committed_pair(pair, monkeypatch)
    _cut_off_removal(pair, monkeypatch, NodePairing, "forget")
    fresh = _ask_again(pair, monkeypatch, clock)
    save = NodePairing._save

    def save_and_stop(record):
        save(record)
        raise KeyboardInterrupt

    with monkeypatch.context() as stopped:
        stopped.setattr(NodePairing, "_save", save_and_stop)
        with pytest.raises(KeyboardInterrupt):
            _request(fresh.service, PAIRING_COMPLETE_PATH, fresh.fields)
    assert not NodePairing.is_member(pair.secondary_id)
    assert _request(fresh.service, PAIRING_REQUESTS_PATH, authorization=pair.admin)[0] == 200
    assert _request(fresh.service, PAIRING_COMPLETE_PATH, fresh.fields)[0] == 200
    assert NodePairing.is_member(pair.secondary_id)
    assert _member(pair)["pairing_request"] == fresh.fields["id"]


@pytest.mark.parametrize(
    ("where", "name", "status"),
    [(NodeRemove, "_revoke", 409), (NodePairing, "forget", 404)],
    ids=["approval-open", "approval-ended"],
)
def test_a_node_whose_removal_began_cannot_finish_with_its_receipt(
    completion_pair, monkeypatch, where, name, status
):
    pair = completion_pair
    _committed_pair(pair, monkeypatch)
    _cut_off_removal(pair, monkeypatch, where, name)
    entry = NodePairing.removal_path(pair.secondary_id).read_text()
    assert _request(pair.service, PAIRING_COMPLETE_PATH, pair.fields)[0] == status
    assert NodePairing.removal_path(pair.secondary_id).read_text() == entry
    assert not NodePairing.is_member(pair.secondary_id)


def test_a_fresh_approval_at_the_same_clock_reading_replaces_the_old_membership(
    completion_pair, monkeypatch, clock
):
    pair = completion_pair
    _committed_pair(pair, monkeypatch)
    clock[0] -= 1  # `_ask_again` lets a second pass.
    fresh = _ask_again(pair, monkeypatch, clock)
    rows = pair.service.store.db.execute("SELECT approved_at FROM pairing_requests").fetchall()
    assert len({row["approved_at"] for row in rows}) == 1
    assert _request(fresh.service, PAIRING_COMPLETE_PATH, fresh.fields)[0] == 200
    assert _member(pair)["pairing_request"] == fresh.fields["id"]


def _complete_fixture_pair(pair: CompletionFixture, adapter: PairingCompletion) -> bool:
    return adapter.complete(
        request_id=pair.fields["id"],
        receipt=pair.fields["receipt"],
        public_key=pair.fields["public_key"],
        host_key=pair.fields["host_key"],
        ssh_user=pair.fields["ssh_user"],
    )


@pytest.mark.parametrize(
    "found",
    [
        pytest.param(False, id="not-advertised"),
        pytest.param(True, id="no-ssh-login"),
    ],
)
def test_a_machine_the_primary_does_not_find_is_not_told_of_a_failed_login(
    completion_pair, monkeypatch, capsys, found
):
    """Tracker #5251: both sides of the pairing, from the primary's browse to the words shown."""
    pair = completion_pair
    _approve(pair)
    tried, run = [], subprocess.run

    def ssh_refuses(command, *args, **options):
        if command[0] != "ssh":
            return run(command, *args, **options)
        tried.append(command)
        return subprocess.CompletedProcess(command, 255, "", "")

    advert = {"node": pair.secondary_id, "name": "second", "address": "192.0.2.7"}
    monkeypatch.setattr(NodeBrowser, "browse", lambda **_: [advert] if found else [])
    monkeypatch.setattr(subprocess, "run", ssh_refuses)
    statuses = []

    def call(_method, path, fields):
        with _node_home(monkeypatch, pair.primary_home):
            status, answer = _request(pair.service, path, dict(fields))
        statuses.append(status)
        return status, answer

    with _node_home(monkeypatch, pair.secondary_home):
        record = SecondaryPairingRecord(
            address="primary.example",
            port=8000,
            primary_id=pair.primary_id,
            ca_fingerprint="0" * 64,
            node_id=pair.secondary_id,
            request_id=pair.fields["id"],
            receipt=pair.fields["receipt"],
            public_key=pair.fields["public_key"],
            host_key=pair.fields["host_key"],
            ssh_user=pair.fields["ssh_user"],
        )
        record.save()
        assert SecondaryPairing._finish(call, record) == 1
    said = capsys.readouterr().out
    # The status an earlier release knows stays as it is.
    assert statuses == [200, 409], said
    assert bool(tried) is found
    assert ("could not log in to this machine over SSH" in said) is found, said
    assert ("does not find this machine on its network" in said) is not found, said


def test_completion_brings_the_certificate_only_once_membership_is_confirmed(
    completion_pair, monkeypatch
):
    pair = completion_pair
    _approve(pair)
    reachable, signed, installed, renewals = [False, True], [], [], []

    def sign(node_id, request):
        assert DoorNodeList.read()["new"] == [node_id], "marked before anything can stop it"
        signed.append((node_id, request, NodePairing.record_path(node_id).is_file()))
        return {"certificate": "a certificate", "trust": "a trust"}

    def post(path, fields):
        with _node_home(monkeypatch, pair.primary_home):
            return _request(pair.service, path, dict(fields))

    monkeypatch.setattr(NodePairing, "verify_approved_peer", lambda *_: reachable.pop(0))
    monkeypatch.setattr(NodeCertificate, "answer_request", sign)
    # The daily renewal is there before the membership is, so a cut-off pairing is finished.
    monkeypatch.setattr(
        NodeCertificate,
        "prepare",
        lambda: renewals.append(NodePairing.record_path(pair.secondary_id).exists()),
    )
    monkeypatch.setattr(NodeCertificateReceiver, "install", lambda *sent: installed.append(sent))
    monkeypatch.setattr(NodeServe, "admin_executable", lambda: A_RAGON_ADMIN)
    with _node_home(monkeypatch, pair.secondary_home):
        adapter = PairingCompletion(pair.primary_id, post)
        assert not _complete_fixture_pair(pair, adapter)
        assert signed == [] and installed == [] and renewals == []
        assert adapter.resume()
        [(node_id, request, was_a_member)] = signed
        assert node_id == pair.secondary_id and was_a_member
        # Each request is signed anew, so the key is compared: it is the node's pending one.
        sent, pending = (
            x509.load_pem_x509_csr(text.encode()).public_key()
            for text in (request, NodeCertificateReceiver.request())
        )
        assert sent == pending
    assert installed == [("a certificate", "a trust")]
    # Before the membership, and again for what the answer has to say.
    assert renewals == [False, True]
    assert DoorNodeList.read()["new"] == [pair.secondary_id], "its self-test is due"


@pytest.mark.parametrize("fault", ["renewal-not-started", "node-cannot-write"])
def test_completion_stands_when_a_certificate_step_fails(
    completion_pair, monkeypatch, caplog, fault
):
    pair = completion_pair
    _approve(pair)
    sent = []

    def post(path, fields):
        sent.append(dict(fields))
        with _node_home(monkeypatch, pair.primary_home):
            return _request(pair.service, path, dict(fields))

    monkeypatch.setattr(NodePairing, "verify_approved_peer", lambda *_: True)
    monkeypatch.setattr(NodeCertificate, "answer_request", lambda *_: {})
    monkeypatch.setattr(NodeServe, "admin_executable", lambda: A_RAGON_ADMIN)
    if fault == "renewal-not-started":
        monkeypatch.setattr(ClusterCertificateTimer, "install", classmethod(lambda cls: False))
    else:

        def refused(cls):
            raise PermissionError("cluster-tls is not writable")

        monkeypatch.setattr(NodeCertificateReceiver, "request", classmethod(refused))
    with _node_home(monkeypatch, pair.secondary_home):
        assert _complete_fixture_pair(pair, PairingCompletion(pair.primary_id, post))
    if fault == "renewal-not-started":
        assert "daily renewal of the certificates is not running" in caplog.text
    else:
        assert "certificate_request" not in sent[-1]
        assert "cluster-tls is not writable" in caplog.text


@pytest.mark.parametrize("refusal", ["bad-request", "expired-during-probe", "expired-on-resume"])
def test_terminal_completion_refusal_allows_pairing_with_another_primary(
    completion_pair, tmp_path, monkeypatch, clock, audit, refusal
):
    pair = completion_pair
    _approve(pair)
    monkeypatch.setattr(NodeServe, "admin_executable", lambda: A_RAGON_ADMIN)
    monkeypatch.setattr(NodePairing, "_advertised", lambda _node: {"address": "fixture.invalid"})

    def verify_peer(_record, _public_key):
        if refusal == "expired-during-probe":
            clock[0] += GRANT_TTL_S
        return refusal != "expired-on-resume"

    monkeypatch.setattr(NodePairing, "verify_approved_peer", verify_peer)
    replies = []

    def post(path, fields):
        if path == PAIRING_COMPLETE_PATH:
            assert not NodeAdminHop.primary_key_path().exists()
            if refusal == "bad-request":
                replies.append(400)
                return 400, {}
        with _node_home(monkeypatch, pair.primary_home):
            result = _request(pair.service, path, dict(fields))
        replies.append(result[0])
        return result

    with _node_home(monkeypatch, pair.secondary_home):
        keys_path = NodeServe.authorized_keys()
        keys_path.parent.mkdir(exist_ok=True)
        other_key = _key() + " fixture-untouched\n"
        keys_path.write_text(other_key)
        adapter = PairingCompletion(pair.primary_id, post)
        assert not _complete_fixture_pair(pair, adapter)
        pending = NodeSettings.path().with_name("pairing-completion.json")
        if refusal == "expired-on-resume":
            assert pending.is_file()
            assert (
                PAIRING_PROBE_PREFIX + NodeServe.key_tag(pair.primary_ssh_key)
                in keys_path.read_text()
            )
            clock[0] += GRANT_TTL_S
            assert not adapter.resume()
            assert replies == [200, 409, 404]
        else:
            assert replies == [200, 400 if refusal == "bad-request" else 404]
        assert NodeSettings.primary_unchosen()
        assert not NodeAdminHop.primary_key_path().exists()
        assert keys_path.read_text() == other_key
        assert not pending.exists()

    with _node_home(monkeypatch, pair.primary_home):
        assert _used_at(pair) is None
        assert not NodePairing.record_path(pair.secondary_id).exists()

    _assert_alternate_primary_pairs(tmp_path, pair, monkeypatch, clock, audit, other_key)


def _assert_alternate_primary_pairs(tmp_path, pair, monkeypatch, clock, audit, other_key):
    with _completion_pair(
        tmp_path / "alternate-primary", pair.secondary_home, monkeypatch, clock, audit
    ) as alternate:
        _approve(alternate)
        assert alternate.primary_id != pair.primary_id
        assert alternate.secondary_id == pair.secondary_id

        def post_alternate(path, fields):
            with _node_home(monkeypatch, alternate.primary_home):
                return _request(alternate.service, path, dict(fields))

        monkeypatch.setattr(NodePairing, "verify_approved_peer", lambda _record, _key: True)
        with _node_home(monkeypatch, alternate.secondary_home):
            assert _complete_fixture_pair(
                alternate, PairingCompletion(alternate.primary_id, post_alternate)
            )
            assert NodeSettings.pinned_primary() == alternate.primary_id
            assert (
                NodeAdminRuntime.read_pin(NodeAdminHop.primary_key_path())[0]
                == alternate.primary_id
            )
            original, restricted = NodeServe.authorized_keys().read_text().splitlines()
            assert original == other_key.rstrip()
            assert f'--key {NodeServe.key_tag(alternate.primary_ssh_key)}",' in restricted
        assert _used_at(alternate) is not None


@pytest.fixture
def pairing_cli(service, tmp_path, monkeypatch):
    """Run the real dispatcher and client against a recorded accounts-service adapter."""
    import ssl
    import threading
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
    from dreamference.node.node_advertiser import NodeAdvertiser
    from dreamference.vllm_server.model_gate_tls import (
        CA_CERT,
        SERVER_CERT,
        SERVER_KEY,
        ModelGateTls,
    )

    _switch(True)
    primary = NodeIdentity.ensure()
    home = tmp_path / "ragon-home"
    home.mkdir()
    monkeypatch.setenv("CODEX_HOME", str(home))
    monkeypatch.chdir(tmp_path)

    def unexpected_prompt(*args, **kwargs):
        pytest.fail("Pairing approval prompted for input")

    monkeypatch.setattr("builtins.input", unexpected_prompt)
    monkeypatch.setattr("getpass.getpass", unexpected_prompt)

    calls = []

    certs = ModelGateTls.ensure(names=["localhost"])
    fingerprint = ModelGateTls.fingerprint((certs / CA_CERT).read_bytes()).replace(":", "").lower()
    service.signer.node_id = primary

    class Gate(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            if self.path == "/ragon/v1/info":
                status, answer = 200, {"node_id": primary, "primary_id": primary, "accounts": True}
            else:
                data = self.rfile.read(int(self.headers.get("Content-Length", 0)))
                payload = json.loads(data) if data else None
                if self.path == "/oauth/token":
                    payload.pop("refresh_token", None)
                calls.append((self.command, self.path, payload))
                headers = {key.lower(): value for key, value in self.headers.items()}
                status, _, answer = service.handle(self.command, self.path, headers, data)
            content = json.dumps(answer).encode()
            self.send_response(status)
            self.send_header("Content-Length", str(len(content)))
            self.end_headers()
            self.wfile.write(content)

        do_POST = do_GET  # noqa: N815 - BaseHTTPRequestHandler protocol

    server = ThreadingHTTPServer(("localhost", 0), Gate)
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(certs / SERVER_CERT, certs / SERVER_KEY)
    server.socket = tls.wrap_socket(server.socket, server_side=True)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    monkeypatch.setattr(NodeAdvertiser, "model_port", lambda: server.server_port)

    def use_session(authorization, refresh=None):
        token = authorization.removeprefix("Bearer ")
        tokens = {"id_token": token, "access_token": token}
        if refresh is not None:
            tokens["refresh_token"] = refresh
        (home / "auth.json").write_text(json.dumps({"tokens": tokens}), encoding="utf-8")
        (home / "primary.json").write_text(
            json.dumps(
                {
                    "primary_id": primary,
                    "primary_name": "Primary",
                    "kind": "account",
                    "authority_sha256": fingerprint,
                }
            ),
            encoding="utf-8",
        )

    def run(*args):
        with pytest.raises(SystemExit) as result:
            DreamferenceCLIController.run_cli(["node", "approve", *args], log_startup=False)
        return result.value.code

    try:
        yield use_session, run, calls
    finally:
        server.shutdown()
        server.server_close()
        thread.join()


@pytest.mark.parametrize("key", ["sk-ragon-of-this-run", " another-shape "])
def test_a_run_with_its_own_key_approves_nothing(
    service, pairing_cli, tmp_path, capsys, monkeypatch, key
):
    """`RAGON_API_KEY` counts for this run only: the stored admin sign-in is not used for it."""
    use_session, run, calls = pairing_cli
    use_session(_signin(service, "cli-admin", admin=True))
    fields = _fields(1, _key())
    request_id = _request(service, PAIRING_REQUESTS_PATH, fields)[1]["id"]
    home = tmp_path / "ragon-home"
    kept = {path.name: path.read_bytes() for path in home.iterdir()}
    monkeypatch.setenv("RAGON_API_KEY", key)
    for args in ((), (request_id,)):
        assert run(*args) == 1
        shown = capsys.readouterr()
        assert "RAGON_API_KEY" in shown.err
        assert len(shown.err.splitlines()) == 1
        assert key.strip() not in shown.err + shown.out
        assert request_id not in shown.out
    assert calls == []
    assert {path.name: path.read_bytes() for path in home.iterdir()} == kept
    monkeypatch.setenv("RAGON_API_KEY", " ")
    assert run() == 0
    assert request_id in capsys.readouterr().out


def test_primary_cli_displays_and_approves_once(service, pairing_cli, capsys, audit):
    use_session, run, calls = pairing_cli
    use_session(_signin(service, "cli-admin"))
    fields = _fields(1, _key())
    status, secondary = _request(service, PAIRING_REQUESTS_PATH, fields)
    assert status == 201
    request_id = secondary["id"]

    assert run() == 0
    shown = capsys.readouterr().out
    assert f"{request_id}  {fields['node_id']}  {secondary['code']}" in shown
    assert calls == [("GET", PAIRING_REQUESTS_PATH, None)]
    assert run(request_id) == 0
    assert "approved" in capsys.readouterr().out
    assert run(request_id) == 1
    assert "already approved" in capsys.readouterr().err
    assert calls[1:] == [("POST", PAIRING_APPROVE_PATH, {"id": request_id})] * 2
    _, answer = _request(service, PAIRING_STATUS_PATH, {"receipt": fields["receipt"]})
    assert answer["status"] == "approved"
    approval_events = [line for line in audit if "event=node_pairing_approved " in line]
    assert len(approval_events) == 1
    assert "user=cli-admin " in approval_events[0]
    assert request_id in approval_events[0]
    assert secondary["code"] not in approval_events[0]


def test_primary_cli_refreshes_expired_access_for_list_and_approve(
    service, pairing_cli, capsys, audit, tmp_path, clock
):
    from dreamference.accounts.refresh_rotation import GRACE_S

    use_session, run, calls = pairing_cli
    expired, refresh = _expired_session(service, "cli-admin", admin=True)
    # Enter the rotation mode used by clients that already save each successor.
    grant = {"grant_type": "refresh_token", "refresh_token": refresh}
    status, offered = _request(service, "/oauth/token", grant)
    assert status == 200
    grant["refresh_token"] = offered["refresh_token"]
    status, current = _request(service, "/oauth/token", grant)
    assert status == 200
    use_session(expired, current["refresh_token"])
    auth_file = tmp_path / "ragon-home" / "auth.json"
    original_auth = json.loads(auth_file.read_text())
    fields = _fields(1, _key())
    _, secondary = _request(service, PAIRING_REQUESTS_PATH, fields)
    request_id = secondary["id"]

    assert run() == 0
    assert f"{request_id}  {fields['node_id']}  {secondary['code']}" in capsys.readouterr().out
    clock[0] += GRACE_S + 1
    assert run(request_id) == 0
    assert "approved" in capsys.readouterr().out

    listing = ("GET", PAIRING_REQUESTS_PATH, None)
    approve = ("POST", PAIRING_APPROVE_PATH, {"id": request_id})
    refresh = ("POST", "/oauth/token", {"grant_type": "refresh_token"})
    assert calls == [listing, refresh, listing, approve]
    saved = json.loads(auth_file.read_text())
    updated = saved["tokens"]
    if updated["refresh_token"] == current["refresh_token"]:
        pytest.fail("Pairing listing did not save the refresh successor")
    grant["refresh_token"] = updated["refresh_token"]
    status, _ = _request(service, "/oauth/token", grant)
    assert status == 200
    saved["tokens"] = original_auth["tokens"]
    if saved != original_auth:
        pytest.fail("Pairing approval changed unrelated account data")
    assert sum("event=node_pairing_approved " in line for line in audit) == 1


def test_primary_cli_names_the_lock_that_another_process_keeps(
    service, pairing_cli, tmp_path, monkeypatch, capsys
):
    from dreamference.node import primary_sign_in

    monkeypatch.setattr(primary_sign_in, "LOCK_WAIT_S", 0.2)
    use_session, run, calls = pairing_cli
    use_session(*_expired_session(service, "cli-admin", admin=True))
    auth_file = tmp_path / "ragon-home" / "auth.json"
    before = auth_file.read_bytes()
    with primary_sign_in.PrimarySignIn.lock(auth_file):
        assert run() == 1
        assert str(auth_file.with_name("sign-in.lock")) in capsys.readouterr().err
        assert auth_file.read_bytes() == before
    assert calls == []


def test_primary_cli_resumes_when_the_other_writer_exits(
    service, pairing_cli, tmp_path, capsys, monkeypatch
):
    use_session, run, calls = pairing_cli
    use_session(*_expired_session(service, "cli-admin", admin=True))
    auth_file = tmp_path / "ragon-home" / "auth.json"
    stale = tmp_path / "dreamference"
    stale.mkdir()
    (stale / "__init__.py").write_text('raise ImportError("stale package")\n', encoding="utf-8")
    monkeypatch.setenv("PYTHONPATH", str(tmp_path))
    checkout = Path(__file__).resolve().parents[1]
    pythonpath = os.pathsep.join(filter(None, [str(checkout), os.environ.get("PYTHONPATH")]))
    hold = (
        "import os, sys; from pathlib import Path; "
        "from dreamference.node.primary_sign_in import PrimarySignIn; "
        "guard = PrimarySignIn.lock(Path(sys.argv[1])); guard.__enter__(); os._exit(0)"
    )
    subprocess.run(
        [sys.executable, "-c", hold, str(auth_file)],
        cwd=checkout,
        env={**os.environ, "PYTHONPATH": pythonpath},
        check=True,
        timeout=15,
    )
    assert run() == 0
    assert "No pending node pairing requests." in capsys.readouterr().out
    assert auth_file.with_name("sign-in.lock").is_file()
    assert len(calls) == 3


def test_primary_cli_uses_the_renewal_published_under_the_lock(
    service, pairing_cli, tmp_path, capsys, monkeypatch
):
    from dreamference.node.node_pairing_admin import NodePairingAdmin
    from dreamference.node.primary_sign_in import PrimarySignIn

    use_session, run, calls = pairing_cli
    current, refresh = _signin_tokens(service, "cli-admin", admin=True)
    claims = service.signer.verify(current)
    claims["exp"] = claims["iat"]
    use_session("Bearer " + service.signer.sign(claims), refresh)
    auth_file = tmp_path / "ragon-home" / "auth.json"
    request = NodePairingAdmin._request

    def request_during_renewal(peer, token, request_id):
        status, answer = request(peer, token, request_id)
        if status in (401, 403):
            with PrimarySignIn.lock(auth_file):
                use_session("Bearer " + current, refresh)
        return status, answer

    monkeypatch.setattr(NodePairingAdmin, "_request", staticmethod(request_during_renewal))
    assert run() == 0
    assert "No pending node pairing requests." in capsys.readouterr().out
    assert calls == [("GET", PAIRING_REQUESTS_PATH, None)] * 2


def test_primary_cli_says_when_a_full_queue_turned_a_node_away(service, pairing_cli, capsys):
    use_session, run, _ = pairing_cli
    access, refresh = _signin_tokens(service, "cli-admin", admin=True)
    use_session("Bearer " + access, refresh)
    public_key = _key()
    for index in range(1, 6):
        assert _request(service, PAIRING_REQUESTS_PATH, _fields(index, public_key))[0] == 201
    assert run() == 0
    assert "turned away" not in capsys.readouterr().out
    assert _request(service, PAIRING_REQUESTS_PATH, _fields(6, public_key))[0] == 429
    assert run() == 0
    assert "queue is full" in capsys.readouterr().out


@pytest.mark.parametrize("admin", [True, False], ids=["revoked-admin", "live-non-admin"])
def test_primary_cli_refuses_expired_access_without_admin_session(
    service, pairing_cli, capsys, audit, *, admin
):
    use_session, run, calls = pairing_cli
    _signin(service, "cli-admin")
    expired, refresh = _expired_session(service, "cli-user", admin=admin)
    if admin:
        assert service.store.revoke_refresh_token(refresh)
    use_session(expired, refresh)
    fields = _fields(1, _key())
    _, secondary = _request(service, PAIRING_REQUESTS_PATH, fields)
    request_id = secondary["id"]
    refresh_call = ("POST", "/oauth/token", {"grant_type": "refresh_token"})

    for args, attempt in (
        ((), ("GET", PAIRING_REQUESTS_PATH, None)),
        ((request_id,), ("POST", PAIRING_APPROVE_PATH, {"id": request_id})),
    ):
        calls.clear()
        assert run(*args) == 1
        denied = capsys.readouterr()
        assert "admin session" in denied.err
        assert secondary["code"] not in denied.out
        assert calls == ([attempt, refresh_call] if admin else [attempt, refresh_call, attempt])
    _, answer = _request(service, PAIRING_STATUS_PATH, {"receipt": fields["receipt"]})
    assert answer["status"] == "pending"
    assert not any("event=node_pairing_approved " in line for line in audit)


def test_primary_cli_refuses_expired_request(service, pairing_cli, clock, capsys, audit):
    use_session, run, calls = pairing_cli
    use_session(_signin(service, "cli-admin"))
    _, secondary = _request(service, PAIRING_REQUESTS_PATH, _fields(1, _key()))
    request_id = secondary["id"]
    clock[0] += 600

    assert run(request_id) == 1
    assert "expired" in capsys.readouterr().err
    assert calls == [("POST", PAIRING_APPROVE_PATH, {"id": request_id})]
    assert not any("event=node_pairing_approved " in line for line in audit)


def test_primary_cli_refuses_non_admin(service, pairing_cli, capsys, audit):
    use_session, run, calls = pairing_cli
    _signin(service, "cli-admin")
    use_session(_signin(service, "cli-member", admin=False))
    fields = _fields(1, _key())
    _, secondary = _request(service, PAIRING_REQUESTS_PATH, fields)
    request_id = secondary["id"]

    assert run() == 1
    denied_list = capsys.readouterr()
    assert "admin session" in denied_list.err
    assert secondary["code"] not in denied_list.out
    assert run(request_id) == 1
    assert "admin session" in capsys.readouterr().err
    assert calls == [
        ("GET", PAIRING_REQUESTS_PATH, None),
        ("POST", PAIRING_APPROVE_PATH, {"id": request_id}),
    ]
    _, answer = _request(service, PAIRING_STATUS_PATH, {"receipt": fields["receipt"]})
    assert answer["status"] == "pending"
    assert not any("event=node_pairing_approved " in line for line in audit)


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
    _switch(False)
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


@pytest.mark.parametrize("change", ["key revoked", "admin removed"])
def test_messenger_approval_refuses_a_revoked_key_and_a_removed_admin(
    service: AccountsOauth, change: str
) -> None:
    _switch(True)
    _signin(service, "fixture-admin")
    _signin(service, "fixture-other-admin")
    authorization = _messenger(service, "fixture-admin", "discord", "701")
    _, pending = _request(service, PAIRING_REQUESTS_PATH, _fields(1, _key()))
    actor = {"kind": "discord", "identity": "701"}
    assert _request(service, PAIRING_MESSENGER_PATH, actor, authorization)[0] == 200
    if change == "key revoked":
        with service.store.db:
            service.store.db.execute(
                "UPDATE keys SET revoked = 1 WHERE key_hash = ?",
                (service.store._hash(authorization.removeprefix("Bearer ")),),
            )
    else:
        service.store.remove_user("fixture-admin")
    for fields in (actor, {**actor, "id": pending["id"]}):
        assert _request(service, PAIRING_MESSENGER_PATH, fields, authorization)[0] == 403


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


@pytest.mark.parametrize("layout", ["old", "unknown", "unbound", "another-primary"])
def test_pairing_approval_requires_the_local_primary_record(layout, pairing_cli, service, tmp_path):
    """The CLI stays signed out until the local node owns the stored account."""
    _, approve, calls = pairing_cli
    token = _signin(service, "fixture").removeprefix("Bearer ")
    home = tmp_path / "ragon-home"
    primary_id = NodeIdentity.read()
    path = home / "auth.json"
    entry = {"tokens": {"access_token": token}}
    binding = home / "primary.json"
    if layout == "old":
        entry = {"version": 2, "active": primary_id, "entries": {primary_id: entry}}
    elif layout == "unknown":
        entry["version"] = 99
    path.write_text(json.dumps(entry), encoding="utf-8")
    if layout == "another-primary":
        binding.write_text(
            json.dumps(
                {
                    "primary_id": "different",
                    "primary_name": "Different",
                    "authority_sha256": "a1" * 32,
                    "kind": "account",
                }
            ),
            encoding="utf-8",
        )
    before = path.read_bytes()
    assert approve() != 0
    assert calls == []
    assert path.read_bytes() == before


@pytest.mark.skipif(sys.platform != "win32", reason="requires an NTFS owner ACL")
def test_pairing_renewal_secures_the_staging_file_before_writing(tmp_path, monkeypatch):
    from dreamference.node import node_pairing_admin
    from dreamference.node.service_key import is_private_path, set_windows_acl

    protected = []

    def observe_private_file(path):
        set_windows_acl(path)
        assert is_private_path(path)
        protected.append(path.stat().st_size)

    monkeypatch.setattr(node_pairing_admin, "set_windows_acl", observe_private_file)
    destination = tmp_path / "auth.json"
    node_pairing_admin.NodePairingAdmin._write_auth(destination, {"fixture": True})
    assert protected == [0]
    assert is_private_path(destination)
    assert json.loads(destination.read_bytes()) == {"fixture": True}
