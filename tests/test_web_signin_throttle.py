"""Password sign-in of the web page: the wrong-try rules of the owner's ruling (2026-12-20).

Written from the ruling, not from the code: a wrong try gets one plain answer that does not say
whether the name exists; each further wrong try from the same address for the same account waits
longer; after ten the account is locked from that address for 15 minutes; other addresses, the
machine's own console and an account's signed-in devices are not touched, and nobody can lock the
owner out by guessing from elsewhere. The clock is injected; no real time passes.
"""

import json
import secrets
import urllib.parse
from argparse import Namespace
from itertools import pairwise

import pytest

from dreamference.accounts.accounts_admin import AccountsAdmin
from dreamference.accounts.accounts_device import AccountsDevice
from dreamference.accounts.accounts_jwt import AccountsJwt
from dreamference.accounts.accounts_limiter import AccountsLimiter
from dreamference.accounts.accounts_oauth import AccountsOauth
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.config.config_path_resolver import ConfigPathResolver

PASSWORD = secrets.token_urlsafe(12)
WRONG = secrets.token_urlsafe(12)
LOCK_S = 900
TRIES = 10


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
def store(tmp_path, lines, clock):
    made = AccountsStore(
        tmp_path / "state" / "accounts.db", "node-a", audit_sink=lines.append, throttle_clock=clock
    )
    made.create_user("t-alice", PASSWORD)
    return made


@pytest.fixture
def oauth(store, tmp_path, clock):
    signer = AccountsJwt(tmp_path / "state" / "signing-key.pem", "https://node-a.local:8000", "n")
    limiter = AccountsLimiter(store.audit, clock=clock)
    device = AccountsDevice(signer.issuer, "https://node-a.local:3100/device", clock=clock)
    return AccountsOauth(store, signer, device=device, limiter=limiter, shared_throttle=True)


def address(n):
    return {"x-ragon-source": f"192.0.2.{n}"}


def sign_in(oauth, password, source, username="t-alice", *, client="ragon", **extra):
    fields = {
        "grant_type": "password",
        "username": username,
        "password": password,
        "client_id": client,
        **extra,
    }
    headers = {"content-type": "application/x-www-form-urlencoded", **source}
    return oauth.handle("POST", "/oauth/token", headers, urllib.parse.urlencode(fields).encode())


def wait_of(answer):
    return int(answer[1].get("Retry-After", 0))


def wrong_tries(oauth, clock, count, source):
    """`count` wrong tries, each made once the wait the service asked for has passed."""
    wait = 0
    for _ in range(count):
        clock.now += wait
        status = sign_in(oauth, WRONG, source)
        assert status[0] == 400
        wait = wait_of(status)
    return wait


def test_a_wrong_password_and_an_unknown_name_get_the_same_plain_message(oauth):
    wrong = sign_in(oauth, WRONG, address(1))
    unknown = sign_in(oauth, WRONG, address(2), username="t-nobody")
    assert wrong[0] == unknown[0] == 400
    assert wrong[2] == unknown[2]
    text = json.dumps(wrong[2]).lower()
    assert "exist" not in text and "unknown" not in text and "no such" not in text


def test_each_wrong_try_waits_longer_than_the_one_before(oauth, clock):
    source = address(3)
    waits = []
    for _ in range(TRIES - 1):
        failed = sign_in(oauth, WRONG, source)
        refused = sign_in(oauth, PASSWORD, source)
        assert failed[0] == refused[0] == 400
        assert wait_of(failed) == wait_of(refused)
        waits.append(wait_of(refused))
        clock.now += max(waits[-1], 1)
    assert all(wait > 0 for wait in waits), waits
    assert all(later > earlier for earlier, later in pairwise(waits)), waits


def test_ten_wrong_tries_lock_that_account_from_that_address_for_fifteen_minutes(
    oauth, clock, lines
):
    source = address(4)
    wrong_tries(oauth, clock, TRIES, source)
    locked = sign_in(oauth, PASSWORD, source)
    assert locked[0] != 200, "a right password is still refused while locked"
    assert 0 < wait_of(locked) <= LOCK_S
    assert wait_of(locked) > LOCK_S - 60
    assert "result=rate-limited" in lines[-1], "the denied sign-in is in the audit log"
    clock.now += LOCK_S - 1
    assert sign_in(oauth, PASSWORD, source)[0] != 200
    clock.now += 1
    assert sign_in(oauth, PASSWORD, source)[0] == 200, "the lock ends after 15 minutes"


def test_guessing_from_one_address_does_not_lock_the_owner_out_from_another(oauth, clock):
    wrong_tries(oauth, clock, TRIES, address(5))
    assert wait_of(sign_in(oauth, PASSWORD, address(5))) == LOCK_S
    assert sign_in(oauth, PASSWORD, address(6))[0] == 200


def test_nine_wrong_tries_from_many_addresses_never_lock_the_owner_out(oauth):
    for n in range(20, 29):
        sign_in(oauth, WRONG, address(n))
    assert sign_in(oauth, PASSWORD, address(7))[0] == 200


def test_the_machines_own_console_is_never_locked(oauth, clock):
    local = {"x-ragon-local": "1"}
    for client in ("ragon", "ragon-web"):
        for _ in range(TRIES + 3):
            failed = sign_in(oauth, WRONG, local, client=client)
            assert failed[0] == 400
            assert wait_of(failed) == 0
        assert sign_in(oauth, PASSWORD, local, client=client)[0] == 200


