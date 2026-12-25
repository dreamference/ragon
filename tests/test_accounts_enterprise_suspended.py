"""A person the company provider suspended is refused on every way in (tracker #2236, spec §4.2).

One test per way: the local password, a running session, its refresh token, the browser's
cookie, a device approval, a paired phone and an API key. A local administrator keeps the
password (ruling 7), an active person keeps everything, and a company sign-in brings a
suspended person back.
"""

import json

import pytest
from test_accounts_enterprise_recheck import DAY, ISSUER, PASSWORD, Rig

from dreamference.accounts.accounts_enterprise_error import EnterpriseError

ACTIVE = ("bob", "carol", "dave", "erin")
NEW_PASSWORD = PASSWORD + "-changed"


@pytest.fixture
def rig(tmp_path):
    """Alice (a regular person) and Ops (a local admin) are suspended; the others are not."""
    made = Rig(tmp_path / "accounts.db")
    made.person("alice")
    made.person("ops", "admin")
    # More people than the guard's fifth, so that the two refusals are acted on at once.
    for name in (*ACTIVE, "fay", "gus", "hal", "ida"):
        made.person(name)
    made.provider.refused.update({"sub-alice", "sub-ops"})
    assert made.round()["ended"] == 2
    return made


def post(rig, path, fields, token=""):
    headers = {"content-type": "application/json"}
    if token:
        headers["authorization"] = f"Bearer {token}"
    status, _headers, answer = rig.oauth.handle("POST", path, headers, json.dumps(fields).encode())
    return status, answer


def password_grant(rig, name, client="ragon", **extra):
    fields = {"grant_type": "password", "username": name, "password": PASSWORD, "client_id": client}
    return post(rig, "/oauth/token", fields | extra)


def refresh_grant(rig, token):
    return post(rig, "/oauth/token", {"grant_type": "refresh_token", "refresh_token": token})


def userinfo(rig, token) -> int:
    headers = {"authorization": f"Bearer {token}"}
    return rig.oauth.handle("GET", "/oauth/userinfo", headers, b"")[0]


def running_session(rig, name) -> dict:
    """A session the refusal did not end: opened beside it, or by a release before the fix."""
    return rig.oauth.new_session(rig.store.user_by_name(name), "ragon", "laptop")


# ----- the local password ---------------------------------------------------------------------


@pytest.mark.parametrize("mode", ["off", "optional", "required"])
@pytest.mark.parametrize("client", ["ragon", "ragon-web"])
def test_the_local_password_is_refused_while_suspended(rig, mode, client):
    rig.state.set_state("mode", mode)

    status, answer = password_grant(rig, "alice", client)

    assert (status, answer["error"]) == (400, "invalid_grant")
    assert "access_token" not in answer
    assert "suspended" in answer["error_description"]
    assert any("user=alice event=oidc-suspended" in line for line in rig.audit)


def test_a_temporary_password_opens_no_session_and_stays_unchanged(rig):
    temporary = rig.store.reset_password("alice")

    status, answer = password_grant(rig, "alice", password=temporary, new_password=NEW_PASSWORD)

    assert (status, answer["error"]) == (400, "invalid_grant")
    assert rig.store.password_state("alice", NEW_PASSWORD) == "wrong"


def test_a_wrong_password_does_not_tell_that_the_account_is_suspended(rig):
    _status, answer = password_grant(rig, "alice", password="not the password")
    assert "suspended" not in answer["error_description"]


# ----- running sessions -----------------------------------------------------------------------


def test_a_running_session_is_refused_while_suspended(rig):
    tokens = running_session(rig, "alice")
    assert userinfo(rig, tokens["access_token"]) == 401
    assert not rig.store.refresh_token_valid(tokens["refresh_token"])


def test_a_refresh_token_is_refused_while_suspended(rig):
    tokens = running_session(rig, "alice")
    status, answer = refresh_grant(rig, tokens["refresh_token"])
    assert (status, answer["error"]) == (400, "invalid_grant")
    assert rig.store.session_for_refresh(tokens["refresh_token"]) is None


def test_a_browser_cookie_is_refused_while_suspended(rig):
    alice = rig.people["alice"]["user"]
    _token, session = rig.store.open_session("alice", "ragon-web", "Browser")
    assert rig.store.browser_account(rig.store.remember_browser(session, alice["user_id"])) is None


def test_a_sign_in_beside_the_ending_leaves_no_usable_session(rig, monkeypatch):
    tokens = {}
    revoke = rig.store.revoke_sessions

    def revoke_then_sign_in(user_id, session_id=None):
        ended = revoke(user_id, session_id)
        tokens.update(password_grant(rig, "bob")[1])
        return ended

    monkeypatch.setattr(rig.store, "revoke_sessions", revoke_then_sign_in)
    rig.recheck.end_person(rig.people["bob"]["user"]["user_id"])

    assert userinfo(rig, tokens["access_token"]) == 401


# ----- devices, phones, keys --------------------------------------------------------------------


def test_a_suspended_person_approves_no_device(rig):
    status, asked = post(rig, "/oauth/device/code", {"client_id": "ragon", "machine": "laptop"})
    assert status == 200
    session = running_session(rig, "alice")["access_token"]

    status, _answer = post(rig, "/oauth/device/approve", {"user_code": asked["user_code"]}, session)

    assert status == 401


