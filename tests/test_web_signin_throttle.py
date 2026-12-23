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
from itertools import pairwise

import pytest

from dreamference.accounts.accounts_device import AccountsDevice
from dreamference.accounts.accounts_jwt import AccountsJwt
from dreamference.accounts.accounts_limiter import AccountsLimiter
from dreamference.accounts.accounts_oauth import AccountsOauth
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.accounts.accounts_unlocks import AccountsUnlocks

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


def address(n):
    return {"x-ragon-source": f"192.0.2.{n}"}


def sign_in(oauth, password, source, username="t-alice"):
    fields = {
        "grant_type": "password",
        "username": username,
        "password": password,
        "client_id": "ragon",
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


def test_a_wrong_password_and_an_unknown_name_get_the_same_plain_message(oauth):
    wrong = sign_in(oauth, WRONG, address(1))
    unknown = sign_in(oauth, WRONG, address(2), username="t-nobody")
    assert wrong[0] == unknown[0] == 400
    assert wrong[2] == unknown[2]
    text = json.dumps(wrong[2]).lower()
    assert "exist" not in text and "unknown" not in text and "no such" not in text


@pytest.mark.xfail(
    strict=True, reason="WSI-4: no growing delay per wrong try yet (rel11-web-password-signin)"
)
def test_each_wrong_try_waits_longer_than_the_one_before(oauth, clock):
    source = address(3)
    waits = []
    for _ in range(TRIES - 1):
        sign_in(oauth, WRONG, source)
        refused = sign_in(oauth, PASSWORD, source)
        waits.append(wait_of(refused) if refused[0] != 200 else 0)
        clock.now += max(waits[-1], 1)
    assert all(wait > 0 for wait in waits), waits
    assert all(later > earlier for earlier, later in pairwise(waits)), waits


@pytest.mark.xfail(
    strict=True,
    reason="WSI-4: lock is after five tries for every address today, not ten for one address",
)
def test_ten_wrong_tries_lock_that_account_from_that_address_for_fifteen_minutes(
    oauth, clock, lines
):
    source = address(4)
    wrong_tries(oauth, clock, TRIES, source)
    locked = sign_in(oauth, PASSWORD, source)
    assert locked[0] != 200, "a right password is still refused while locked"
    assert 0 < wait_of(locked) <= LOCK_S
    assert wait_of(locked) > LOCK_S - 60
    clock.now += LOCK_S - 1
    assert sign_in(oauth, PASSWORD, source)[0] != 200
    clock.now += 1
    assert sign_in(oauth, PASSWORD, source)[0] == 200, "the lock ends after 15 minutes"
    assert any("locked" in line for line in lines), "the lock is in the audit log"


@pytest.mark.xfail(
    strict=True, reason="WSI-4: the account is locked for every remote address today"
)
def test_guessing_from_one_address_does_not_lock_the_owner_out_from_another(oauth, clock):
    for _ in range(TRIES + 5):  # as fast as a script can, the clock never moves
        sign_in(oauth, WRONG, address(5))
    assert sign_in(oauth, PASSWORD, address(6))[0] == 200


@pytest.mark.xfail(
    strict=True,
    reason="WSI-4: five wrong tries from anywhere lock the account for every address today",
)
def test_nine_wrong_tries_from_many_addresses_never_lock_the_owner_out(oauth):
    for n in range(20, 29):
        sign_in(oauth, WRONG, address(n))
    assert sign_in(oauth, PASSWORD, address(7))[0] == 200


def test_the_machines_own_console_is_never_locked(oauth, clock):
    local = {"x-ragon-local": "1"}
    for _ in range(TRIES + 3):
        assert sign_in(oauth, WRONG, local)[0] == 400
    assert sign_in(oauth, PASSWORD, local)[0] == 200


@pytest.mark.xfail(
    strict=True,
    reason="WSI-4: the lock is after five tries today, so a signed-in device is only proven after ten",
)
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
