"""Lockout and rate limits of the primary (enterprise auth spec §6.1), with a controlled clock."""

import argparse
import http.client
import io
import json
import os
import secrets
import urllib.parse

import pytest

from dreamference.accounts.accounts_admin import AccountsAdmin
from dreamference.accounts.accounts_device import AccountsDevice
from dreamference.accounts.accounts_jwt import AccountsJwt
from dreamference.accounts.accounts_limiter import AccountsLimiter
from dreamference.accounts.accounts_migrate import AccountsMigrate
from dreamference.accounts.accounts_oauth import AccountsOauth
from dreamference.accounts.accounts_secondary import RETRY_AFTER, AccountsSecondary
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_source import AccountsSource
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.accounts.accounts_unlocks import AccountsUnlocks
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.service_key import ServiceKey
from dreamference.vllm_server.model_gate_service import ModelGateService

PASSWORD = secrets.token_urlsafe(12)
WRONG = secrets.token_urlsafe(12)
FAR = {"x-ragon-source": "192.0.2.7"}
HERE = {"x-ragon-local": "1"}
NODE = "11111111-2222-3333-4444-555555555555"


class Clock:
    def __init__(self):
        self.now = 1_000_000.0

    def __call__(self):
        return self.now


@pytest.fixture
def clock():
    return Clock()


@pytest.fixture
def lines():
    return []


@pytest.fixture
def store(tmp_path, lines):
    made = AccountsStore(tmp_path / "state" / "accounts.db", "node-a", audit_sink=lines.append)
    made.create_user("t-alice", PASSWORD)
    return made


@pytest.fixture
def oauth(store, tmp_path, clock):
    signer = AccountsJwt(tmp_path / "state" / "signing-key.pem", "https://node-a.local:8000", "n")
    limiter = AccountsLimiter(store.audit, clock=clock, unlocks=AccountsUnlocks(store).count)
    device = AccountsDevice(signer.issuer, "https://node-a.local:3100/device", clock=clock)
    return AccountsOauth(store, signer, device=device, limiter=limiter)


def grant(oauth, password, source=FAR, username="t-alice", **extra):
    fields = {
        "grant_type": "password",
        "username": username,
        "password": password,
        "client_id": "ragon",
        **extra,
    }
    headers = {"content-type": "application/x-www-form-urlencoded", **source}
    body = urllib.parse.urlencode(fields).encode()
    return oauth.handle("POST", "/oauth/token", headers, body)


def post(oauth, path, fields, source=FAR, token=None):
    headers = {"content-type": "application/json", **source}
    if token:
        headers["authorization"] = f"Bearer {token}"
    return oauth.handle("POST", path, headers, json.dumps(fields).encode())


def source(n):
    return {"x-ragon-source": f"192.0.2.{n}"}


# ----- password grant ------------------------------------------------------------------


def test_five_wrong_passwords_lock_the_account_for_remote_sources(oauth, clock, lines):
    for n in range(5):
        assert grant(oauth, WRONG, source(n))[0] == 400
    status, headers, body = grant(oauth, PASSWORD, source(9))
    assert (status, body["error"], headers["Retry-After"]) == (400, "invalid_grant", "900")
    assert body == grant(oauth, WRONG, source(10), username="nobody")[2], "the message is generic"
    assert "user=t-alice event=signin client=- result=locked" in lines
    clock.now += 900
    assert grant(oauth, PASSWORD, source(9))[0] == 200


def test_the_lock_doubles_up_to_four_hours_and_success_resets_it(oauth, clock):
    waits = []
    for _ in range(7):
        for n in range(5):
            grant(oauth, WRONG, source(20 + n))
        wait = int(grant(oauth, PASSWORD, source(40))[1]["Retry-After"])
        waits.append(wait)
        clock.now += wait
    assert waits == [900, 1800, 3600, 7200, 14400, 14400, 14400]
    assert grant(oauth, PASSWORD, source(40))[0] == 200
    for n in range(5):
        grant(oauth, WRONG, source(50 + n))
    assert grant(oauth, PASSWORD, source(40))[1]["Retry-After"] == "900"


