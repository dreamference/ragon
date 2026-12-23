"""Company sign-in modes Off, Optional and Required (specs/DREAMFERENCE_ENTERPRISE_AUTH.md §5, §9).

One test per refused and per kept cell of the entry point x mode x account kind table, the mode
changes (second step, acknowledgement, cancellation, revision, journal), the activation preview
and the Admin API actions. Passwords are made per run; the provider is lane 1's in-process fake.
"""

import argparse
import hashlib
import io
import json
import secrets
import time
import urllib.parse

import pytest
from test_accounts_enterprise import Node, parse
from test_accounts_enterprise_clients import APPROVE, as_json
from test_accounts_enterprise_links import PASSWORD, Primary
from test_accounts_store import empty_password_account

from dreamference.accounts import AccountsAdmin
from dreamference.accounts.accounts_enterprise_admin import AccountsEnterpriseAdmin
from dreamference.accounts.accounts_enterprise_enforcement import (
    USE_COMPANY,
    USE_COMPANY_TO_APPROVE,
    AccountsEnterpriseEnforcement,
)
from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_home import HOME_START_PATH, HOME_TAKE_PATH
from dreamference.accounts.accounts_enterprise_mode_change import AccountsEnterpriseModeChange
from dreamference.accounts.accounts_enterprise_preview import AccountsEnterprisePreview
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_password_policy import AccountsPasswordPolicy
from dreamference.accounts.accounts_step_up import OK, AccountsStepUp
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.accounts.invites import AccountsInvites
from dreamference.admin.enterprise import AdminEnterprise
from dreamference.admin.runner import AdminRunner

USER_PW = "user-" + secrets.token_urlsafe(12)
CODEX_CLIENT = "app_EMoamEEZ73f0CkXaXp7hrann"
FORGE_NODE = "abcdef01-2345-4678-9abc-def012345678"
FORGE_SECRET = "forge-" + secrets.token_urlsafe(12)


@pytest.fixture
def p(tmp_path, monkeypatch):
    """A primary in Optional with a tested revision, the admin `root` and the local user `ann`."""
    monkeypatch.setattr(AccountsEnterprisePreview, "paired_members", classmethod(lambda cls: []))
    primary = Primary(tmp_path / "accounts.db")
    primary.store.create_user("ann", USER_PW)
    return primary


def required(p) -> None:
    p.state.set_state("mode", "required")


def grant(p, name, password, **extra) -> tuple[int, dict]:
    fields = {
        "grant_type": "password",
        "username": name,
        "password": password,
        "client_id": "ragon",
    }
    status, _headers, answer = p.oauth.token(
        {"content-type": "application/json"}, json.dumps(fields | extra).encode()
    )
    return status, answer


def refused_lines(p, point) -> list[str]:
    return [
        line for line in p.audit if "event=oidc-required" in line and f"refused-{point}" in line
    ]


def ready(p) -> AccountsEnterprisePreview:
    """A preview whose every activation condition holds (members and verdicts injected)."""
    verdicts = {str(p.admin["user_id"]): "ok"}
    return AccountsEnterprisePreview(p.state, members=list, verdicts=lambda: verdicts)


def exists(p, name) -> bool:
    return any(user["username"] == name for user in p.store.list_users())


def linked_with_password(p, name) -> dict:
    """A local user who also has a link (inserted as lane 2a stores it)."""
    user = p.store.create_user(name, USER_PW)
    p.store.db.execute(
        "INSERT INTO enterprise_links (iss, sub, user_id, client_id, revision, created,"
        " deny_digest) VALUES ('https://idp.test', ?, ?, 'c', 1, 0, ?)",
        (f"sub-{name}", user["user_id"], f"digest-{name}"),
    )
    p.store.db.commit()
    return user


# ----- the password grant ----------------------------------------------------------------------


def test_install_and_upgrade_start_in_off_at_revision_zero(tmp_path):
    node = Node(tmp_path / "accounts.db")
    assert node.state.mode() == "off"
    assert AccountsEnterpriseEnforcement.revision(node.store) == 0