def test_a_paired_phone_is_refused_while_suspended(rig):
    phone = rig.people["alice"]["binding"]["key"]
    assert userinfo(rig, phone) == 401
    assert userinfo(rig, rig.people["bob"]["binding"]["key"]) == 200


def test_a_suspended_admins_phone_approves_no_node(rig):
    phone = rig.people["ops"]["binding"]["key"]
    identity = "+15550000001"
    assert rig.oauth.bindings.pairing_admin(phone, "signal", identity) is None
    rig.flow.links.signed_in(ISSUER, "sub-ops")
    assert rig.oauth.bindings.pairing_admin(phone, "signal", identity)["username"] == "ops"


def test_an_api_key_is_refused_while_suspended(rig):
    assert userinfo(rig, rig.people["alice"]["key"]) == 401
    assert userinfo(rig, rig.store.mint_key("alice", "later")) == 401
    assert userinfo(rig, rig.people["bob"]["key"]) == 200


# ----- who is not refused -----------------------------------------------------------------------


@pytest.mark.parametrize("name", ACTIVE)
def test_an_active_person_keeps_every_way_in(rig, name):
    status, tokens = password_grant(rig, name)
    assert status == 200
    assert userinfo(rig, tokens["access_token"]) == 200
    assert refresh_grant(rig, tokens["refresh_token"])[0] == 200


def test_a_suspended_local_admin_keeps_the_password_until_demoted(rig):
    status, tokens = password_grant(rig, "ops")
    assert status == 200
    assert userinfo(rig, tokens["access_token"]) == 200
    status, tokens = refresh_grant(rig, tokens["refresh_token"])
    assert status == 200

    rig.store.set_role("ops", "user")

    assert password_grant(rig, "ops")[0] == 400
    assert userinfo(rig, tokens["access_token"]) == 401


def test_a_company_sign_in_brings_the_person_back(rig):
    left_over = running_session(rig, "alice")
    rig.restart()
    assert password_grant(rig, "alice")[0] == 400

    rig.flow.links.signed_in(ISSUER, "sub-alice")

    status, tokens = password_grant(rig, "alice")
    assert status == 200
    assert userinfo(rig, tokens["access_token"]) == 200
    assert refresh_grant(rig, tokens["refresh_token"])[0] == 200
    assert userinfo(rig, rig.people["alice"]["key"]) == 200
    assert userinfo(rig, rig.people["alice"]["binding"]["key"]) == 200
    # The refusal ended the sessions for good: only keys and bindings come back.
    assert userinfo(rig, left_over["access_token"]) == 401


def test_a_returning_admin_keeps_the_sessions_the_password_opened(rig):
    tokens = password_grant(rig, "ops")[1]
    rig.flow.links.signed_in(ISSUER, "sub-ops")
    assert userinfo(rig, tokens["access_token"]) == 200


def test_after_thirty_days_the_password_is_still_refused(rig):
    rig.clock.now += 31 * DAY
    rig.recheck.tick()

    with pytest.raises(EnterpriseError, match="suspended"):
        rig.flow.links.signed_in(ISSUER, "sub-alice")
    assert password_grant(rig, "alice")[0] == 400


# ----- lifting by unlink or a new link ----------------------------------------------------------


def test_unlinking_a_suspended_person_revokes_the_session_opened_beside_the_ending(rig):
    tokens = running_session(rig, "alice")

    rig.flow.links.unlink(rig.people["alice"]["user"]["user_id"])

    assert userinfo(rig, tokens["access_token"]) == 401
    assert not rig.store.refresh_token_valid(tokens["refresh_token"])


def test_unlinking_a_person_who_was_never_suspended_signs_nobody_out(rig):
    bob = running_session(rig, "bob")
    carol = running_session(rig, "carol")

    rig.flow.links.unlink(rig.people["bob"]["user"]["user_id"])

    assert userinfo(rig, bob["access_token"]) == 200
    assert userinfo(rig, carol["access_token"]) == 200


def test_unlinking_a_suspended_admin_keeps_the_sessions(rig):
    tokens = running_session(rig, "ops")

    rig.flow.links.unlink(rig.people["ops"]["user"]["user_id"])

    assert userinfo(rig, tokens["access_token"]) == 200


def link_again(rig, name) -> str:
    """Links `name` again from a session opened beside the ending; returns its refresh token."""
    user_id = rig.people[name]["user"]["user_id"]
    token, session_id = rig.store.open_session(name, "ragon-web", "Browser")
    with rig.flow.links.writing() as db:
        db.execute("UPDATE enterprise_links SET review = 1 WHERE user_id = ?", (user_id,))
    request = {"user_id": user_id, "session_id": session_id}
    rig.flow.links.link(request, {"iss": ISSUER, "sub": f"sub-{name}"}, "")
    return token


def test_a_suspended_person_cannot_link_again(rig):
    with pytest.raises(EnterpriseError) as refused:
        link_again(rig, "alice")

    assert refused.value.code == "session-ended"
    assert rig.store.provider_suspended(rig.people["alice"]["user"]["user_id"])


def test_a_new_link_that_drops_a_suspension_revokes_the_session_opened_beside_it(rig, monkeypatch):
    # The session check above refuses this today; the lifting must not depend on it.
    monkeypatch.setattr(rig.store, "session_alive", lambda session_id, user_id: True)

    token = link_again(rig, "alice")

    assert not rig.store.provider_suspended(rig.people["alice"]["user"]["user_id"])
    assert not rig.store.refresh_token_valid(token)
