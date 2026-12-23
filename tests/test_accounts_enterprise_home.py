"""Company sign-in for a per-account home at another origin (specs/DREAMFERENCE_ENTERPRISE_AUTH.md §3).

A home opens a code bound to its handle and origin; the person approves it in the primary's
browser with a company session; the home takes the token set once.
"""

import json
import secrets

import pytest
from test_accounts_enterprise_clients import APPROVE, as_json, form
from test_accounts_enterprise_links import Primary

ORIGIN = "https://home.test:3101"
START = "/internal/enterprise/home/start"
TAKE = "/internal/enterprise/home/take"


@pytest.fixture
def primary(tmp_path):
    node = Primary(tmp_path / "accounts.db")
    node.oauth.device.clock = node.clock
    return node


def internal(node, path, **fields):
    status, _h, answer = node.oauth.handle(
        "POST",
        path,
        {"content-type": "application/json", "x-ragon-peer": "192.0.2.9"},
        json.dumps(fields).encode(),
    )
    return status, answer


def opened(node, handle=None):
    handle = handle or secrets.token_urlsafe(24)
    status, started = internal(node, START, handle=handle, origin=ORIGIN)
    assert status == 200, started
    return handle, started


def test_a_home_signs_in_through_the_primary_browser_once(primary):
    tokens = primary.first("dana")
    handle, started = opened(primary)
    assert started["verification_uri"].endswith("/device") and started["expires_in"] == 300
    status, pending = internal(primary, TAKE, handle=handle, origin=ORIGIN)
    assert (status, pending["error"]) == (400, "authorization_pending")
    status, _, ok = as_json(
        primary, APPROVE, {"user_code": started["user_code"]}, tokens["access_token"]
    )
    assert status == 200 and ok == {"approved": True}
    status, session = internal(primary, TAKE, handle=handle, origin=ORIGIN)
    assert status == 200, session
    assert primary.oauth.signer.verify(session["access_token"])["sub"] == primary.user_id(tokens)
    status, again = internal(primary, TAKE, handle=handle, origin=ORIGIN)
    assert (status, again["error"]) == (400, "expired_token")


def test_the_wrong_origin_or_handle_gets_nothing_and_spends_nothing(primary):
    tokens = primary.first("erin")
    handle, started = opened(primary)
    as_json(primary, APPROVE, {"user_code": started["user_code"]}, tokens["access_token"])
    assert (
        internal(primary, TAKE, handle=handle, origin="https://evil.test")[1]["error"]
        == "invalid_grant"
    )
    assert (
        internal(primary, TAKE, handle=secrets.token_urlsafe(24), origin=ORIGIN)[1]["error"]
        == "expired_token"
    )
    assert internal(primary, TAKE, handle="", origin=ORIGIN)[0] == 400
    assert internal(primary, TAKE, handle=handle, origin=ORIGIN)[0] == 200


def test_a_denied_expired_or_replaced_code_yields_nothing(primary):
    tokens = primary.first("fay")
    handle, started = opened(primary)
    deny = {"user_code": started["user_code"], "decision": "deny"}
    as_json(primary, APPROVE, deny, tokens["access_token"])
    assert internal(primary, TAKE, handle=handle, origin=ORIGIN)[1]["error"] == "access_denied"
    handle, started = opened(primary)
    primary.clock.now += 301
    as_json(primary, APPROVE, {"user_code": started["user_code"]}, tokens["access_token"])
    assert internal(primary, TAKE, handle=handle, origin=ORIGIN)[1]["error"] == "expired_token"
    handle, first = opened(primary)
    opened(primary, handle)
    assert (
        as_json(primary, APPROVE, {"user_code": first["user_code"]}, tokens["access_token"])[0]
        == 400
    )