@pytest.mark.parametrize("mode", ["off", "optional"])
def test_off_and_optional_keep_the_password_grant_of_every_kind(p, mode):
    linked_with_password(p, "lee")
    p.state.set_state("mode", mode)
    for name, password in (("root", PASSWORD), ("ann", USER_PW), ("lee", USER_PW)):
        assert grant(p, name, password)[0] == 200, name
    assert not refused_lines(p, "password")


def test_required_refuses_the_password_grant_of_a_local_user(p):
    required(p)
    status, answer = grant(p, "ann", USER_PW)
    assert (status, answer["error"], answer["error_description"]) == (
        400,
        "invalid_grant",
        USE_COMPANY,
    )
    assert refused_lines(p, "password")[0].startswith("user=ann ")


def test_required_refuses_the_password_grant_of_a_linked_user(p):
    linked_with_password(p, "lee")
    required(p)
    status, answer = grant(p, "lee", USER_PW)
    assert (status, answer["error_description"]) == (400, USE_COMPANY)


def test_required_keeps_the_password_grant_of_a_local_admin(p):
    required(p)
    assert grant(p, "root", PASSWORD)[0] == 200


def test_required_says_nothing_before_the_password_is_right(p):
    required(p)
    status, answer = grant(p, "ann", "wrong-" + USER_PW)
    assert status == 400 and answer.get("error_description") != USE_COMPANY
    assert not refused_lines(p, "password")


def test_an_unknown_mode_reads_as_required(p):
    p.state.set_state("mode", "something-newer")
    assert p.state.mode() == "required"
    assert grant(p, "ann", USER_PW)[1]["error_description"] == USE_COMPANY


def test_a_company_only_person_cannot_sign_in_in_off_and_the_preview_names_them(p):
    tokens = p.first("dana")
    assert tokens["access_token"]
    p.state.set_state("mode", "off")
    assert grant(p, "dana", "")[0] == 400
    assert p.post("start", purpose="signin")[0] != 200
    assert ready(p).preview()["companyOnly"] == ["dana"]


# ----- account creation ------------------------------------------------------------------------


def test_required_refuses_making_an_account_on_the_users_route(p):
    required(p)
    status, _headers, answer = p.oauth.handle(
        "POST",
        "/ragon/v1/users",
        {"content-type": "application/json"},
        json.dumps({"username": "fay", "password": USER_PW}).encode(),
    )
    assert (status, answer["error"]["code"]) == (403, "company_sign_in_required")
    assert not exists(p, "fay")
    assert refused_lines(p, "create")


def test_required_refuses_the_create_flag_of_the_password_grant(p):
    required(p)
    status, answer = grant(p, "fay", USER_PW, create="true")
    assert (status, answer["error_description"]) == (400, USE_COMPANY)
    assert not exists(p, "fay")


def test_required_refuses_node_user_add(p, monkeypatch):
    required(p)
    monkeypatch.setattr("getpass.getpass", lambda _prompt="": USER_PW)
    parser = argparse.ArgumentParser()
    AccountsAdmin.add_parser(parser.add_subparsers(dest="node_command"))
    assert AccountsAdmin.run(parser.parse_args(["user", "add", "fay"]), p.store) == 1
    assert not exists(p, "fay")


def test_required_keeps_the_first_account_of_a_node(tmp_path):
    node = Node(tmp_path / "accounts.db")
    node.state.set_state("mode", "required")
    assert node.store.first_account_open()
    assert not AccountsEnterpriseEnforcement.creation_refused(node.store, "first", "web")


def test_optional_keeps_making_an_account(p):
    assert grant(p, "fay", USER_PW, create="true")[0] == 200


# ----- invites and resets ----------------------------------------------------------------------


def invites(p) -> AccountsInvites:
    return AccountsInvites(p.store, sender=lambda *_a: None)


def test_required_refuses_a_user_invite_and_gives_it_back(p):
    made = invites(p).issue("root", "user")
    secret = made["link"].split("=", 1)[1]
    required(p)
    with pytest.raises(AccountsError, match="Use company sign-in"):
        invites(p).redeem(secret, "gus", USER_PW)
    assert not exists(p, "gus")
    p.state.set_state("mode", "optional")
    assert invites(p).redeem(secret, "gus", USER_PW)["role"] == "user"