def test_a_success_between_failures_keeps_the_count_from_adding_up(oauth):
    for _ in range(3):
        for n in range(4):
            grant(oauth, WRONG, source(n))
        assert grant(oauth, PASSWORD)[0] == 200


def test_ten_failures_in_ten_minutes_block_the_source_for_fifteen(oauth, clock, lines):
    for n in range(10):
        grant(oauth, WRONG, username=f"nobody{n}")
    status, headers, body = grant(oauth, PASSWORD)
    assert (status, body["error"], headers["Retry-After"]) == (400, "invalid_grant", "900")
    assert "user=t-alice event=signin client=- result=rate-limited" in lines
    assert grant(oauth, PASSWORD, source(8))[0] == 200, "other sources are not blocked"
    clock.now += 900
    assert grant(oauth, PASSWORD)[0] == 200


def test_failures_older_than_ten_minutes_do_not_block(oauth, clock):
    for n in range(9):
        grant(oauth, WRONG, username=f"nobody{n}")
    clock.now += 601
    grant(oauth, WRONG, username="nobody-late")
    assert grant(oauth, PASSWORD)[0] == 200


def test_the_primary_s_own_console_is_never_locked(oauth):
    for n in range(12):
        grant(oauth, WRONG, source(n))
    for _ in range(20):
        assert grant(oauth, WRONG, HERE)[0] == 400
    assert grant(oauth, PASSWORD, HERE)[0] == 200
    assert grant(oauth, PASSWORD, {})[0] == 200, "no gate stamp: the node's own console"


def test_a_lock_ends_no_session_or_key(oauth, store):
    tokens = grant(oauth, PASSWORD)[2]
    key = store.mint_key("t-alice", "mine")
    for n in range(5):
        grant(oauth, WRONG, source(n))
    fields = {"grant_type": "refresh_token", "refresh_token": tokens["refresh_token"]}
    assert post(oauth, "/oauth/token", fields)[0] == 200
    assert store.verify_key(key) is not None


def test_unlock_from_the_command_line_clears_the_lock(oauth, store, capsys):
    for n in range(5):
        grant(oauth, WRONG, source(n))
    assert grant(oauth, PASSWORD)[0] == 400
    assert AccountsAdmin.run_unlock(argparse.Namespace(name="T-Alice"), store) == 0
    assert grant(oauth, PASSWORD)[0] == 200
    assert AccountsAdmin.run_unlock(argparse.Namespace(name="nobody"), store) == 1
    capsys.readouterr()


def test_an_admin_sees_and_clears_locks(oauth, store):
    admin_password = secrets.token_urlsafe(12)
    store.create_user("t-admin", admin_password)
    store.set_role("t-admin", "admin")
    token = grant(oauth, admin_password, HERE, username="t-admin")[2]["access_token"]
    for n in range(5):
        grant(oauth, WRONG, source(n))
    headers = {"authorization": f"Bearer {token}"}
    status, _, body = oauth.handle("GET", "/internal/admin/locks", headers, b"")
    assert (status, body["locks"]) == (200, {"t-alice": 900})
    body = json.dumps({"username": "t-alice"}).encode()
    assert oauth.handle("DELETE", "/internal/admin/locks", headers, body)[0] == 200
    assert grant(oauth, PASSWORD)[0] == 200
    assert oauth.handle("GET", "/internal/admin/locks", {}, b"")[0] == 401


def test_a_restart_forgets_the_counters(oauth, store, tmp_path, clock):
    for n in range(5):
        grant(oauth, WRONG, source(n))
    again = AccountsOauth(store, oauth.signer, limiter=AccountsLimiter(store.audit, clock=clock))
    assert grant(again, PASSWORD)[0] == 200


def test_the_service_builds_a_limiter_that_is_on(tmp_path, lines):
    store = AccountsStore(tmp_path / "s" / "accounts.db", "node-a", audit_sink=lines.append)
    built = AccountsService.build(store, tmp_path / "s" / "k.pem")
    for _ in range(10):
        grant(built, WRONG, username="nobody")
    assert "Retry-After" in grant(built, WRONG, username="nobody")[1]


