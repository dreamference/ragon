"""Browser password sign-in: the global per-account limit, the device lifetime and its migration."""

import secrets
import sqlite3

import pytest
from test_accounts_store import blank_password

from dreamference.accounts import AccountsStore
from dreamference.accounts.accounts_limiter import (
    PASSWORD_FAILURES,
    PASSWORD_GLOBAL_FAILURES,
    PASSWORD_GLOBAL_WINDOW_S,
)

START = 2_000_000_000
DAY = 86400


@pytest.fixture
def clock(monkeypatch):
    now = [START]
    monkeypatch.setattr("dreamference.accounts.accounts_store.time.time", lambda: now[0])
    return now


@pytest.fixture
def store(tmp_path, clock):
    return AccountsStore(
        tmp_path / "state" / "accounts.db", primary_name="box", audit_sink=[].append
    )


def address(index: int) -> str:
    return f"203.0.{index // 250}.{index % 250 + 1}"


def test_an_existing_empty_password_must_be_replaced_at_the_next_browser_sign_in(store):
    store.create_user("eve", secrets.token_urlsafe(12))
    blank_password(store, "eve")
    user, wait = store.browser_password("eve", "", "127.0.0.1")
    assert wait == 0 and user is not None and user["must_change"]
    assert store.verify_password("eve", "") is None
    store.set_password("eve", secrets.token_urlsafe(12))
    assert store.verify_password("eve", "") is None


def test_a_remote_empty_password_never_claims_a_legacy_account(store):
    store.create_user("eve", secrets.token_urlsafe(12))
    blank_password(store, "eve")
    user, _ = store.browser_password("eve", "", "192.0.2.5")
    assert user is None
    assert store.browser_password("eve", "", "local")[0] is not None


def test_an_unknown_name_costs_the_same_hash_as_a_known_one(store, monkeypatch):
    store.create_user("eve", secrets.token_urlsafe(12))
    calls = []
    real = store._hasher.verify
    monkeypatch.setattr(
        type(store._hasher), "verify", lambda self, h, p: calls.append(h) or real(h, p)
    )
    store.browser_password("nobody", "x", "192.0.2.5")
    store.browser_password("eve", "x", "192.0.2.6")
    assert len(calls) == 2


def test_more_than_fifty_failures_from_many_addresses_lock_the_account_but_not_loopback(
    store, clock
):
    password = secrets.token_urlsafe(18)
    store.create_user("reader", password)
    store.create_user("guest", password)
    for index in range(PASSWORD_GLOBAL_FAILURES):
        assert store.browser_password("reader", secrets.token_urlsafe(9), address(index))[0] is None
    # Fifty failures are still the limit; the next address signs in (and clears only its own pair).
    assert store.browser_password("reader", password, address(900))[0] is not None
    assert store.browser_password("reader", "wrong", address(901))[0] is None
    user, wait = store.browser_password("reader", "wrong", address(902))
    assert user is None and 0 < wait <= PASSWORD_GLOBAL_WINDOW_S
    # No remote password is checked while the shared lock holds, a correct one included.
    assert store.browser_password("reader", password, address(903))[0] is None
    for source in ("local", "127.0.0.1", "127.8.9.10", "::1"):
        assert store.browser_password("reader", password, source)[0] is not None
    # Another account is not affected.
    assert store.browser_password("guest", password, address(902))[0] is not None
    clock[0] += wait
    assert store.browser_password("reader", password, address(904))[0] is not None


def test_failures_from_loopback_never_count_toward_the_global_limit(store, clock):
    password = secrets.token_urlsafe(18)
    store.create_user("reader", password)
    for index in range(PASSWORD_GLOBAL_FAILURES + 5):
        source = f"127.0.{index // 250}.{index % 250 + 1}"
        assert store.browser_password("reader", "wrong", source)[0] is None
    assert store.browser_password("reader", password, "198.51.100.7")[0] is not None