def test_required_keeps_an_admin_invite(p):
    made = invites(p).issue("root", "admin", step_up=True)
    required(p)
    assert invites(p).redeem(made["link"].split("=", 1)[1], "hal", USER_PW)["role"] == "admin"


def test_required_refuses_a_users_reset_and_gives_the_link_back(p):
    link = invites(p).reset("root", "ann", hand_over=True, step_up=True)["once"]
    secret = link.split("=", 1)[1]
    required(p)
    with pytest.raises(AccountsError, match="Use company sign-in"):
        invites(p).redeem_reset(secret, "fresh-" + USER_PW)
    p.state.set_state("mode", "optional")
    assert invites(p).redeem_reset(secret, "fresh-" + USER_PW) == {"username": "ann"}


def test_required_keeps_an_admins_reset(p):
    p.store.create_user("ivy", USER_PW)
    p.store.db.execute("UPDATE users SET role = 'admin' WHERE username = 'ivy'")
    p.store.db.commit()
    link = invites(p).reset("root", "ivy", hand_over=True, step_up=True)["once"]
    required(p)
    assert invites(p).redeem_reset(link.split("=", 1)[1], "new-" + USER_PW) == {"username": "ivy"}


# ----- approvals -------------------------------------------------------------------------------


def device_approve(p, tokens) -> int:
    form = urllib.parse.urlencode({"client_id": CODEX_CLIENT}).encode()
    entry = p.oauth.handle(
        "POST", "/oauth/device/code", {"content-type": "application/x-www-form-urlencoded"}, form
    )[2]
    return p.call("POST", "/oauth/device/approve", tokens, user_code=entry["user_code"])


def forge_approve(p, tokens) -> tuple[int, dict]:
    callback = "http://primary.local:3100/forge/user/oauth2/ragon/callback"
    record = {
        "node_id": FORGE_NODE,
        "secret_hash": hashlib.sha256(FORGE_SECRET.encode()).hexdigest(),
        "redirect_uris": [callback],
    }
    assert p.call("POST", "/ragon/v1/nodes/forgejo", p.session("root"), **record)[0] == 200
    return p.call(
        "POST",
        "/oauth/authorize/approve",
        tokens,
        client_id=f"forgejo-{FORGE_NODE}",
        redirect_uri=callback,
        response_type="code",
    )


def test_required_refuses_a_device_approval_from_a_password_session(p):
    tokens = grant(p, "ann", USER_PW)[1]
    required(p)
    status, answer = device_approve(p, tokens)
    assert (status, answer["error"]["message"]) == (403, USE_COMPANY_TO_APPROVE)
    assert refused_lines(p, "device")


def test_required_keeps_a_device_approval_from_a_company_session(p):
    tokens = p.first("dana")
    required(p)
    assert device_approve(p, tokens) == (200, {"approved": True})


def test_required_keeps_a_device_approval_by_an_admin(p):
    required(p)
    assert device_approve(p, p.session("root"))[0] == 200


@pytest.mark.parametrize("mode", ["off", "optional"])
def test_off_and_optional_keep_a_device_approval_from_a_password_session(p, mode):
    p.state.set_state("mode", mode)
    assert device_approve(p, grant(p, "ann", USER_PW)[1])[0] == 200


def test_required_refuses_a_forgejo_approval_from_a_password_session(p):
    tokens = grant(p, "ann", USER_PW)[1]
    required(p)
    status, answer = forge_approve(p, tokens)
    assert (status, answer["error"], answer["error_description"]) == (
        403,
        "access_denied",
        USE_COMPANY_TO_APPROVE,
    )


def test_required_keeps_a_forgejo_approval_from_a_company_session(p):
    tokens = p.first("dana")
    required(p)
    assert forge_approve(p, tokens)[0] == 200


def test_optional_keeps_a_forgejo_approval_from_a_password_session(p):
    assert forge_approve(p, grant(p, "ann", USER_PW)[1])[0] == 200