def test_a_signed_in_device_keeps_working_while_the_address_is_locked(oauth, clock):
    tokens = sign_in(oauth, PASSWORD, address(8))[2]
    wrong_tries(oauth, clock, TRIES, address(9))
    assert sign_in(oauth, PASSWORD, address(9))[0] != 200, "the lock is on"
    fields = {
        "grant_type": "refresh_token",
        "refresh_token": tokens["refresh_token"],
        "client_id": "ragon",
    }
    headers = {"content-type": "application/json", **address(9)}
    assert oauth.handle("POST", "/oauth/token", headers, json.dumps(fields).encode())[0] == 200


def test_one_audit_line_per_failed_and_per_successful_sign_in_and_never_the_password(oauth, lines):
    before = len(lines)
    sign_in(oauth, WRONG, address(10))
    sign_in(oauth, PASSWORD, address(11))
    made = [line for line in lines[before:] if "event=signin" in line]
    assert len(made) == 2, made
    assert "result=ok" in made[1] and "result=ok" not in made[0]
    assert not any(secret in line for line in lines for secret in (PASSWORD, WRONG))


def test_the_hourly_limit_is_shared_across_password_clients(oauth, store, clock):
    store.create_user("t-other", PASSWORD)
    for n in range(1, 51):
        client = "ragon-web" if n % 2 else "ragon"
        assert sign_in(oauth, WRONG, address(n), client=client)[0] == 400
    assert sign_in(oauth, PASSWORD, address(60))[0] == 200
    assert sign_in(oauth, WRONG, address(51), client="ragon-web")[0] == 400
    for client in ("ragon", "ragon-web"):
        refused = sign_in(oauth, PASSWORD, address(60), client=client)
        assert refused[0] == 400
        assert wait_of(refused) == 3600
    assert sign_in(oauth, PASSWORD, address(60), username="t-other")[0] == 200
    assert sign_in(oauth, PASSWORD, {"x-ragon-local": "1"}, client="ragon-web")[0] == 200
    clock.now += 3599
    assert wait_of(sign_in(oauth, PASSWORD, address(60))) == 1
    clock.now += 1
    assert sign_in(oauth, PASSWORD, address(60))[0] == 200


@pytest.mark.parametrize("setting", ["", "false", "true", "true\n["])
def test_account_config_switch_selects_whether_clients_share_delays(
    store, tmp_path, monkeypatch, setting
):
    config = tmp_path / "config.toml"
    if setting:
        config.write_text(f"[accounts]\nshared_throttle = {setting}\n")
    monkeypatch.setattr(ConfigPathResolver, "user_path", lambda: config)
    oauth = AccountsService.build(store)
    source = address(80)
    failed = sign_in(oauth, WRONG, source, client="ragon-web")
    assert failed[0] == 400 and wait_of(failed) == 1
    result = sign_in(oauth, PASSWORD, source, username="T-ALICE", surface="desktop")
    assert result[0] == 400 and wait_of(result) == 1

    native = sign_in(oauth, PASSWORD, source, username="T-ALICE")
    assert (native[0], wait_of(native)) == ((200, 0) if setting == "false" else (400, 1))
    assert sign_in(oauth, PASSWORD, source, client="ragon-web")[0] == 400


@pytest.mark.parametrize("via_cli", [False, True])
def test_operator_unlock_clears_address_and_global_waits(oauth, store, clock, monkeypatch, via_cli):
    source = address(90)
    wrong_tries(oauth, clock, TRIES, source)
    for n in range(101, 142):
        assert sign_in(oauth, WRONG, address(n))[0] == 400
    visitor = address(150)
    assert wait_of(sign_in(oauth, PASSWORD, visitor)) > LOCK_S
    if via_cli:
        monkeypatch.setattr(AccountsService, "shared_throttle_enabled", lambda: True)
        assert AccountsAdmin.run_unlock(Namespace(name="T-ALICE"), store) == 0
    else:
        status, _, tokens = sign_in(oauth, PASSWORD, {"x-ragon-local": "1"})
        assert status == 200
        unlocked = oauth.handle(
            "DELETE",
            "/internal/admin/locks",
            {
                "authorization": f"Bearer {tokens['access_token']}",
                "content-type": "application/json",
            },
            b'{"username": "T-ALICE"}',
        )
        assert unlocked[0] == 200
    assert sign_in(oauth, PASSWORD, source)[0] == 200
    assert sign_in(oauth, PASSWORD, visitor)[0] == 200


def test_admin_locks_report_shared_limits_until_they_expire(oauth, store, clock):
    status, _, tokens = sign_in(oauth, PASSWORD, {"x-ragon-local": "1"})
    assert status == 200
    headers = {"authorization": f"Bearer {tokens['access_token']}"}

    def locks():
        status, _, body = oauth.handle("GET", "/internal/admin/locks", headers, b"")
        assert status == 200
        return body["locks"]

    source = address(90)
    wait = wrong_tries(oauth, clock, TRIES - 1, source)
    assert locks() == {}
    clock.now += wait
    assert wait_of(sign_in(oauth, WRONG, source)) == LOCK_S
    assert locks() == {"t-alice": LOCK_S}
    oauth.shared_throttle = False
    assert locks() == {}
    oauth.shared_throttle = True

    for n in range(101, 142):
        assert sign_in(oauth, WRONG, address(n))[0] == 400
    assert LOCK_S < locks()["t-alice"] <= 3600
    clock.now += 3600
    assert locks() == {}