def test_a_home_code_never_opens_the_terminal_grants(primary):
    tokens = primary.first("gus")
    _, started = opened(primary)
    as_json(primary, APPROVE, {"user_code": started["user_code"]}, tokens["access_token"])
    entry = next(iter(primary.oauth.device.entries.values()))
    grant = "urn:ietf:params:oauth:grant-type:device_code"
    from test_accounts_enterprise_clients import form

    fields = {"grant_type": grant, "device_code": entry.device_code, "client_id": "ragon-web"}
    assert form(primary, "/oauth/token", fields)[0] == 400
    fields["client_id"] = "ragon-cli"
    assert form(primary, "/oauth/token", fields)[2]["error"] == "invalid_grant"


def test_a_home_needs_the_mode_and_a_real_handle(primary):
    assert internal(primary, START, handle="short", origin=ORIGIN)[0] == 400
    assert internal(primary, START, handle=secrets.token_urlsafe(24), origin="")[0] == 400
    primary.state.set_state("mode", "off")
    assert internal(primary, START, handle=secrets.token_urlsafe(24), origin=ORIGIN)[0] == 400


def test_the_mode_answer_tells_a_home_from_the_primary(primary):
    config = primary.state.config("active")
    primary_host = (
        primary.flow.redirect_uri(config, primary.store.primary_name).split("//")[1].split("/")[0]
    )
    assert internal(primary, "/internal/enterprise/mode", host=primary_host)[1] == {
        "enabled": True,
        "home": False,
    }
    assert internal(primary, "/internal/enterprise/mode", host="home.test:3101")[1] == {
        "enabled": True,
        "home": True,
    }
    assert internal(primary, "/internal/enterprise/mode")[1] == {"enabled": True, "home": False}


def test_the_approver_checks_the_requesting_client_and_nothing_else(primary):
    tokens = primary.first("hal")
    _, started = opened(primary)
    ask = {"user_code": started["user_code"]}
    assert as_json(primary, "/oauth/device/lookup", ask)[0] == 401
    status, _, found = as_json(primary, "/oauth/device/lookup", ask, tokens["access_token"])
    assert status == 200
    assert set(found) == {"client", "machine", "requested_at", "expires_in"}
    assert found["machine"] == ORIGIN and found["client"] == "Ragon web page"
    _, _, other = form(primary, "/oauth/device/code", {"client_id": "app_codex_device"})
    codex = as_json(
        primary, "/oauth/device/lookup", {"user_code": other["user_code"]}, tokens["access_token"]
    )[2]
    assert codex["client"] != "app_codex_device"
    assert (
        as_json(
            primary, "/oauth/device/lookup", {"user_code": "ZZZZ-ZZZZ"}, tokens["access_token"]
        )[0]
        == 400
    )


def test_an_approval_cancelled_before_the_take_mints_nothing(primary):
    tokens = primary.first("ida")
    handle, started = opened(primary)
    as_json(primary, APPROVE, {"user_code": started["user_code"]}, tokens["access_token"])
    primary.oauth.device.cancelled = lambda _user, _at: True
    status, answer = internal(primary, TAKE, handle=handle, origin=ORIGIN)
    assert (status, answer["error"]) == (400, "invalid_grant")
    assert primary.oauth.device.entries == {}


def test_a_home_session_is_a_company_session_that_an_unlink_ends(primary):
    tokens = primary.first("jon")
    handle, started = opened(primary)
    as_json(primary, APPROVE, {"user_code": started["user_code"]}, tokens["access_token"])
    status, session = internal(primary, TAKE, handle=handle, origin=ORIGIN)
    assert status == 200
    row = primary.store.session_for_refresh(session["refresh_token"])
    noted = primary.flow.links.db.execute(
        "SELECT session_id FROM enterprise_company_sessions WHERE user_id = ?",
        (primary.user_id(tokens),),
    ).fetchall()
    assert row["session_id"] in [r[0] for r in noted]