# ----- account creation ------------------------------------------------------------------


def make(oauth, name, where=FAR):
    return post(oauth, "/ragon/v1/users", {"username": name, "password": PASSWORD}, where)


def test_five_accounts_an_hour_per_source(oauth, clock, lines):
    for n in range(5):
        assert make(oauth, f"u{n}")[0] == 200
    status, headers, _ = make(oauth, "u9")
    assert (status, headers["Retry-After"]) == (429, "3600")
    assert grant(oauth, PASSWORD, username="u10", create="true")[0] == 429
    assert "user=- event=create client=- result=rate-limited" in lines
    clock.now += 3600
    assert make(oauth, "u9")[0] == 200


def test_thirty_accounts_an_hour_for_the_primary(oauth):
    for n in range(30):
        assert make(oauth, f"u{n}", source(n))[0] == 200
    assert make(oauth, "one-more", source(99))[0] == 429


# ----- device codes ------------------------------------------------------------------------


def signed_in(oauth):
    return grant(oauth, PASSWORD, HERE)[2]["access_token"]


def approve(oauth, token, code, where=FAR):
    return post(oauth, "/oauth/device/approve", {"user_code": code}, where, token)


@pytest.mark.parametrize("start", ["/api/accounts/deviceauth/usercode", "/oauth/device/code"])
def test_ten_wrong_user_codes_block_the_source(oauth, clock, lines, start):
    token = signed_in(oauth)
    code = post(oauth, start, {"client_id": "ragon"})[2]["user_code"]
    wrong = approve(oauth, token, "AAAA-AAAA")
    for _ in range(9):
        approve(oauth, token, "AAAA-AAAA")
    status, headers, body = approve(oauth, token, code)
    assert (status, body) == (wrong[0], wrong[2]), "the shape is that of an unknown code"
    assert headers["Retry-After"] == "900"
    assert "user=- event=device client=- result=rate-limited" in lines
    assert approve(oauth, token, code, source(8))[0] == 200
    clock.now += 900
    assert approve(oauth, token, "AAAA-AAAA")[1].get("Retry-After") is None


def test_a_source_starts_thirty_device_sign_ins_a_minute(oauth, clock, lines):
    path = "/api/accounts/deviceauth/usercode"
    for _ in range(30):
        assert post(oauth, path, {"client_id": "ragon"}, source(1))[0] == 200
    status, headers, body = post(oauth, path, {"client_id": "ragon"}, source(1))
    assert (status, headers["Retry-After"], body["error"]["code"]) == (429, "60", "rate_limited")
    assert "user=- event=device client=- result=rate-limited" in lines
    assert post(oauth, path, {"client_id": "ragon"}, source(2))[0] == 200, "another address"
    clock.now += 60
    assert post(oauth, path, {"client_id": "ragon"}, source(1))[0] == 200


def test_five_wrong_codex_polls_cancel_the_request_and_five_second_polls_do_not(oauth, lines):
    started = post(oauth, "/api/accounts/deviceauth/usercode", {"client_id": "ragon"})[2]
    path = "/api/accounts/deviceauth/token"
    right = {"device_auth_id": started["device_auth_id"], "user_code": started["user_code"]}
    for _ in range(20):
        assert post(oauth, path, right)[0] == 403
    for _ in range(5):
        assert post(oauth, path, {**right, "user_code": "AAAA-AAAA"})[0] == 404
    assert post(oauth, path, right)[::2] == (400, {"error": "access_denied"})
    assert "user=- event=device client=- result=locked" in lines