# ----- what Required never ends (ruling 6) -----------------------------------------------------


def test_switching_to_required_ends_no_session_key_or_refresh(p):
    p.first("dana")
    tokens = grant(p, "ann", USER_PW)[1]
    key = p.store.mint_key("ann")
    live = p.store.db.execute("SELECT COUNT(*) FROM tokens WHERE revoked IS NULL").fetchone()[0]
    done = AccountsEnterpriseModeChange(p.state, ready(p)).change("required", "root", False, "cli")
    assert done["changed"] and done["mode"] == "required"
    assert (
        p.store.db.execute("SELECT COUNT(*) FROM tokens WHERE revoked IS NULL").fetchone()[0]
        == live
    )
    assert p.call("GET", "/ragon/v1/users/me", tokens)[0] == 200
    assert p.store.verify_key(key) is not None
    status, refreshed = grant(
        p, "", "", grant_type="refresh_token", refresh_token=tokens["refresh_token"]
    )
    assert status == 200 and refreshed["access_token"]


def test_required_keeps_the_linking_proof_from_a_live_password_session(p):
    tokens = grant(p, "ann", USER_PW)[1]
    required(p)
    status, answer = p.start_link(tokens, USER_PW)
    assert status == 200, answer


def test_required_keeps_the_admin_second_step(p):
    required(p)
    assert AccountsStepUp(p.store).check("root", PASSWORD) == OK


def test_required_keeps_a_service_account(p):
    required(p)
    assert not AccountsEnterpriseEnforcement.password_refused(
        p.store, {"username": "svc", "role": "user", "service": 1}, "ragon"
    )


# ----- mode changes ----------------------------------------------------------------------------


def test_required_needs_every_activation_condition(p):
    with pytest.raises(EnterpriseError) as refused:
        AccountsEnterpriseModeChange(
            p.state, AccountsEnterprisePreview(p.state, members=list, verdicts=dict)
        ).change("required", "root", False, "cli")
    assert refused.value.code == "not-ready"
    assert p.state.mode() == "optional"


def test_optional_needs_a_tested_revision(tmp_path):
    node = Node(tmp_path / "accounts.db")
    node.store.create_user("root", PASSWORD)
    with pytest.raises(EnterpriseError):
        AccountsEnterpriseModeChange(node.state).change("optional", "root", False, "cli")
    assert node.state.mode() == "off"


def test_a_step_down_needs_the_acknowledgement_and_cancels_sign_ins_under_way(p):
    p.first("dana")
    change = AccountsEnterpriseModeChange(p.state, ready(p))
    change.change("required", "root", False, "cli")
    started = p.start("signin")
    p.start("test")
    tests_open = "SELECT COUNT(*) FROM enterprise_transactions WHERE ticket_hash IS NOT NULL"
    before = p.store.db.execute(tests_open).fetchone()[0]
    with pytest.raises(EnterpriseError) as refused:
        change.change("optional", "root", False, "cli")
    assert refused.value.code == "acknowledge" and p.state.mode() == "required"
    done = change.change("optional", "root", True, "cli")
    assert (done["mode"], done["previous"], done["revision"]) == ("optional", "required", 2)
    assert done["cancelled"] >= 1
    assert p.store.db.execute(tests_open).fetchone()[0] == before >= 1
    assert not p.finish(started).get("ok")
    assert any(
        "user=root event=oidc-enforcement client=cli result=mode-optional-from-required-rev-2"
        in line
        for line in p.audit
    )


def test_the_same_mode_is_no_new_revision(p):
    done = AccountsEnterpriseModeChange(p.state, ready(p)).change("optional", "root", False, "cli")
    assert not done["changed"] and AccountsEnterpriseEnforcement.revision(p.store) == 0


def test_a_refusal_names_the_policy_revision(p):
    p.first("dana")
    AccountsEnterpriseModeChange(p.state, ready(p)).change("required", "root", False, "cli")
    grant(p, "ann", USER_PW)
    assert refused_lines(p, "password-rev-1")


