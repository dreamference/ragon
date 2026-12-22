import json
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from pathlib import Path
from threading import Barrier
from unittest.mock import Mock

import pytest
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

from dreamference.accounts.accounts_oauth import AccountsOauth
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import ROLE_ADMIN, ROLE_USER, AccountsStore
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.node.join_transport import (
    PAIRING_APPROVE_PATH,
    PAIRING_REQUESTS_PATH,
    PAIRING_STATUS_PATH,
)
from dreamference.node.node_settings import ROLE_SINGLE, NodeSettings
from dreamference.node.pairing_requests import PairingRequests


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


def test_node_pairing_admin_imports_in_fresh_interpreter() -> None:
    result = subprocess.run(
        [
            sys.executable,
            "-c",
            "import sys\n"
            "assert 'dreamference.accounts' not in sys.modules\n"
            "from dreamference.node.node_pairing_admin import NodePairingAdmin",
        ],
        cwd=Path(__file__).resolve().parents[1],
        capture_output=True,
        text=True,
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


@pytest.mark.parametrize(
    ("method", "path"),
    [
        ("POST", PAIRING_REQUESTS_PATH),
        ("GET", PAIRING_REQUESTS_PATH),
        ("POST", PAIRING_STATUS_PATH),
        ("POST", PAIRING_APPROVE_PATH),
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


@pytest.fixture
def pairing_cli(service, tmp_path, monkeypatch):
    """Run the real dispatcher and client against a recorded accounts-service adapter."""
    import io
    from types import SimpleNamespace

    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
    from dreamference.config.ports import ACCOUNTS_PORT
    from dreamference.node import node_pairing_admin
    from dreamference.node.node_identity import NodeIdentity
    from dreamference.node.node_settings import LOOPBACK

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

    class RecordingConnection:
        def __init__(self, host, port, *, timeout):
            assert (host, port) == (LOOPBACK, ACCOUNTS_PORT)
            assert timeout > 0

        def request(self, method, path, body=None, headers=None):
            payload = json.loads(body) if body is not None else None
            if path == "/oauth/token":
                payload.pop("refresh_token", None)
            calls.append((method, path, payload))
            headers = {key.lower(): value for key, value in (headers or {}).items()}
            status, _, answer = service.handle(method, path, headers, (body or "").encode())
            self.response = SimpleNamespace(
                status=status, read=io.BytesIO(json.dumps(answer).encode()).read
            )

        def getresponse(self):
            return self.response

        def close(self):
            pass

    monkeypatch.setattr(node_pairing_admin, "HTTPConnection", RecordingConnection)

    def use_session(authorization, refresh=None):
        token = authorization.removeprefix("Bearer ")
        tokens = {"access_token": token}
        if refresh is not None:
            tokens["refresh_token"] = refresh
        entry = {"tokens": tokens}
        other_primary = "00000000-0000-4000-8000-000000000001"
        (home / "auth.json").write_text(
            json.dumps(
                {
                    "version": 2,
                    "active": other_primary,
                    "entries": {
                        primary: entry,
                        other_primary: {"tokens": {"access_token": "fixture.other.session"}},
                    },
                }
            ),
            encoding="utf-8",
        )

    def run(*args):
        with pytest.raises(SystemExit) as result:
            DreamferenceCLIController.run_cli(["node", "approve", *args], log_startup=False)
        return result.value.code

    return use_session, run, calls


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
    from dreamference.node.node_identity import NodeIdentity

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
    primary = NodeIdentity.read()
    updated = saved["entries"][primary]["tokens"]
    if updated["refresh_token"] == current["refresh_token"]:
        pytest.fail("Pairing listing did not save the refresh successor")
    grant["refresh_token"] = updated["refresh_token"]
    status, _ = _request(service, "/oauth/token", grant)
    assert status == 200
    saved["entries"][primary] = original_auth["entries"][primary]
    if saved != original_auth:
        pytest.fail("Pairing approval changed unrelated account data")
    assert sum("event=node_pairing_approved " in line for line in audit) == 1


def test_primary_cli_does_not_refresh_while_auth_is_locked(service, pairing_cli, tmp_path):
    use_session, run, calls = pairing_cli
    use_session(*_expired_session(service, "cli-admin", admin=True))
    lock = tmp_path / "ragon-home" / "auth.json.lock"
    lock.touch()

    assert run() == 1
    assert lock.is_file()
    assert calls == [("GET", PAIRING_REQUESTS_PATH, None)]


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