def test_five_wrong_device_grants_cancel_the_request_and_slow_down_stays(oauth, clock):
    started = post(oauth, "/oauth/device/code", {"client_id": "ragon"})[2]
    fields = {
        "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
        "device_code": started["device_code"],
        "client_id": "ragon",
    }
    assert post(oauth, "/oauth/token", fields)[2]["error"] == "authorization_pending"
    assert post(oauth, "/oauth/token", fields)[2]["error"] == "slow_down"
    for _ in range(5):
        post(oauth, "/oauth/token", {**fields, "client_id": "other"})
    clock.now += 5
    assert post(oauth, "/oauth/token", fields)[2]["error"] == "access_denied"


# ----- pairing codes -----------------------------------------------------------------------


def redeem(oauth, key, code, kind="signal"):
    fields = {"code": code, "chat_kind": kind, "chat_identity": "+100000"}
    return post(oauth, "/ragon/v1/bindings/redeem", fields, HERE, key)


@pytest.fixture
def bridge(oauth, store):
    store.ensure_service_account(NODE)
    key = store.mint_key(store.service_name(NODE), "node")
    code = oauth.bindings.create_code(
        next(u for u in store.list_users() if u["username"] == "t-alice")["user_id"], "signal"
    )["code"]
    return key, code


def test_five_wrong_attempts_burn_a_pairing_code(oauth, bridge, lines):
    key, code = bridge
    for _ in range(5):
        assert redeem(oauth, key, code, "telegram")[0] == 400
    assert redeem(oauth, key, code)[0] == 400
    assert "user=- event=pairing client=- result=locked" in lines


def test_four_wrong_attempts_leave_the_code_usable(oauth, bridge):
    key, code = bridge
    for _ in range(4):
        redeem(oauth, key, code, "telegram")
    assert redeem(oauth, key, code)[0] == 200


def test_ten_pairing_failures_in_ten_minutes_refuse_the_source(oauth, bridge, clock, lines):
    key, code = bridge
    plain = redeem(oauth, key, "ZZZZZZ")
    for _ in range(9):
        redeem(oauth, key, "ZZZZZZ")
    status, headers, body = redeem(oauth, key, code)
    assert (status, body["error"]["code"]) == (plain[0], plain[2]["error"]["code"])
    assert headers["Retry-After"] == "600"
    assert "user=- event=pairing client=- result=rate-limited" in lines
    clock.now += 600
    assert redeem(oauth, key, code)[0] == 200


# ----- enterprise sign-in (row EA1 calls this) ---------------------------------------------


def test_thirty_enterprise_starts_a_minute_per_source(oauth, clock, lines):
    assert [oauth.limiter.enterprise_wait("192.0.2.7") for _ in range(30)] == [0] * 30
    wait = oauth.limiter.enterprise_wait("192.0.2.7")
    assert wait == 60
    assert oauth.limits.too_many(wait)[:2] == (429, {"Retry-After": "60"})
    assert oauth.limiter.enterprise_wait("192.0.2.8") == 0
    assert "user=- event=oidc client=- result=rate-limited" in lines
    clock.now += 60
    assert oauth.limiter.enterprise_wait("192.0.2.7") == 0


# ----- the source address --------------------------------------------------------------------


@pytest.fixture
def paired(store, monkeypatch):
    store.ensure_service_account(NODE)
    key = store.mint_key(store.service_name(NODE), "node")
    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda cls: [{"node": NODE}]))
    return key


def forwarded(key, client="192.0.2.50"):
    return {**source(2), "x-ragon-client-address": client, "x-ragon-node-key": key}


def test_a_paired_secondary_s_forwarded_address_is_the_source(oauth, paired):
    member = oauth.limits.member_key
    assert AccountsSource.of(forwarded(paired), member) == "192.0.2.50"
    assert AccountsSource.of(forwarded(paired, "127.0.0.1"), member) == "192.0.2.2/127.0.0.1"
    for n in range(10):
        grant(oauth, WRONG, forwarded(paired), username=f"nobody{n}")
    assert grant(oauth, PASSWORD, forwarded(paired))[0] == 400
    assert grant(oauth, PASSWORD, forwarded(paired, "192.0.2.51"))[0] == 200