def test_the_cli_switch_needs_the_admins_second_step(p, monkeypatch):
    def run(*words, typed=PASSWORD):
        monkeypatch.setattr("sys.stdin", io.StringIO(typed + "\n"))
        return AccountsEnterpriseAdmin.run(parse(*words), p.store)

    assert run("mode", "off", "--admin", "root", typed="wrong") == 1
    assert run("mode", "off", "--admin", "ann", typed=USER_PW) == 1
    assert run("mode", "off", "--admin", "root") == 1  # no acknowledgement
    assert p.state.mode() == "optional"
    assert run("mode", "off", "--admin", "root", "--acknowledge") == 0
    assert p.state.mode() == "off"


def test_the_cli_preview_prints_one_document(p, capsys):
    assert AccountsEnterpriseAdmin.run(parse("preview", "--json"), p.store) == 0
    found = json.loads(capsys.readouterr().out)
    assert found["mode"] == "optional" and isinstance(found["blockers"], list)


# ----- the activation preview ------------------------------------------------------------------


def test_the_preview_names_members_anonymous_use_and_the_admins_verdicts(p):
    p.first("dana")
    linked_with_password(p, "lee")
    # An account from before company sign-in: the password policy refuses an empty one now.
    with p.store.db:
        p.store.db.execute("UPDATE enterprise_state SET value = 'off' WHERE name = 'mode'")
    empty_password_account(p.store, "emma")
    with p.store.db:
        p.store.db.execute("UPDATE enterprise_state SET value = 'optional' WHERE name = 'mode'")
    p.store.db.execute(
        "CREATE TABLE IF NOT EXISTS unauthenticated_usage (day TEXT, node_id TEXT,"
        " client_kind TEXT, source TEXT, requests INTEGER)"
    )
    today = time.strftime("%Y-%m-%d", time.gmtime())
    p.store.db.executemany(
        "INSERT INTO unauthenticated_usage VALUES (?, ?, 'curl', ?, 3)",
        [(today, "node-out", "192.0.2.9"), (today, "node-in", "127.0.0.1")],
    )
    p.store.db.commit()
    found = AccountsEnterprisePreview(
        p.state,
        members=lambda: [("old", "0.9.10"), ("new", "0.9.11-rc.1"), ("quiet", None)],
        verdicts=lambda: {str(p.admin["user_id"]): "below"},
    ).preview()
    assert [m["canEnforce"] for m in found["members"]] == [False, True, False]
    assert found["anonymous"] == [{"node": "node-out", "requests": 3}]
    assert found["admins"] == [{"username": "root", "policy": "below"}]
    assert found["emptyPassword"] == ["emma"] and found["companyOnly"] == ["dana"]
    assert found["uncheckedLinks"] == ["lee"]
    codes = [b["code"] for b in found["blockers"]]
    assert codes == ["no-admin-password", "members", "anonymous"]
    assert "old (0.9.10)" in found["blockers"][1]["text"]


def test_the_preview_cannot_vouch_for_an_admin_the_password_policy_has_not_seen(p):
    found = AccountsEnterprisePreview(p.state, members=list).preview()
    assert found["admins"] == [{"username": "root", "policy": "ok"}]
    with p.store.db:  # a password set while Off: the policy dropped its verdict
        p.store.db.execute("DELETE FROM password_checks")
    found = AccountsEnterprisePreview(p.state, members=list).preview()
    assert found["belowPolicy"] == []
    assert found["admins"] == [{"username": "root", "policy": "unchecked"}]
    assert "no-admin-password" in [b["code"] for b in found["blockers"]]
    with p.store.db:  # a store without the policy's table
        p.store.db.execute("DROP TABLE password_checks")
    found = AccountsEnterprisePreview(p.state, members=list).preview()
    assert found["belowPolicy"] is None
    assert found["admins"] == [{"username": "root", "policy": "unknown"}]


# ----- the Admin API ---------------------------------------------------------------------------


class Accounts:
    """The Accounts adapter's two seams the enterprise actions use."""

    def __init__(self, path, actor) -> None:
        self.store_path = path
        self.actor = actor

    def _verified_actor(self):
        return self.actor