def test_the_global_lock_survives_a_restart(store, clock):
    password = secrets.token_urlsafe(18)
    store.create_user("reader", password)
    for index in range(PASSWORD_GLOBAL_FAILURES + 1):
        store.browser_password("reader", "wrong", address(index))
    again = AccountsStore(store.path, primary_name="box", audit_sink=[].append)
    assert again.browser_password("reader", "wrong", address(700))[0] is None


def test_the_address_lock_after_ten_failures_leaves_another_account_alone(store, clock):
    password = secrets.token_urlsafe(18)
    store.create_user("reader", password)
    store.create_user("guest", password)
    source = "192.0.2.9"
    for _ in range(PASSWORD_FAILURES):
        store.browser_password("reader", "wrong", source)
        clock[0] += 600
    store.browser_password("reader", "wrong", source)
    user, wait = store.browser_password("reader", password, source)
    assert user is None or wait == 0
    assert store.browser_password("guest", password, source)[0] is not None


def make_device(store):
    password = secrets.token_urlsafe(18)
    user = store.create_user("reader", password)
    refresh, session = store.open_session("reader", "ragon-web", "Browser")
    assert refresh
    return user, store.remember_browser(session, user["user_id"])


def test_a_device_used_every_29_days_stays_valid_and_expires_after_30_unused(store, clock):
    user, cookie = make_device(store)
    for _ in range(4):
        clock[0] += 29 * DAY
        assert store.browser_account(cookie) == user["user_id"]
    clock[0] += 30 * DAY + 1
    assert store.browser_account(cookie) is None


def test_the_use_is_written_at_most_once_a_minute(store, clock):
    _user, cookie = make_device(store)
    clock[0] += 30
    store.browser_account(cookie)
    stored = store.db.execute("SELECT last_use FROM browser_devices").fetchone()[0]
    assert stored == START
    clock[0] += 31
    store.browser_account(cookie)
    assert store.db.execute("SELECT last_use FROM browser_devices").fetchone()[0] == clock[0]


def test_an_older_browser_devices_table_gains_its_use_column(tmp_path, clock):
    path = tmp_path / "old.db"
    with sqlite3.connect(path) as old:
        old.execute(
            "CREATE TABLE browser_devices (cookie_hash TEXT PRIMARY KEY,"
            " session_id INTEGER NOT NULL UNIQUE, user_id TEXT NOT NULL)"
        )
        old.execute("INSERT INTO browser_devices VALUES ('h', 7, 'u')")
    store = AccountsStore(path, primary_name="box", audit_sink=[].append)
    row = store.db.execute("SELECT last_use FROM browser_devices").fetchone()
    assert row[0] == START
    again = AccountsStore(path, primary_name="box", audit_sink=[].append)
    assert again.db.execute("SELECT count(*) FROM browser_devices").fetchone()[0] == 1


def test_the_shared_lock_verifies_no_remote_password(store, monkeypatch):
    password = secrets.token_urlsafe(18)
    store.create_user("reader", password)
    for index in range(PASSWORD_GLOBAL_FAILURES + 1):
        store.browser_password("reader", "wrong", address(index))
    calls = []
    real = store._hasher.verify
    monkeypatch.setattr(
        type(store._hasher), "verify", lambda self, h, p: calls.append(h) or real(h, p)
    )
    assert store.browser_password("reader", password, address(800))[0] is None
    assert not calls
    assert store.browser_password("reader", password, "127.0.0.1")[0] is not None


def test_the_dummy_hash_exists_before_the_first_request(store, monkeypatch):
    assert store._dummy_hash()
    monkeypatch.setattr(
        type(store._hasher), "hash", lambda *a: pytest.fail("hash generated on a request")
    )
    assert store.browser_password("nobody", "x", "192.0.2.5")[0] is None


def test_a_remote_password_grant_never_claims_a_legacy_empty_password(store):
    store.create_user("eve", secrets.token_urlsafe(12))
    blank_password(store, "eve")
    assert store.verify_password("eve", "", may_set=store.loopback_source("192.0.2.5")) is None
    assert store.verify_password("eve", "", may_set=store.loopback_source("127.0.0.1"))
