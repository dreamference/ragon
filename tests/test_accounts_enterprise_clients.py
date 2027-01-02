"""Company sign-in, lane 3 (specs/DREAMFERENCE_ENTERPRISE_AUTH.md §3, §5): the clients.

A terminal's Codex device sign-in and an RFC 8628 sign-in both finish through the primary's
verification page after a company sign-in: the person's company session approves or denies the
code and the clients' own protocols are unchanged. The same in-process provider as lane 1's tests.
"""

import json
import urllib.parse

import pytest
from test_accounts_enterprise_links import Primary

CODEX = "app_codex_device"
STANDARD = "ragon-cli"
GRANT = "urn:ietf:params:oauth:grant-type:device_code"
APPROVE = "/oauth/device/approve"


@pytest.fixture
def primary(tmp_path):
    return Primary(tmp_path / "accounts.db")


def form(primary, path, fields):
    body = urllib.parse.urlencode(fields).encode()
    return primary.oauth.handle(
        "POST", path, {"content-type": "application/x-www-form-urlencoded"}, body
    )


def as_json(primary, path, fields, token=None):
    headers = {"content-type": "application/json"}
    if token:
        headers["authorization"] = f"Bearer {token}"
    return primary.oauth.handle("POST", path, headers, json.dumps(fields).encode())


def test_the_login_page_asks_whether_to_show_the_company_button(primary):
    assert primary.post("mode") == (200, {"enabled": True, "home": False})
    primary.state.set_state("mode", "off")
    assert primary.post("mode") == (200, {"enabled": False, "home": False})


def test_the_setup_page_tells_the_desktop_whether_to_offer_the_company_choice(primary):
    assert primary.oauth.setup({})["company"] is True
    primary.state.set_state("mode", "off")
    assert primary.oauth.setup({})["company"] is False


def test_setup_offers_account_creation_only_where_allowed(primary):
    local = {"x-ragon-local": "1"}
    assert primary.oauth.setup({})["create_account"] is False
    assert primary.oauth.setup(local)["create_account"] is True
    primary.first("admin")
    assert primary.oauth.setup({})["create_account"] is True
    primary.state.set_state("mode", "required")
    assert primary.oauth.setup({})["create_account"] is False


def test_a_codex_device_sign_in_completes_through_a_company_session(primary):
    tokens = primary.first("dana")
    status, _, started = as_json(primary, "/api/accounts/deviceauth/usercode", {"client_id": CODEX})
    assert status == 200 and isinstance(started["interval"], str)
    poll = {"device_auth_id": started["device_auth_id"], "user_code": started["user_code"]}
    assert as_json(primary, "/api/accounts/deviceauth/token", poll)[0] == 403
    status, _, answer = as_json(
        primary, APPROVE, {"user_code": started["user_code"]}, tokens["access_token"]
    )
    assert (status, answer) == (200, {"approved": True})
    status, _, ready = as_json(primary, "/api/accounts/deviceauth/token", poll)
    assert status == 200
    status, _, session = form(
        primary,
        "/oauth/token",
        {
            "grant_type": "authorization_code",
            "code": ready["authorization_code"],
            "code_verifier": ready["code_verifier"],
            "client_id": CODEX,
            "redirect_uri": f"{primary.oauth.device.issuer}/deviceauth/callback",
        },
    )
    assert status == 200, session
    assert primary.oauth.signer.verify(session["access_token"])["sub"] == primary.user_id(tokens)


def test_an_rfc_8628_sign_in_completes_through_a_company_session(primary):
    tokens = primary.first("erin")
    status, _, started = form(primary, "/oauth/device/code", {"client_id": STANDARD})
    assert status == 200 and isinstance(started["interval"], int)
    grant = {"grant_type": GRANT, "device_code": started["device_code"], "client_id": STANDARD}
    assert form(primary, "/oauth/token", grant)[2]["error"] == "authorization_pending"
    as_json(primary, APPROVE, {"user_code": started["user_code"]}, tokens["access_token"])
    for entry in primary.oauth.device.entries.values():
        entry.last_poll = 0.0
    status, _, session = form(primary, "/oauth/token", grant)
    assert status == 200, session
    assert primary.oauth.signer.verify(session["access_token"])["sub"] == primary.user_id(tokens)


def test_denying_ends_the_poll_with_access_denied_and_needs_a_session(primary):
    tokens = primary.first("fay")
    _, _, started = form(primary, "/oauth/device/code", {"client_id": STANDARD})
    deny = {"user_code": started["user_code"], "decision": "deny"}
    assert as_json(primary, APPROVE, deny)[0] == 401
    status, _, answer = as_json(primary, APPROVE, deny, tokens["access_token"])
    assert (status, answer) == (200, {"approved": False, "denied": True})
    grant = {"grant_type": GRANT, "device_code": started["device_code"], "client_id": STANDARD}
    assert form(primary, "/oauth/token", grant)[2]["error"] == "access_denied"
    assert as_json(primary, APPROVE, deny, tokens["access_token"])[0] == 400


def test_a_decided_code_cannot_be_approved_or_denied_again_by_another_person(primary):
    primary.first("fay")
    _, _, started = form(primary, "/oauth/device/code", {"client_id": STANDARD})
    code = started["user_code"]
    assert primary.oauth.device.approve(code, "user-a") is True
    assert primary.oauth.device.approve(code, "user-b") is False
    assert primary.oauth.device.deny(code) is False
    entry = primary.oauth.device.by_user_code(code)
    assert (entry.user, entry.denied) == ("user-a", False)
    _, _, other = form(primary, "/oauth/device/code", {"client_id": STANDARD})
    assert primary.oauth.device.deny(other["user_code"]) is True
    assert primary.oauth.device.deny(other["user_code"]) is False
    assert primary.oauth.device.approve(other["user_code"], "user-b") is False