def admin_api(p, actor="root") -> AdminEnterprise:
    found = None if actor is None else p.store.user_by_name(actor)
    return AdminEnterprise(Accounts(p.path, found))


def test_the_admin_api_reads_the_mode_and_the_preview(p):
    shown = admin_api(p).dispatch("node.sso.show", {})
    assert shown["ok"] and shown["fields"]["mode"] == "optional"
    assert shown["fields"]["active"]["clientId"]
    assert p.secret not in json.dumps(shown)
    previewed = admin_api(p).dispatch("node.sso.preview", {})
    assert previewed["ok"] and "blockers" in previewed["fields"]


def test_the_admin_api_refuses_on_a_secondary(p):
    for action in ("node.sso.show", "node.sso.preview", "node.sso.mode"):
        answer = admin_api(p, actor=None).dispatch(action, {"mode": "off"})
        assert answer["refused"] == "ownership"


def test_the_admin_api_switch_needs_step_up(p, monkeypatch):
    monkeypatch.setattr(AdminRunner, "current_step_up", classmethod(lambda cls: False))
    answer = admin_api(p).dispatch("node.sso.mode", {"mode": "off", "acknowledge": True})
    assert answer["refused"] == "step_up" and p.state.mode() == "optional"


def test_the_admin_api_switch_writes_a_revision(p, monkeypatch):
    monkeypatch.setattr(AdminRunner, "current_step_up", classmethod(lambda cls: True))
    refused = admin_api(p).dispatch("node.sso.mode", {"mode": "off"})
    assert not refused["ok"] and p.state.mode() == "optional"
    answer = admin_api(p).dispatch("node.sso.mode", {"mode": "off", "acknowledge": True})
    assert answer["ok"] and answer["fields"]["revision"] == 1
    assert (
        AccountsStore(p.path)
        .db.execute("SELECT value FROM enterprise_state WHERE name = 'mode'")
        .fetchone()[0]
        == "off"
    )


# ----- company sign-in itself under Required ---------------------------------------------------


def test_required_keeps_a_first_company_sign_in(p):
    required(p)
    tokens = p.first("dana")
    assert p.user_id(tokens) == p.store.user_by_name("dana")["user_id"]


def test_required_keeps_a_returning_company_sign_in_and_its_approvals(p):
    p.first("dana")
    required(p)
    started, answer = p.sign_in()
    assert answer["reason"] == "ok", answer
    status, tokens = p.post("handoff", handle=started["handle"])
    assert status == 200, tokens
    status, refreshed = grant(
        p, "", "", grant_type="refresh_token", refresh_token=tokens["refresh_token"]
    )
    assert status == 200
    assert device_approve(p, refreshed) == (200, {"approved": True})


# ----- Required through the real seams ---------------------------------------------------------


def test_the_cli_switches_to_required_once_the_password_policy_vouches_for_an_admin(p, monkeypatch):
    """The default verdict seam: the password policy's own table (row h4).

    The second step is a password sign-in, so the policy checks the acting admin's password again:
    an earlier verdict below policy is replaced by the one the step itself gives.
    """
    p.first("dana")
    AccountsPasswordPolicy(p.store).record(p.admin["user_id"], True)
    preview = AccountsEnterprisePreview(p.state, members=list).preview()
    assert preview["admins"] == [{"username": "root", "policy": "below"}]
    assert "no-admin-password" in [b["code"] for b in preview["blockers"]]
    monkeypatch.setattr("sys.stdin", io.StringIO(PASSWORD + "\n"))
    assert AccountsEnterpriseAdmin.run(parse("mode", "required", "--admin", "root"), p.store) == 0
    assert p.state.mode() == "required"
    preview = AccountsEnterprisePreview(p.state, members=list).preview()
    assert preview["admins"] == [{"username": "root", "policy": "ok"}]
    assert grant(p, "ann", USER_PW)[1]["error_description"] == USE_COMPANY


# ----- a step back and the per-account homes (row l3b) -----------------------------------------

HOME_ORIGIN = "https://home.test:3101"


