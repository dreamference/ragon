"""Unit tests for dreamference.accounts.accounts_enterprise_assignment."""

from collections.abc import Mapping
from typing import Any
from unittest.mock import MagicMock

import pytest

from dreamference.accounts.accounts_enterprise_assignment import (
    MAX_TEXT,
    MISSING,
    OFF,
    PRESENT,
    STATE_CLAIM,
    STATE_VALUE,
    EnterpriseAssignment,
)
from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_provider import EnterpriseProvider
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore


def _make_assignment() -> tuple[EnterpriseAssignment, dict[str, str], MagicMock]:
    """Build an EnterpriseAssignment backed by an in-memory mocked store."""
    data: dict[str, str] = {}
    store = MagicMock(spec=AccountsEnterpriseStore)
    store.state.side_effect = lambda key: data.get(key, "")
    store.set_state.side_effect = data.__setitem__
    return EnterpriseAssignment(store), data, store


def test_setting_configure_and_clear() -> None:
    assignment, data, _ = _make_assignment()
    assert assignment.setting() is None
    assignment.configure("access.node-a.roles", "assigned")
    assert data == {STATE_CLAIM: "access.node-a.roles", STATE_VALUE: "assigned"}
    assert assignment.setting() == ("access.node-a.roles", "assigned")
    max_name, max_val = "c" * MAX_TEXT, f" {'v' * MAX_TEXT} "
    assignment.configure(max_name, max_val)
    assert assignment.setting() == (max_name, max_val)
    assignment.clear()
    assert data == {STATE_CLAIM: "", STATE_VALUE: ""}
    assert assignment.setting() is None
    data[STATE_VALUE] = "orphan"
    assert assignment.setting() is None


@pytest.mark.parametrize(
    ("name", "value"),
    [
        ("", "assigned"),
        ("c" * (MAX_TEXT + 1), "assigned"),
        ("realm roles", "assigned"),
        ("roles\t", "assigned"),
        ("\nroles", "assigned"),
        ("roles", ""),
        ("roles", "   \t\n"),
        ("roles", "v" * (MAX_TEXT + 1)),
    ],
)
def test_configure_rejects_invalid_claim_or_value(name: str, value: str) -> None:
    assignment, _, store = _make_assignment()
    with pytest.raises(EnterpriseError) as exc:
        assignment.configure(name, value)
    assert exc.value.code == "bad-claim"
    store.set_state.assert_not_called()


@pytest.mark.parametrize(
    ("claims", "name", "val", "ok"),
    [
        ({"role": "assigned"}, "role", "assigned", True),
        ({"role": "other"}, "role", "assigned", False),
        ({"roles": ["reader", "assigned"]}, "roles", "assigned", True),
        ({"roles": ["reader"]}, "roles", "assigned", False),
        ({"access": {"node-a": {"roles": ["assigned"]}}}, "access.node-a.roles", "assigned", True),
        ({"access": {"node-a": {"tier": "pro"}}}, "access.node-a.tier", "pro", True),
        ({}, "role", "assigned", False),
        ({"access": {}}, "access.node-a.roles", "assigned", False),
        ({"access": "not-a-map"}, "access.roles", "assigned", False),
        ({"access": ["assigned"]}, "access.0", "assigned", False),
        ({"role": 1}, "role", "1", False),
        ({"role": True}, "role", "True", False),
        ({"role": None}, "role", "None", False),
        ({"role": ("assigned",)}, "role", "assigned", False),
        ({"role": {"assigned": True}}, "role", "assigned", False),
    ],
)
def test_carries(claims: Mapping[str, Any], name: str, val: str, ok: bool) -> None:
    assert EnterpriseAssignment.carries(claims, name, val) is ok


def test_judge_claims_and_judge_short_circuit() -> None:
    cls = EnterpriseAssignment
    assert cls.judge_claims(None, {}) == OFF
    assert cls.judge_claims(("roles", "ok"), {"roles": ["ok"]}) == PRESENT
    assert cls.judge_claims(("roles", "ok"), {"roles": ["no"]}) == MISSING
    provider = MagicMock(spec=EnterpriseProvider)
    cfg = {"issuer": "https://idp.example.invalid", "node": "node-a"}
    assert cls.judge(None, provider, cfg, {}, None, 10.0) == OFF
    assert cls.judge(("role", "ok"), provider, cfg, {"role": "ok"}, "", 10.0) == PRESENT
    provider.userinfo_claims.assert_not_called()


@pytest.mark.parametrize("bad_access", [None, "", 123, ["token"]])
def test_judge_missing_without_access_token_raises(bad_access: object) -> None:
    provider = MagicMock(spec=EnterpriseProvider)
    cfg = {"issuer": "https://idp.example.invalid"}
    with pytest.raises(EnterpriseError) as exc:
        EnterpriseAssignment.judge(("role", "ok"), provider, cfg, {"sub": "s1"}, bad_access, 9.5)
    assert exc.value.code == "no-access-token"
    provider.userinfo_claims.assert_not_called()


def test_judge_userinfo_fallback_and_error_propagation() -> None:
    cls = EnterpriseAssignment
    provider = MagicMock(spec=EnterpriseProvider)
    cfg = {"issuer": "https://idp.example.invalid", "node": "node-a"}
    provider.userinfo_claims.return_value = {"access": {"node-a": ["ok"]}}
    assert cls.judge(("access.node-a", "ok"), provider, cfg, {"sub": "u1"}, "t1", 12.0) == PRESENT
    provider.userinfo_claims.assert_called_once_with(cfg, "t1", 12.0, "u1")
    provider.userinfo_claims.reset_mock()
    provider.userinfo_claims.return_value = {"other": "val"}
    assert cls.judge(("role", "ok"), provider, cfg, {}, "t2", 15.0) == MISSING
    provider.userinfo_claims.assert_called_once_with(cfg, "t2", 15.0, None)
    provider.userinfo_claims.side_effect = EnterpriseError("userinfo-sub", "Subject mismatch.")
    with pytest.raises(EnterpriseError) as exc:
        cls.judge(("role", "ok"), provider, cfg, {"sub": "u1"}, "t3", 20.0)
    assert exc.value.code == "userinfo-sub"
