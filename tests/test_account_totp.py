"""The second sign-in step's authenticator code in the accounts service (ADMIN_UI RQ-36.1, T24).

The RFC 6238 vectors, the two-phase enrolment behind the password, the window of one step either
side, a code never accepted twice, the lock after five wrong codes, the one printed set of recovery
codes, and the routes' rules (admins signed in with a password only). The overlay part of T24 is in
`ragon-rs/web/tests/admin.rs`.
"""

import base64
import json
import urllib.parse

import pytest

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from dreamference.accounts.totp import LOCK_S, LOCKED, NOT_ENROLLED, OK, STEP_S, WRONG, Totp
from dreamference.vllm_server.model_gate_service import ModelGateService

ADMIN_PW = "admin-pass-1"
BASE = "/ragon/v1/second-step"
# RFC 6238 appendix B: the SHA-1 seed, eight digits.
RFC_SECRET = base64.b32encode(b"12345678901234567890").decode()
RFC_VECTORS = [
    (59, "94287082"),
    (1111111109, "07081804"),
    (1111111111, "14050471"),
    (1234567890, "89005924"),
    (2000000000, "69279037"),
    (20000000000, "65353130"),
]


@pytest.fixture
def lines():
    return []


@pytest.fixture
def store(tmp_path, lines):
    return AccountsStore(
        tmp_path / "state" / "accounts.db", primary_name="box", audit_sink=lines.append
    )


@pytest.fixture
def clock():
    return [1_000_020.0]


@pytest.fixture
def oauth(store, tmp_path, lines, clock):
    signer = AccountsJwt(
        tmp_path / "state" / "key.pem", AccountsService.issuer("box"), "node-1", "box"
    )
    service = AccountsOauth(store, signer, log=lines.append)
    service.step_up.clock = lambda: clock[0]
    service.totp.clock = lambda: clock[0]
    return service


def token_for(oauth, name, password, client="ragon-web"):
    body = urllib.parse.urlencode(
        {"grant_type": "password", "username": name, "password": password, "client_id": client}
    ).encode()
    status, _, answer = oauth.handle(
        "POST", "/oauth/token", {"content-type": "application/x-www-form-urlencoded"}, body
    )
    assert status == 200
    return answer["access_token"]


def call(oauth, token, method, path, fields=None):
    headers = {"authorization": f"Bearer {token}", "content-type": "application/json"}
    body = json.dumps(fields).encode() if fields is not None else b""
    status, _, answer = oauth.handle(method, path, headers, body)
    return status, answer


@pytest.fixture
def admin(oauth, store):
    store.create_user("t-admin", ADMIN_PW)
    return token_for(oauth, "t-admin", ADMIN_PW)


