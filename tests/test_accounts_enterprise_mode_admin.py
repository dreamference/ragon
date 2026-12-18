"""Unit tests for `dreamference.accounts.accounts_enterprise_mode_admin`."""

import argparse
import io
from typing import Any
from unittest.mock import MagicMock

import pytest

import dreamference.accounts.accounts_enterprise_mode_admin as mode_admin_mod
from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_mode_admin import (
    COMMANDS,
    LIST_LINES,
    AccountsEnterpriseModeAdmin,
)
from dreamference.accounts.accounts_enterprise_store import MODES


def _preview_doc(**overrides: Any) -> dict[str, Any]:
    doc: dict[str, Any] = {k: [] for k, _ in LIST_LINES}
    base = {
        "mode": "optional",
        "revision": 2,
        "localOnlyLive": [],
        "emptyPassword": None,
        "companyOnly": ["u1@example.invalid", "u2@example.invalid"],
        "admins": [],
        "members": [{"name": "node-a", "release": "0.9.11", "canEnforce": True}],
        "anonymous": [],
        "blockers": [],
    }
    return {**doc, **base, **overrides}


def test_constants_and_add_parser() -> None:
    assert COMMANDS == ("mode", "preview")
    keys = ("emptyPassword", "belowPolicy", "noPassword", "companyOnly", "uncheckedLinks")
    assert tuple(k for k, _ in LIST_LINES) == keys
    parser = argparse.ArgumentParser(prog="sso")
    AccountsEnterpriseModeAdmin.add_parser(parser.add_subparsers(dest="cmd", required=True))
    for choice in MODES:
        ns = parser.parse_args(["mode", choice, "--admin", "admin@example.invalid"])
        assert (ns.cmd, ns.mode, ns.acknowledge) == ("mode", choice, False)
    ack = parser.parse_args(["mode", "off", "--admin", "admin@example.invalid", "--acknowledge"])
    assert ack.acknowledge is True
    assert parser.parse_args(["preview"]).json is False
    assert parser.parse_args(["preview", "--json"]).json is True
    for bad in (["mode", "invalid", "--admin", "a@example.invalid"], ["mode", "off"]):
        with pytest.raises(SystemExit):
            parser.parse_args(bad)


def test_say_writes_newline_and_flushes(monkeypatch: pytest.MonkeyPatch) -> None:
    stream = MagicMock()
    monkeypatch.setattr(mode_admin_mod.sys, "stdout", stream)
    AccountsEnterpriseModeAdmin.say("policy check")
    stream.write.assert_called_once_with("policy check\n")
    stream.flush.assert_called_once_with()


def test_do_mode_branches_and_error_propagation(monkeypatch: pytest.MonkeyPatch) -> None:
    state, changer = MagicMock(), MagicMock()
    second_step = MagicMock(return_value={"username": "admin-1"})
    monkeypatch.setattr(mode_admin_mod.AccountsEnterpriseLinkAdmin, "second_step", second_step)
    change_cls = MagicMock(return_value=changer)
    monkeypatch.setattr(mode_admin_mod, "AccountsEnterpriseModeChange", change_cls)
    l_already = "✅ Company sign-in is already optional."
    l_req = "✅ Company sign-in is required (policy revision 3)."
    l_off = "✅ Company sign-in is off (policy revision 4)."
    l_cancel = "💡 2 company sign-in(s) under way were cancelled."
    cases = [
        (0, False, "optional", 2, 1, False, [l_already]),
        (False, True, "required", 3, 0, False, [l_req]),
        (True, True, "off", 4, 2, True, [l_off, l_cancel]),
    ]
    for ack_in, chg, mode, rev, canc, ack_out, expected in cases:
        buf = io.StringIO()
        monkeypatch.setattr(mode_admin_mod.sys, "stdout", buf)
        changer.change.reset_mock()
        done = {"changed": chg, "mode": mode, "revision": rev, "cancelled": canc}
        changer.change.return_value = done
        ns = argparse.Namespace(mode=mode, admin="a@example.invalid", acknowledge=ack_in)
        assert AccountsEnterpriseModeAdmin.do_mode(ns, state) == 0
        changer.change.assert_called_once_with(mode, {"username": "admin-1"}, ack_out, "cli")
        assert buf.getvalue().splitlines() == expected
    second_step.side_effect = EnterpriseError("second_step", "second step failed")
    with pytest.raises(EnterpriseError, match="second step failed"):
        ns = argparse.Namespace(mode="off", admin="a@example.invalid", acknowledge=1)
        AccountsEnterpriseModeAdmin.do_mode(ns, state)


def test_do_preview_and_show_edge_cases(monkeypatch: pytest.MonkeyPatch) -> None:
    state, preview = MagicMock(), MagicMock()
    blocked = _preview_doc(
        localOnlyLive=[{"username": "local-1", "sessions": 2, "keys": 1}],
        admins=[{"username": "admin-1", "policy": "ok"}, {"username": "admin-2", "policy": "low"}],
        members=[{"name": "node-b", "release": None, "canEnforce": False}],
        anonymous=[{"node": "node-a", "requests": 5}],
        blockers=[{"text": "node-b cannot enforce"}, {"text": "idp.example.invalid down"}],
    )
    jdoc = {"z": 1, "host": "idp.example.invalid", "a": "node-a"}
    preview.preview.side_effect = [jdoc, _preview_doc(), blocked]
    preview_cls = MagicMock(return_value=preview)
    monkeypatch.setattr(mode_admin_mod, "AccountsEnterprisePreview", preview_cls)
    outputs: list[str] = []
    for as_json in (True, False, False):
        buf = io.StringIO()
        monkeypatch.setattr(mode_admin_mod.sys, "stdout", buf)
        assert AccountsEnterpriseModeAdmin.do_preview(argparse.Namespace(json=as_json), state) == 0
        outputs.append(buf.getvalue())
    assert outputs[0] == '{"a": "node-a", "host": "idp.example.invalid", "z": 1}\n'
    ready_lines, blocked_lines = outputs[1].splitlines(), outputs[2].splitlines()
    assert f"{LIST_LINES[0][1]}: unknown (no password-policy verdicts yet)" in ready_lines
    assert f"{LIST_LINES[1][1]}: none" in ready_lines
    assert f"{LIST_LINES[3][1]}: u1@example.invalid, u2@example.invalid" in ready_lines
    assert "Local admins: " in ready_lines
    assert "  member node-a: 0.9.11, can enforce" in ready_lines
    assert ready_lines[-1] == "✅ Required can be switched on."
    assert "  local-1\t2 sessions\t1 keys" in blocked_lines
    assert "Local admins: admin-1 (ok), admin-2 (low)" in blocked_lines
    assert "  member node-b: release unknown, CANNOT enforce" in blocked_lines
    assert "  node-a served 5 requests without a credential" in blocked_lines
    assert blocked_lines[-2:] == ["❌ node-b cannot enforce", "❌ idp.example.invalid down"]
    assert "✅ Required can be switched on." not in blocked_lines