@pytest.mark.parametrize("what", ["no key", "bad key", "unpaired node", "person's key"])
def test_anyone_else_s_forwarded_address_is_ignored(oauth, store, paired, monkeypatch, what):
    key = {
        "no key": "",
        "bad key": "sk-ragon-" + secrets.token_hex(8),
        "unpaired node": paired,
        "person's key": store.mint_key("t-alice", "mine"),
    }[what]
    if what == "unpaired node":
        monkeypatch.setattr(NodePairing, "paired", classmethod(lambda cls: []))
    assert AccountsSource.of(forwarded(key), oauth.limits.member_key) == "192.0.2.2"
    for n in range(10):
        grant(oauth, WRONG, forwarded(key, f"192.0.2.{100 + n}"), username=f"nobody{n}")
    assert grant(oauth, PASSWORD, source(2))[0] == 400, "counted by the peer"


def test_the_source_the_gate_and_web_name():
    assert AccountsSource.of({"x-ragon-local": "1", "x-ragon-source": "192.0.2.1"}) == "local"
    assert AccountsSource.of({"x-ragon-peer": "127.0.0.1"}) == "local"
    assert AccountsSource.of({"x-ragon-peer": "::ffff:192.0.2.1"}) == "192.0.2.1"
    assert AccountsSource.of({"x-ragon-peer": "unknown"}) == "unknown"
    assert AccountsSource.of({"x-ragon-source": "192.0.2.3", "x-ragon-peer": "::1"}) == "192.0.2.3"


def test_the_gate_stamps_the_source_and_drops_a_client_s_copy():
    head = b"POST /oauth/token HTTP/1.1\r\nX-Ragon-Source: 1.2.3.4\r\nX-Ragon-Local: 1\r\n\r\n"
    named = ModelGateService.source_of(head, False, "192.0.2.9")
    marked = ModelGateService.mark_local(head, False, None, named)
    assert marked == b"POST /oauth/token HTTP/1.1\r\nX-Ragon-Source: 192.0.2.9\r\n\r\n"
    relay = b"POST / HTTP/1.1\r\nX-Ragon-Peer: 192.0.2.4\r\n\r\n"
    assert ModelGateService.source_of(relay, True, "127.0.0.1") == "192.0.2.4"
    assert ModelGateService.source_of(relay, False, "192.0.2.9") == "192.0.2.9"
    local = ModelGateService.mark_local(head, True, None, "127.0.0.1")
    assert local == b"POST /oauth/token HTTP/1.1\r\nX-Ragon-Local: 1\r\n\r\n"


def test_a_secondary_forwards_the_address_with_its_key_and_keeps_retry_after(monkeypatch):
    seen = []

    def primary(method, url, headers, body):
        seen.append(headers)
        return 400, {"error": "invalid_grant", RETRY_AFTER: "900"}

    node = AccountsSecondary("https://192.0.2.1:8000", transport=primary)
    spoof = {"x-ragon-client-address": "9.9.9.9", "x-ragon-node-key": "sk-ragon-spoof", **FAR}
    monkeypatch.setattr(ServiceKey, "read", classmethod(lambda cls: None))
    _, headers, body = node.handle("POST", "/oauth/token", spoof, b"x")
    assert (headers["Retry-After"], body) == ("900", {"error": "invalid_grant"})
    assert "x-ragon-client-address" not in seen[-1] and "x-ragon-node-key" not in seen[-1]
    monkeypatch.setattr(ServiceKey, "read", classmethod(lambda cls: "sk-ragon-mine"))
    node.handle("POST", "/oauth/token", spoof, b"x")
    assert seen[-1]["x-ragon-client-address"] == "192.0.2.7"
    assert seen[-1]["x-ragon-node-key"] == "sk-ragon-mine"
    node.handle("POST", "/oauth/token", HERE, b"x")
    assert seen[-1]["x-ragon-client-address"] == "127.0.0.1"


