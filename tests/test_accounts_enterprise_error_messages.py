"""The `node sso` refusals say what happened and what to do next, with exit status 1."""

import argparse
import io
import sys

import pytest

from dreamference.accounts.accounts_enterprise_admin import AccountsEnterpriseAdmin
from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_link_admin import AccountsEnterpriseLinkAdmin
from dreamference.accounts.accounts_enterprise_recheck_admin import (
    AccountsEnterpriseRecheckAdmin,
)
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore
from dreamference.accounts.accounts_store import AccountsStore

PASSWORD = "correct horse battery"


@pytest.fixture
def state(tmp_path):
    accounts = AccountsStore(tmp_path / "accounts.db", primary_name="node-1")
    accounts.create_user("acct-1", PASSWORD)
    accounts.create_user("acct-2", PASSWORD)
    return AccountsEnterpriseStore(accounts)


def refusal(call) -> str:
    with pytest.raises(EnterpriseError) as caught:
        call()
    return str(caught.value)


def test_set_without_a_change_names_the_flags():
    text = refusal(lambda: AccountsEnterpriseAdmin.staged_changes(None, None, None, None))
    assert "--issuer" in text and "--client-id" in text and "--web-origin" in text


def test_a_web_origin_with_a_path_says_what_is_allowed():
    text = refusal(
        lambda: AccountsEnterpriseAdmin.staged_changes(None, None, None, "https://a.example/x")
    )
    assert "scheme and host" in text and "Repeat" in text


def test_an_unreadable_secret_file_names_the_file(tmp_path):
    missing = tmp_path / "no-such-secret"
    text = refusal(lambda: AccountsEnterpriseAdmin.read_secret(missing))
    assert str(missing) in text and "pipe" in text


def test_a_bad_secret_states_the_limit_and_the_remedy():
    text = refusal(lambda: AccountsEnterpriseAdmin.checked_secret(""))
    assert "non-empty line" in text and "--file" in text


def test_ca_needs_exactly_one_of_file_and_clear():
    args = argparse.Namespace(file=None, clear=False)
    text = refusal(lambda: AccountsEnterpriseAdmin.do_ca(args, None))
    assert "sso ca <file>" in text and "--clear" in text and "--file" not in text


def test_a_non_pem_ca_names_the_file_and_the_way_out(tmp_path):
    bad = tmp_path / "ca.pem"
    bad.write_text("not a certificate")
    args = argparse.Namespace(file=bad, clear=False)
    text = refusal(lambda: AccountsEnterpriseAdmin.do_ca(args, None))
    assert str(bad) in text and "BEGIN CERTIFICATE" in text and "--clear" in text


def test_endpoints_without_an_issuer_gives_the_command(state):
    text = refusal(lambda: AccountsEnterpriseAdmin.do_endpoints(argparse.Namespace(), state))
    assert "sso set --issuer" in text


def test_an_incomplete_test_points_at_the_steps(state):
    text = refusal(lambda: AccountsEnterpriseAdmin.test_link(state))
    assert "sso show" in text and "sso approve" in text


def test_the_second_step_refusals_say_what_to_do(state, monkeypatch):
    monkeypatch.setattr(sys, "stdin", io.StringIO("wrong\n"))
    assert "type the password" in refusal(
        lambda: AccountsEnterpriseLinkAdmin.second_step(state, "acct-1")
    )
    monkeypatch.setattr(sys, "stdin", io.StringIO(PASSWORD + "\n"))
    text = refusal(lambda: AccountsEnterpriseLinkAdmin.second_step(state, "acct-2"))
    assert "not an admin account" in text and "--admin" in text
    state.accounts.create_user("acct-3", PASSWORD)
    state.accounts.set_role("acct-3", "admin")
    state.accounts.db.execute(
        "UPDATE people SET password_hash = ? WHERE username = ?", ("!", "acct-3")
    )
    monkeypatch.setattr(sys, "stdin", io.StringIO("\n"))
    no_pw = refusal(lambda: AccountsEnterpriseLinkAdmin.second_step(state, "acct-3"))
    assert "ragon-admin node user reset acct-3" in no_pw


def test_clear_deny_and_recheck_now_point_at_the_listing(state, monkeypatch):
    monkeypatch.setattr(sys, "stdin", io.StringIO(PASSWORD + "\n"))
    args = argparse.Namespace(name="ghost", admin="acct-1")
    assert "sso denied" in refusal(lambda: AccountsEnterpriseLinkAdmin.do_clear_deny(args, state))
    both = argparse.Namespace(name=None, all=False)
    text = refusal(lambda: AccountsEnterpriseRecheckAdmin.do_now(both, state, None))
    assert "--all" in text and "recheck now alice" in text
    alone = argparse.Namespace(name="acct-1", all=False)
    assert "sso links" in refusal(
        lambda: AccountsEnterpriseRecheckAdmin.do_now(alone, state, _Recheck())
    )


class _Recheck:
    def ask_now(self, user_id):  # pragma: no cover - never reached
        raise AssertionError(user_id)


def test_run_prints_the_refusal_and_exits_one(state, capsys):
    parser = argparse.ArgumentParser()
    node = parser.add_subparsers(dest="c").add_parser("node").add_subparsers(dest="n")
    AccountsEnterpriseAdmin.add_parser(node)
    args = parser.parse_args(["node", "sso", "set"])
    assert AccountsEnterpriseAdmin.run(args, state.accounts) == 1
    assert "--issuer" in capsys.readouterr().out