def home(p, path, **fields):
    """A loopback call of a home's server to the primary's home transaction."""
    status, _h, answer = p.oauth.handle(
        "POST",
        path,
        {"content-type": "application/json", "x-ragon-peer": "192.0.2.9"},
        json.dumps(fields).encode(),
    )
    return status, answer


def home_approval(p, tokens) -> tuple[str, int, dict]:
    """Opens a home transaction and answers it in the primary's browser: handle, status, answer."""
    handle = secrets.token_urlsafe(24)
    status, started = home(p, HOME_START_PATH, handle=handle, origin=HOME_ORIGIN)
    assert status == 200, started
    status, _h, answer = as_json(
        p, APPROVE, {"user_code": started["user_code"]}, tokens["access_token"]
    )
    return handle, status, answer


def approved_home(p, tokens) -> str:
    """Opens a home transaction and approves it in the primary's browser; returns its handle."""
    handle, status, ok = home_approval(p, tokens)
    assert (status, ok) == (200, {"approved": True})
    return handle


@pytest.mark.parametrize("to", ["optional", "off"])
def test_a_step_back_cancels_the_home_sign_ins_under_way(p, to):
    p.oauth.device.clock = p.clock
    tokens = p.first("dana")
    AccountsEnterpriseModeChange(p.state, ready(p)).change("required", "root", False, "cli")
    handle = approved_home(p, tokens)
    p.clock.now += 1
    AccountsEnterpriseModeChange(p.state, ready(p)).change(to, "root", True, "cli")
    status, answer = home(p, HOME_TAKE_PATH, handle=handle, origin=HOME_ORIGIN)
    assert (status, answer["error"]) == (400, "invalid_grant")


def test_a_home_sign_in_after_a_step_back_to_optional_goes_through(p):
    p.oauth.device.clock = p.clock
    tokens = p.first("dana")
    AccountsEnterpriseModeChange(p.state, ready(p)).change("required", "root", False, "cli")
    AccountsEnterpriseModeChange(p.state, ready(p)).change("optional", "root", True, "cli")
    p.clock.now += 1
    handle = approved_home(p, tokens)
    status, session = home(p, HOME_TAKE_PATH, handle=handle, origin=HOME_ORIGIN)
    assert status == 200, session
    assert "refresh_token" in session


def test_under_required_a_password_session_cannot_approve_a_home_and_an_admin_can(p):
    p.oauth.device.clock = p.clock
    p.first("dana")
    ann, root = p.session("ann", USER_PW), p.session("root", PASSWORD)
    required(p)
    _handle, status, answer = home_approval(p, ann)
    assert (status, answer["error"]["message"]) == (403, USE_COMPANY_TO_APPROVE)
    _handle, status, answer = home_approval(p, root)  # ruling 7
    assert (status, answer) == (200, {"approved": True})


def test_a_home_a_password_session_approved_is_no_company_session_after_the_switch(p):
    """Optional lets a password session approve a home; the home's session stays a password one."""
    p.oauth.device.clock = p.clock
    p.first("dana")
    ann = p.session("ann", USER_PW)
    status, session = home(p, HOME_TAKE_PATH, handle=approved_home(p, ann), origin=HOME_ORIGIN)
    assert status == 200, session
    required(p)
    assert device_approve(p, ann)[0] == 403
    assert device_approve(p, session)[0] == 403


def test_the_cli_refuses_required_while_the_acting_admins_password_is_below_policy(p, monkeypatch):
    p.first("dana")
    weak = "password"  # on the policy's list of common passwords
    with p.store.db:  # a password set before company sign-in was switched on
        p.store.db.execute("UPDATE enterprise_state SET value = 'off' WHERE name = 'mode'")
    p.store.set_password("root", weak)
    with p.store.db:
        p.store.db.execute("UPDATE enterprise_state SET value = 'optional' WHERE name = 'mode'")
    monkeypatch.setattr("sys.stdin", io.StringIO(weak + "\n"))
    assert AccountsEnterpriseAdmin.run(parse("mode", "required", "--admin", "root"), p.store) == 1
    assert p.state.mode() == "optional"
