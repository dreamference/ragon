"""Unit tests for `ragon-admin node sso assignment` (`AccountsEnterpriseAssignmentAdmin`)."""

import argparse
import io
import secrets
import sys

import pytest

from dreamference.accounts.accounts_enterprise_assignment import MAX_TEXT, EnterpriseAssignment
from dreamference.accounts.accounts_enterprise_assignment_admin import (
    COMMANDS,
    AccountsEnterpriseAssignmentAdmin,
)
from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_store import AccountsStore

ADMIN_PASS = "pw-" + secrets.token_urlsafe(18)


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="sso")
    AccountsEnterpriseAssignmentAdmin.add_parser(parser.add_subparsers(dest="sso_command"))
    return parser


class Harness:
    def __init__(self, tmp_path, monkeypatch, capsys) -> None:
        self.parser = build_parser()
        self.monkeypatch = monkeypatch
        self.capsys = capsys
        self.audits: list[str] = []
        accounts = AccountsStore(
            tmp_path / "accounts.db", primary_name="node-1", audit_sink=self.audits.append
        )
        accounts.create_user("acct-1", ADMIN_PASS)
        accounts.create_user("acct-2", ADMIN_PASS)
        self.audits.clear()
        self.state = AccountsEnterpriseStore(accounts)

    def run(self, argv: list[str], typed: str = ADMIN_PASS) -> tuple[int, str]:
        self.monkeypatch.setattr(sys, "stdin", io.StringIO(typed + "\n"))
        args = self.parser.parse_args(argv)
        rc = AccountsEnterpriseAssignmentAdmin.do_assignment(args, self.state)
        return rc, self.capsys.readouterr().out

    def assignment_audits(self) -> list[str]:
        return [line for line in self.audits if "event=oidc-assignment" in line]


def test_parser_subcommands_and_required_admin():
    assert COMMANDS == ("assignment",)
    parser = build_parser()
    assert parser.parse_args(["assignment"]).assignment_command is None
    parsed = parser.parse_args(
        ["assignment", "set", "roles.groups", "group-a", "--admin", "acct-1"]
    )
    assert (parsed.assignment_command, parsed.claim, parsed.value, parsed.admin) == (
        "set",
        "roles.groups",
        "group-a",
        "acct-1",
    )
    for argv in (["assignment", "set", "roles", "group-a"], ["assignment", "off"]):
        with pytest.raises(SystemExit):
            parser.parse_args(argv)


def test_status_set_and_off_lifecycle(tmp_path, monkeypatch, capsys):
    env = Harness(tmp_path, monkeypatch, capsys)
    assert env.run(["assignment", "status"]) == (0, "assignment claim: off\n")
    assert env.audits == []

    rc, out = env.run(["assignment", "set", "roles.groups", "group-a", "--admin", "acct-1"])
    assert rc == 0 and "refused and re-checked as no" in out
    assert EnterpriseAssignment(env.state).setting() == ("roles.groups", "group-a")
    assert env.assignment_audits() == [
        "user=- event=oidc-assignment client=admin:acct-1 result=set"
    ]

    for argv in (["assignment"], ["assignment", "status"]):
        assert env.run(argv) == (0, "assignment claim: roles.groups must carry group-a\n")

    assert env.run(["assignment", "off", "--admin", "acct-1"]) == (0, "✅ No claim is required.\n")
    assert EnterpriseAssignment(env.state).setting() is None
    assert env.assignment_audits() == [
        "user=- event=oidc-assignment client=admin:acct-1 result=set",
        "user=- event=oidc-assignment client=admin:acct-1 result=off",
    ]


def test_second_step_rejects_bad_credentials_and_non_admin(tmp_path, monkeypatch, capsys):
    env = Harness(tmp_path, monkeypatch, capsys)
    with pytest.raises(EnterpriseError) as wrong_pw:
        env.run(
            ["assignment", "set", "roles", "group-a", "--admin", "acct-1"], typed="wrong-secret"
        )
    assert wrong_pw.value.code == "wrong-password"

    with pytest.raises(EnterpriseError) as not_admin:
        env.run(["assignment", "off", "--admin", "acct-2"])
    assert not_admin.value.code == "not-admin"

    with pytest.raises(AccountsError):
        env.run(["assignment", "off", "--admin", "acct-9"])

    assert EnterpriseAssignment(env.state).setting() is None
    assert env.assignment_audits() == []


@pytest.mark.parametrize(
    ("claim", "value"),
    [
        ("", "group-a"),
        ("roles group", "group-a"),
        ("roles", "   "),
        ("c" * (MAX_TEXT + 1), "group-a"),
        ("roles", "v" * (MAX_TEXT + 1)),
    ],
)
def test_set_rejects_invalid_claim_or_value(tmp_path, monkeypatch, capsys, claim, value):
    env = Harness(tmp_path, monkeypatch, capsys)
    with pytest.raises(EnterpriseError) as exc:
        env.run(["assignment", "set", claim, value, "--admin", "acct-1"])
    assert exc.value.code == "bad-claim"
    assert EnterpriseAssignment(env.state).setting() is None
    assert env.assignment_audits() == []