def test_polling_never_spends_the_start_budget(primary):
    seen: list[str] = []
    primary.flow.limiter.admit = lambda point, _source: seen.append(point) or 0
    handle, _ = opened(primary)
    internal(primary, TAKE, handle=handle, origin=ORIGIN)
    assert seen[-1] == "enterprise-home-take" and seen.count("enterprise-start") == 1


def test_ten_wrong_codes_block_the_lookup_for_that_source_only(primary):
    tokens = primary.first("kay")
    _, started = opened(primary)

    def look(code, peer):
        headers = {"content-type": "application/json", "x-ragon-peer": peer}
        headers["authorization"] = f"Bearer {tokens['access_token']}"
        body = json.dumps({"user_code": code}).encode()
        return primary.oauth.handle("POST", "/oauth/device/lookup", headers, body)[0]

    assert [look("ZZZZ-ZZZZ", "192.0.2.1") for _ in range(10)] == [400] * 10
    assert look(started["user_code"], "192.0.2.1") == 429
    assert look(started["user_code"], "192.0.2.2") == 200


def test_wrong_codes_count_once_per_resolved_source_across_lookup_and_approval(primary):
    tokens = primary.first("lee")
    _, started = opened(primary)

    def decide(path, code, source):
        headers = {"content-type": "application/json", "x-ragon-source": source}
        headers["authorization"] = f"Bearer {tokens['access_token']}"
        body = json.dumps({"user_code": code}).encode()
        return primary.oauth.handle("POST", path, headers, body)

    lookup = "/oauth/device/lookup"
    wrong = [decide(lookup, "ZZZZ-ZZZZ", "192.0.2.1")[0] for _ in range(10)]
    assert wrong == [400] * 10
    status, headers, answer = decide(lookup, started["user_code"], "192.0.2.1")
    assert (status, answer["error"]["code"]) == (429, "slow_down")
    assert int(headers["Retry-After"]) > 0
    assert "Retry-After" in decide(APPROVE, started["user_code"], "192.0.2.1")[1]
    assert decide(lookup, started["user_code"], "192.0.2.2")[0] == 200


@pytest.mark.parametrize("path", [START, TAKE])
def test_a_limited_home_call_says_when_to_retry(primary, path):
    fields = {"handle": secrets.token_urlsafe(24), "origin": ORIGIN}
    body = json.dumps(fields).encode()
    headers = {"content-type": "application/json", "x-ragon-peer": "192.0.2.9"}
    for _ in range(31):
        status, answered, answer = primary.oauth.handle("POST", path, headers, body)
    assert (status, answer["error"]) == (429, "rate-limited")
    assert answered["Retry-After"] == str(answer["retry_after"])


@pytest.mark.parametrize(
    ("redirect", "host", "expected"),
    [
        ("https://node.test:443/x", "node.test", False),
        ("https://node.test/x", "node.test:443", False),
        ("http://node.test:80/x", "node.test", False),
        ("https://node.test:3101/x", "node.test:3101", False),
        ("https://node.test:3101/x", "node.test", True),
        ("https://node.test/x", "home.test", True),
    ],
)
def test_the_home_test_ignores_default_ports(primary, monkeypatch, redirect, host, expected):
    primary.first("lee")
    monkeypatch.setattr(primary.flow, "redirect_uri", lambda *_a: redirect)
    assert primary.flow.is_home(host) is expected


def test_a_home_page_is_opened_only_for_the_person_its_home_serves(primary):
    tokens = primary.first("dana")
    dana = primary.user_id(tokens)
    for home, wanted in ((dana, 200), (primary.admin["user_id"], 403)):
        handle, started = opened(primary)
        as_json(primary, APPROVE, {"user_code": started["user_code"]}, tokens["access_token"])
        status, answer = internal(primary, TAKE, handle=handle, origin=ORIGIN, browser_home=home)
        assert status == wanted, answer
        if status == 200:
            assert primary.store.browser_account(answer["browser_cookie"]) == dana
        else:
            assert answer["error"] == "wrong-account" and "access_token" not in answer