def now_code(secret, clock, shift=0):
    return Totp.code_at(secret, int(clock[0]) // STEP_S + shift)


def enrol(oauth, admin, clock):
    status, started = call(oauth, admin, "POST", BASE + "/enrol", {"password": ADMIN_PW})
    assert status == 200
    status, done = call(
        oauth, admin, "POST", BASE + "/confirm", {"code": now_code(started["secret"], clock)}
    )
    assert status == 200 and done["ok"]
    clock[0] += STEP_S  # the confirming code is used; the next check needs a later one
    return started["secret"], done["recoveryCodes"]


@pytest.mark.parametrize("at,expected", RFC_VECTORS)
def test_codes_match_the_rfc_6238_vectors(at, expected):
    assert Totp.code_at(RFC_SECRET, at // 30, digits=8) == expected


def test_a_new_secret_is_base32_and_its_link_is_what_an_app_scans():
    secret = Totp.new_secret()
    assert len(base64.b32decode(secret + "=" * (-len(secret) % 8))) == 20
    assert Totp.new_secret() != secret
    link = Totp.uri(secret, "t-admin")
    assert link.startswith("otpauth://totp/Ragon%3At-admin?")
    query = urllib.parse.parse_qs(urllib.parse.urlsplit(link).query)
    assert query["secret"] == [secret] and query["digits"] == ["6"] and query["period"] == ["30"]


def test_enrolment_asks_the_password_and_counts_only_after_a_first_good_code(oauth, admin, clock):
    status, body = call(oauth, admin, "POST", BASE + "/enrol", {"password": "nope"})
    assert status == 403 and body["error"]["code"] == "invalid_password"
    status, started = call(oauth, admin, "POST", BASE + "/enrol", {"password": ADMIN_PW})
    assert status == 200 and started["uri"].startswith("otpauth://totp/")
    # Pending: the check knows no app yet, and the profile says none.
    code = now_code(started["secret"], clock)
    assert call(oauth, admin, "POST", BASE + "/check", {"code": code})[0] == 404
    assert call(oauth, admin, "GET", "/ragon/v1/users/me")[1]["second_step"] is False
    status, body = call(
        oauth,
        admin,
        "POST",
        BASE + "/confirm",
        {"code": "000000" if code != "000000" else "111111"},
    )
    assert status == 403 and body["error"]["code"] == "invalid_code"
    status, done = call(oauth, admin, "POST", BASE + "/confirm", {"code": code})
    assert status == 200 and len(done["recoveryCodes"]) == 10
    assert len(set(done["recoveryCodes"])) == 10
    assert call(oauth, admin, "GET", "/ragon/v1/users/me")[1]["second_step"] is True
    assert call(oauth, admin, "GET", BASE)[1] == {"authenticator": True, "recoveryLeft": 10}
    # A second app needs the first removed.
    status, body = call(oauth, admin, "POST", BASE + "/enrol", {"password": ADMIN_PW})
    assert status == 409 and body["error"]["code"] == "second_step_enrolled"


def test_a_code_passes_one_step_either_side_of_now_and_not_two(store, clock):
    totp = Totp(store, clock=lambda: clock[0])
    secret = totp.begin("u1", "ann")["secret"]
    assert totp.confirm("u1", "ann", now_code(secret, clock, -1))[0] == OK
    clock[0] += 5 * STEP_S
    assert totp.check("u1", "ann", now_code(secret, clock, -2)) == WRONG
    assert totp.check("u1", "ann", now_code(secret, clock, +2)) == WRONG
    assert totp.check("u1", "ann", now_code(secret, clock, -1)) == OK
    assert totp.check("u1", "ann", now_code(secret, clock, +1)) == OK


def test_a_code_is_never_accepted_twice_nor_an_older_one_after_it(oauth, admin, clock):
    secret, _ = enrol(oauth, admin, clock)
    code = now_code(secret, clock)
    assert call(oauth, admin, "POST", BASE + "/check", {"code": code}) == (200, {"ok": True})
    status, body = call(oauth, admin, "POST", BASE + "/check", {"code": code})
    assert status == 403 and body["error"]["code"] == "invalid_code"
    # Still inside the window, but before the step that was used.
    assert (
        call(oauth, admin, "POST", BASE + "/check", {"code": now_code(secret, clock, -1)})[0] == 403
    )
    clock[0] += STEP_S
    assert call(oauth, admin, "POST", BASE + "/check", {"code": now_code(secret, clock)})[0] == 200


def test_five_wrong_codes_lock_the_check_for_ten_minutes(oauth, admin, clock, lines):
    secret, _ = enrol(oauth, admin, clock)
    good = now_code(secret, clock)
    wrong = "000000" if good != "000000" else "111111"
    for _ in range(5):
        assert call(oauth, admin, "POST", BASE + "/check", {"code": wrong})[0] == 403
    status, body = call(oauth, admin, "POST", BASE + "/check", {"code": good})
    assert status == 429 and body["error"]["code"] == "second_step_locked"
    assert any("event=second_step" in line and "result=locked" in line for line in lines)
    clock[0] += LOCK_S + 1
    assert call(oauth, admin, "POST", BASE + "/check", {"code": now_code(secret, clock)})[0] == 200


def test_a_recovery_code_passes_once(oauth, admin, clock):
    _, codes = enrol(oauth, admin, clock)
    typed = codes[0].lower().replace("-", " ")
    assert call(oauth, admin, "POST", BASE + "/check", {"code": typed})[0] == 200
    assert call(oauth, admin, "POST", BASE + "/check", {"code": codes[0]})[0] == 403
    assert call(oauth, admin, "GET", BASE)[1]["recoveryLeft"] == 9


def test_removing_the_app_asks_the_password(oauth, admin, clock):
    secret, _ = enrol(oauth, admin, clock)
    assert call(oauth, admin, "DELETE", BASE, {"password": "nope"})[0] == 403
    assert call(oauth, admin, "GET", BASE)[1]["authenticator"] is True
    assert call(oauth, admin, "DELETE", BASE, {"password": ADMIN_PW}) == (200, {"removed": True})
    assert call(oauth, admin, "POST", BASE + "/check", {"code": now_code(secret, clock)})[0] == 404
    assert call(oauth, admin, "GET", BASE)[1] == {"authenticator": False, "recoveryLeft": 0}


def test_only_an_admin_signed_in_with_a_password_has_a_second_step(oauth, store, admin):
    store.create_user("t-user", "user-pass-1")
    user = token_for(oauth, "t-user", "user-pass-1")
    key = store.mint_key("t-admin", "k1")
    for token in (user, key):
        for method, path in (("GET", BASE), ("POST", BASE + "/enrol"), ("POST", BASE + "/check")):
            status, body = call(
                oauth, token, method, path, {"password": ADMIN_PW, "code": "123456"}
            )
            assert status == 403 and body["error"]["code"] == "second_step_refused"


def test_the_model_gate_does_not_forward_the_second_step_routes():
    # Only a caller on the node (the primary's `ragon web`) reaches them: a phone over the overlay
    # cannot add an app with a stolen password by asking the gate directly.
    for path in (BASE, BASE + "/enrol", BASE + "/confirm", BASE + "/check", BASE + "/enrol?x=1"):
        assert not ModelGateService.is_account_route(path), path


def test_a_path_the_gate_forwards_does_not_reach_the_second_step(oauth, admin):
    for path in (
        "/ragon/v1/users/../second-step/enrol",
        "/ragon/v1/users/me/../../second-step/enrol",
    ):
        assert ModelGateService.is_account_route(path)
        assert call(oauth, admin, "POST", path, {"password": ADMIN_PW})[0] == 404, path


def test_no_secret_or_code_reaches_an_audit_line(oauth, admin, clock, lines):
    secret, codes = enrol(oauth, admin, clock)
    code = now_code(secret, clock)
    call(oauth, admin, "POST", BASE + "/check", {"code": code})
    call(oauth, admin, "POST", BASE + "/check", {"code": codes[1]})
    text = "\n".join(lines)
    assert secret not in text and code not in text
    assert not any(one in text for one in codes)
    assert "event=second_step_enrol" in text and "result=recovery_code" in text


def test_the_store_answers_not_enrolled_and_locked(store, clock):
    totp = Totp(store, clock=lambda: clock[0])
    assert totp.check("u2", "bob", "123456") == NOT_ENROLLED
    assert totp.confirm("u2", "bob", "123456")[0] == NOT_ENROLLED
    secret = totp.begin("u2", "bob")["secret"]
    totp.confirm("u2", "bob", now_code(secret, clock))
    for _ in range(5):
        totp.check("u2", "bob", "abc")
    assert totp.check("u2", "bob", now_code(secret, clock, 1)) == LOCKED
