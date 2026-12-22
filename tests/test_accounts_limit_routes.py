"""Unit tests for `dreamference.accounts.accounts_limit_routes`."""

import json
from types import SimpleNamespace
from unittest.mock import MagicMock

import pytest

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_limit_routes import (
    GET,
    LOCKS_PATH,
    NOT_VALID,
    RATE_LIMITED_STATUS,
    AccountsLimitRoutes,
)
from dreamference.accounts.accounts_limiter import PAIRING
from dreamference.accounts.accounts_store import ROLE_ADMIN
from dreamference.node.node_pairing import NodePairing


def _make_routes() -> tuple[AccountsLimitRoutes, SimpleNamespace]:
    def err(status: int, code: str, msg: str) -> tuple[int, dict[str, str], dict]:
        hdrs = {"WWW-Authenticate": "Bearer"} if status == 401 else {}
        return status, hdrs, {"error": {"code": code, "message": msg}}

    oauth = SimpleNamespace(
        store=MagicMock(),
        limiter=MagicMock(),
        shared_throttle=False,
        bindings=MagicMock(),
        caller=MagicMock(return_value=None),
        parse_body=MagicMock(side_effect=lambda _h, body: json.loads(body) if body else None),
        api_error=MagicMock(side_effect=err),
        unauthorized=MagicMock(side_effect=lambda: err(401, "invalid_api_key", "Denied.")),
    )
    oauth.store.service_name.side_effect = lambda node: f"node:{node}"
    return AccountsLimitRoutes(oauth), oauth


def test_constants_after_and_too_many() -> None:
    assert (LOCKS_PATH, RATE_LIMITED_STATUS, GET) == ("/internal/admin/locks", 429, "GET")
    assert NOT_VALID == "That pairing code is not valid."
    base = {"X-Node": "node-a"}
    assert AccountsLimitRoutes.after((400, base, {"ok": False}), 15) == (
        400,
        {"X-Node": "node-a", "Retry-After": "15"},
        {"ok": False},
    )
    assert base == {"X-Node": "node-a"}
    routes, _ = _make_routes()
    status, headers, body = routes.too_many(25)
    assert (status, headers) == (429, {"Retry-After": "25"})
    assert body == {"error": {"code": "rate_limited", "message": "Too many requests."}}


def test_member_key_requires_service_of_paired_node(monkeypatch: pytest.MonkeyPatch) -> None:
    routes, oauth = _make_routes()
    monkeypatch.setattr(NodePairing, "paired", lambda: [{"node": "node-a"}, {}])
    for val in (None, {"username": "node:node-a", "service": False}):
        oauth.store.verify_key.return_value = val
        assert not routes.member_key("rk-bad")
    oauth.store.verify_key.return_value = {"username": "node:node-b", "service": True}
    assert not routes.member_key("rk-unpaired")
    oauth.store.verify_key.return_value = {"username": "node:node-a", "service": True}
    assert routes.member_key("rk-paired")


def test_sign_in_respects_wait_and_records_outcome() -> None:
    routes, oauth = _make_routes()
    oauth.limiter.password_wait.return_value = 18
    assert routes.sign_in("example.invalid", "acct-a", "pw") == (None, 18)
    oauth.store.verify_password.assert_not_called()
    oauth.limiter.password_wait.return_value = 0
    oauth.store.verify_password.return_value = None
    oauth.store.loopback_source.return_value = False
    assert routes.sign_in("example.invalid", "acct-a", "bad") == (None, 0)
    oauth.store.verify_password.assert_called_once_with(
        "acct-a", "bad", client="ragon", may_set=False
    )
    oauth.limiter.password_failed.assert_called_once_with("example.invalid", "acct-a")
    oauth.limiter.password_succeeded.assert_not_called()
    oauth.store.verify_password.return_value = {"username": "acct-a"}
    assert routes.sign_in("example.invalid", "acct-a", "good") == ({"username": "acct-a"}, 0)
    oauth.limiter.password_succeeded.assert_called_once_with("acct-a")


def test_signup_and_redeem_under_limits() -> None:
    routes, oauth = _make_routes()
    src = "example.invalid"
    oauth.limiter.signup_wait.return_value = 0
    assert routes.signup(src) is None
    oauth.limiter.signup_wait.return_value = 40
    res = routes.signup(src)
    assert res is not None and res[:2] == (429, {"Retry-After": "40"})
    oauth.limiter.code_wait.return_value = 9
    wait_res = routes.redeem(src, "c1", "device", "acct-a")
    assert wait_res[:2] == (400, {"Retry-After": "9"})
    assert wait_res[2]["error"]["message"] == NOT_VALID
    oauth.limiter.code_wait.assert_called_with(src, PAIRING)
    oauth.bindings.redeem.assert_not_called()
    oauth.limiter.code_wait.return_value = 0
    oauth.bindings.redeem.side_effect = AccountsError("Code expired.")
    assert routes.redeem(src, "c1", "device", "acct-a")[0] == 400
    oauth.limiter.code_failed.assert_called_once_with(src, PAIRING)
    oauth.bindings.redeem.side_effect = None
    oauth.bindings.redeem.return_value = {"node": "node-a"}
    assert routes.redeem(src, "c2", "device", "acct-a") == (200, {}, {"node": "node-a"})


@pytest.mark.parametrize("payload", [b"", b"{}", b'{"username": ""}', b'{"username": 7}'])
def test_locks_guards_and_admin_actions(payload: bytes) -> None:
    routes, oauth = _make_routes()
    assert routes.locks({":method": GET}, b"")[0] == 401
    oauth.caller.assert_called_once_with({":method": GET}, allow_admin_key=True)
    for bad_user in (
        {"username": "node:node-a", "service": True, "role": ROLE_ADMIN},
        {"username": "acct-a", "service": False, "role": "member"},
    ):
        oauth.caller.return_value = (bad_user, 1)
        assert routes.locks({":method": GET}, b"")[0] == 403
    oauth.caller.return_value = ({"username": "admin-a", "service": False, "role": ROLE_ADMIN}, 1)
    oauth.limiter.locks.return_value = [{"username": "acct-a"}]
    assert routes.locks({":method": GET}, b"") == (200, {}, {"locks": [{"username": "acct-a"}]})
    assert routes.locks({":method": "POST"}, payload)[0] == 400
    oauth.limiter.unlock.assert_not_called()
    ok = routes.locks({":method": "POST"}, b'{"username": "acct-a"}')
    assert ok == (200, {}, {"unlocked": True})
    oauth.limiter.unlock.assert_called_once_with("acct-a")
    oauth.store.audit.assert_called_once_with("unlock", "acct-a", "admin-api", "ok")