def test_pinning_a_primary_keeps_the_node_s_service_key(monkeypatch):
    seen = []

    def ask(self, method, path, headers, body=b""):
        seen.append((method, path, json.loads(body)))
        return 201, {"created": True, "key": "sk-ragon-from-primary"}

    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: NODE))
    monkeypatch.setattr(AccountsSecondary, "ask", ask)
    entry = {"address": "192.0.2.1", "port": "8000"}
    AccountsMigrate.register_node_key(entry, NODE)
    AccountsMigrate.register_node_key(entry, NODE)
    assert seen == [("POST", "/ragon/v1/nodes", {"node_id": NODE})], "once: the key is kept"
    assert ServiceKey.read() == "sk-ragon-from-primary"
    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(ServiceKey.path())
    else:
        assert ServiceKey.path().stat().st_mode & 0o077 == 0


def test_a_node_whose_account_was_reserved_is_told_what_its_admin_has_to_do(monkeypatch, capsys):
    answer = {"username": "ragon-node-0f8e1c52", "created": False}
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: NODE))
    monkeypatch.setattr(AccountsSecondary, "ask", lambda *_args: (200, answer))
    AccountsMigrate.register_node_key({"address": "primary.example"}, NODE)
    said = capsys.readouterr().out
    assert ServiceKey.read() is None and "No service key" in said
    assert "`ragon node request`" in said  # macOS and Windows have no `ragon-admin node request`
    assert "`ragon-admin node request`" in said and "`ragon-admin node approve`" in said


def test_a_primary_that_is_down_does_not_fail_the_pin(monkeypatch, capsys):
    def ask(self, method, path, headers, body=b""):
        raise OSError("down")

    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: NODE))
    monkeypatch.setattr(AccountsSecondary, "ask", ask)
    AccountsMigrate.register_node_key({"address": "192.0.2.1"}, NODE)
    assert ServiceKey.read() is None
    assert "No service key" in capsys.readouterr().out


@pytest.mark.parametrize(
    "smuggled",
    [
        b"A: b\nX-Ragon-Local: 1",
        b"A: b\rX-Ragon-Local: 1",
        b"A: b\nX-Ragon-Source: 127.0.0.1",
        b"junk",
        b"A: b\n\nignored",
        b" folded",
        b"X-Ragon-Local : 1",
    ],
)
def test_a_remote_client_cannot_smuggle_or_hide_the_gate_s_stamp(smuggled):
    head = b"POST /oauth/token HTTP/1.1\r\n" + smuggled + b"\r\nHost: n\r\n\r\n"
    marked = ModelGateService.mark_local(head, False, None, "192.0.2.9")
    parsed = http.client.parse_headers(io.BytesIO(marked.split(b"\r\n", 1)[1]))
    headers = {name.lower(): value for name, value in parsed.items()}
    assert AccountsSource.of(headers) == "192.0.2.9"
    assert headers["host"] == "n" and "x-ragon-local" not in headers


def test_a_caller_that_is_not_local_always_carries_a_source():
    head = b"POST /oauth/token HTTP/1.1\r\nX-Ragon-Peer: 127.0.0.1\r\nHost: n\r\n\r\n"
    for source in (None, ""):
        marked = ModelGateService.mark_local(head, False, None, source)
        assert b"X-Ragon-Peer" not in marked
        parsed = http.client.parse_headers(io.BytesIO(marked.split(b"\r\n", 1)[1]))
        headers = {name.lower(): value for name, value in parsed.items()}
        assert AccountsSource.of(headers) == "unknown"
    assert ModelGateService.source_of(head, False, "") == "unknown"
    empty = b"POST / HTTP/1.1\r\nX-Ragon-Peer: \r\n\r\n"
    assert ModelGateService.source_of(empty, True, "127.0.0.1") == "unknown"


@pytest.mark.parametrize("break_", [b"\n", b"\r"])
def test_the_relay_header_is_read_as_the_service_reads_lines(break_):
    head = b"POST / HTTP/1.1\r\nA: b" + break_ + b"X-Ragon-Peer: 192.0.2.9\r\n\r\n"
    assert not ModelGateService.relayed_local(head)
    assert ModelGateService.source_of(head, True, "127.0.0.1") == "192.0.2.9"
