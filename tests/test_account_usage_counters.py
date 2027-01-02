"""Usage counters for Admin mode (ADMIN_UI §7.4, RQ-12.1, RQ-12.2): counts only, any period, CSV."""

import calendar
import csv
import io
import json
from contextlib import closing
from pathlib import Path

import pytest
from test_accounts_oauth import call, sign_in
from test_admin_accounts import PrimaryAccountsEnv

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_secondary import AccountsSecondary
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.accounts.usage import TEXT, UsageCounters
from dreamference.node.service_key import ServiceKey
from dreamference.vllm_server.model_gate_service import ModelGateService

PLANTED = "the secret plan for the launch party"


def at(day: str) -> float:
    """Noon UTC of `day`."""
    return calendar.timegm((*map(int, day.split("-")), 12, 0, 0, 0, 0, 0)) + 0.0


class Clock:
    def __init__(self, day: str) -> None:
        self.now = at(day)

    def __call__(self) -> float:
        return self.now

    def set(self, day: str) -> None:
        self.now = at(day)


@pytest.fixture
def store(tmp_path):
    s = AccountsStore(tmp_path / "a.db", primary_name="box", audit_sink=lambda _l: None)
    s.create_user("alice", "pw-alice-1")
    s.create_user("bob", "pw-bob-1")
    return s


@pytest.fixture
def clock():
    return Clock("2026-11-20")


@pytest.fixture
def counters(store, clock):
    return UsageCounters(store, clock=clock)


def tokens(store, name, day, kind, inp, out):
    uid = store.db.execute("SELECT user_id FROM users WHERE username = ?", (name,)).fetchone()[0]
    store.db.execute(
        "INSERT INTO usage (day, user_id, client_kind, requests, input_tokens, output_tokens)"
        " VALUES (?, ?, ?, 1, ?, ?)",
        (day, uid, kind, inp, out),
    )
    store.db.commit()


def test_sample_counts_devices_and_keys(store, counters):
    store.issue_refresh_token("alice", "desktop", "laptop-a")
    store.issue_refresh_token("alice", "desktop", "laptop-a")
    store.issue_refresh_token("alice", "web", "phone-a")
    store.mint_key("alice", "ci")
    store.mint_key("alice", "editor")
    store.ensure_service_account("0f8e1c52-aaaa-bbbb-cccc-123456789abc")
    assert counters.sample() == 2
    rows = {r["user"]: r for r in counters.report("2026-11-20", "2026-11-20")}
    assert rows["alice"]["devices"] == 2
    assert rows["alice"]["api_keys"] == 2
    assert rows["bob"]["devices"] == 0
    assert set(rows) == {"alice", "bob"}


def test_sample_keeps_the_days_peak(store, counters):
    store.issue_refresh_token("alice", "desktop", "laptop-a")
    tok = store.issue_refresh_token("alice", "web", "phone-a")
    counters.sample()
    store.revoke_refresh_token(tok)
    counters.sample()
    assert counters.report("2026-11-20", "2026-11-20")[0]["devices"] == 2


def test_sessions_peak_and_ingest(counters, clock):
    counters.note_sessions("alice", 2)
    counters.note_sessions("alice", 1)
    assert counters.ingest({"day": "2026-11-20", "users": [{"user": "bob", "sessions": 3}]}) == 1
    counters.ingest({"day": "2026-11-20", "users": [{"user": "bob", "sessions": 1}]})
    rows = {r["user"]: r for r in counters.report("2026-11-20", "2026-11-20")}
    assert rows["alice"]["sessions"] == 2
    assert rows["bob"]["sessions"] == 3


def test_tokens_come_from_the_auth_ledger_once(store, counters):
    tokens(store, "alice", "2026-11-19", "web", 100, 50)
    tokens(store, "alice", "2026-11-20", "web", 10, 5)
    tokens(store, "alice", "2026-11-20", "phone", 1, 1)
    counters.note_sessions("alice", 1)
    rows = counters.report("2026-11-19", "2026-11-20")
    assert rows == [{"user": "alice", "devices": 0, "sessions": 1, "tokens": 167, "api_keys": 0}]
    assert counters.report("2026-11-20", "2026-11-20")[0]["tokens"] == 17


def test_any_period_and_by_day(store, counters, clock):
    for day, running in (("2026-11-01", 1), ("2026-11-10", 4), ("2026-11-20", 2)):
        clock.set(day)
        counters.note_sessions("alice", running)
        counters.note_sessions("bob", 1)
    assert counters.period() == ("2026-11-01", "2026-11-20")
    assert counters.report("2026-11-02", "2026-11-19")[0]["sessions"] == 4
    assert counters.report("2026-11-11", "2026-11-19") == []
    by_day = counters.report("2026-11-01", "2026-11-30", by="day")
    assert [(r["day"], r["sessions"]) for r in by_day] == [
        ("2026-11-01", 2),
        ("2026-11-10", 5),
        ("2026-11-20", 3),
    ]


def test_group_totals(store, counters):
    store.create_user("carol", "pw-carol-1")
    counters.note_sessions("alice", 2)
    counters.note_sessions("bob", 3)
    counters.note_sessions("carol", 4)
    tokens(store, "alice", "2026-11-20", "web", 10, 0)
    tokens(store, "bob", "2026-11-20", "web", 20, 0)
    groups = {store.user_by_name(name)["user_id"]: "team" for name in ("alice", "bob")}
    rows = counters.report("2026-11-20", "2026-11-20", by="group", groups=groups)
    assert rows == [
        {"group": "", "devices": 0, "sessions": 4, "tokens": 0, "api_keys": 0},
        {"group": "team", "devices": 0, "sessions": 5, "tokens": 30, "api_keys": 0},
    ]


def test_removed_users_and_retention(store, counters, clock):
    counters.note_sessions("bob", 1)
    store.remove_user("bob")
    assert counters.report("2026-11-20", "2026-11-20") == []
    clock.set("2027-12-31")
    counters.sample()
    assert (
        counters.store.db.execute(
            "SELECT COUNT(*) FROM usage_counters WHERE day = '2026-11-20'"
        ).fetchone()[0]
        == 0
    )


@pytest.mark.parametrize(
    "args",
    [
        ("2026-11-20", "2026-11-19", "user"),
        ("2026-1-20", "2026-11-20", "user"),
        ("2026-11-20", "2026-11-20", "messages"),
    ],
)
def test_report_refuses_bad_input(counters, args):
    with pytest.raises(AccountsError):
        counters.report(*args)


def test_csv_counts_only(store, counters):
    counters.note_sessions("alice", 2)
    tokens(store, "alice", "2026-11-20", "web", 7, 3)
    text = UsageCounters.to_csv(counters.report("2026-11-20", "2026-11-20"))
    lines = list(csv.reader(io.StringIO(text)))
    assert lines[0] == [TEXT["column_user"]] + [
        TEXT[f"column_{c}"] for c in ("devices", "sessions", "tokens", "api_keys")
    ]
    assert lines[1] == ["alice", "0", "2", "10", "0"]
    groups = UsageCounters.to_csv(
        [{"group": "=cmd()", "devices": 0, "sessions": 0, "tokens": 0, "api_keys": 0}], by="group"
    )
    assert "'=cmd()" in groups
    with pytest.raises(AccountsError):
        UsageCounters.to_csv([], by="text")


def test_routed_tokens_join_the_stores_by_user_id(store, counters):
    ids = {name: store.user_by_name(name)["user_id"] for name in ("alice", "bob")}
    service = store.ensure_service_account("0f8e1c52-aaaa-bbbb-cccc-123456789abc")["user_id"]
    tokens(store, "alice", "2026-11-20", "web", 7, 3)
    routed = {
        ("2026-11-20", ids["alice"]): 5,
        ("2026-11-21", ids["bob"]): 4,
        ("2026-11-21", service): 100,
        ("2026-11-21", "gone"): 100,
    }

    def shown(by):
        rows = counters.report("2026-11-20", "2026-11-21", by, {ids["alice"]: "g"}, routed)
        return [(row[by], row["tokens"]) for row in rows]

    assert shown("user") == [("alice", 15), ("bob", 4)]
    assert shown("day") == [("2026-11-20", 15), ("2026-11-21", 4)]
    assert shown("group") == [("", 4), ("g", 15)]


@pytest.mark.parametrize(
    "snapshot",
    [
        {"day": "2026-11-20", "users": [{"user": "alice", "sessions": 1, "text": PLANTED}]},
        {"day": "2026-11-20", "users": [{"user": "alice", "sessions": 1}], "note": PLANTED},
        {"day": "2026-11-20", "users": [{"user": PLANTED, "sessions": 1}]},
        {"day": PLANTED, "users": []},
        {"day": "2026-11-20", "users": [{"user": "alice", "sessions": PLANTED}]},
        {"day": "2026-11-20", "users": [{"user": "alice", "sessions": True}]},
        {"day": "2026-11-20", "users": [{"user": "alice", "sessions": -1}]},
        {"day": "2026-11-20", "users": [{"user": "nobody", "sessions": 1}]},
        {"day": "2026-11-20", "users": PLANTED},
    ],
)
def test_ingest_refuses_unknown_or_malformed_fields(counters, snapshot):
    with pytest.raises(AccountsError):
        counters.ingest(snapshot)


def test_no_message_text_reaches_the_store(store, counters, tmp_path):
    """T12-style: a planted message offered on every door never lands in the store file."""
    store.issue_refresh_token("alice", "desktop", "laptop-a")
    counters.note_sessions("alice", 1)
    counters.sample()
    for snapshot in (
        {"day": "2026-11-20", "users": [{"user": "alice", "sessions": 2, "text": PLANTED}]},
        {"day": "2026-11-20", "users": [{"user": "alice", "sessions": 2}], "prompt": PLANTED},
    ):
        with pytest.raises(AccountsError):
            counters.ingest(snapshot)
    rows = counters.report("2026-11-20", "2026-11-20")
    exported = UsageCounters.to_csv(rows)
    store.db.commit()
    store.db.execute("VACUUM")
    raw = (tmp_path / "a.db").read_bytes()
    assert PLANTED.encode() not in raw
    assert PLANTED not in exported
    assert rows[0]["sessions"] == 1
    columns = [r[1] for r in store.db.execute("PRAGMA table_info(usage_counters)")]
    assert columns == ["day", "user_id", "devices", "sessions", "api_keys"]


def test_ingests_the_web_crates_snapshot(counters):
    """The exact text `ragon-rs/web/src/usage.rs` writes in its `running_and_peak` test."""
    text = (
        '{"day":"2026-11-20","users":[{"user":"alice","sessions":2},{"user":"bob","sessions":1}]}'
    )
    assert counters.ingest(json.loads(text)) == 2
    rows = {r["user"]: r["sessions"] for r in counters.report("2026-11-20", "2026-11-20")}
    assert rows == {"alice": 2, "bob": 1}


def test_admin_usage_life_cycle_populates_daily_peaks():
    primary = PrimaryAccountsEnv(Path.home())
    with closing(primary.open_store().db) as db:
        assert (
            db.execute("SELECT name FROM sqlite_master WHERE name = 'usage_counters'").fetchone()
            is None
        )

    store = primary.open_store()
    with closing(store.db):
        oauth = AccountsService.build(store)
        desktop = sign_in(oauth, "ana", "member-pass", machine="desk")
        sign_in(oauth, "ana", "member-pass", client_id="ragon-web")
        sign_in(oauth, "ana", "member-pass", client_id="ragon-web", machine="public-web")
        browser = sign_in(oauth, "ana", "member-pass", client_id="ragon-web", machine="public-web")
        user_token = desktop["access_token"]
        assert (
            call(oauth, "POST", "/ragon/v1/users/me/keys", user_token, {"name": "editor"})[0] == 200
        )
        service = store.ensure_service_account("0f8e1c52-aaaa-bbbb-cccc-123456789abc")
        key = store.mint_key(service["username"], "node")
        path = ServiceKey.path()
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(key, encoding="utf-8")
        path.chmod(0o600)
        headers = {
            "authorization": f"Bearer {key}",
            "content-type": "application/json",
            "x-ragon-web-session": browser["refresh_token"],
        }
        route = "/internal/usage/web-sessions"
        with AccountsService.server(oauth, port=0) as listener:
            assert listener.server_address[0] == "127.0.0.1"
        assert not ModelGateService.is_account_route(route)
        assert not AccountsSecondary.forwarded(route)
        payload = b'{"sessions":2}'
        for authorization in ("", f"Bearer {user_token}"):
            assert (
                oauth.handle("POST", route, {**headers, "authorization": authorization}, payload)[0]
                == 401
            )
        assert (
            oauth.handle(
                "POST", route, {**headers, "x-ragon-web-session": desktop["refresh_token"]}, payload
            )[0]
            == 401
        )
        assert oauth.handle("POST", route, headers, b'{"sessions":2,"user":"ana"}')[0] == 400
        for count in (1, 2, 1, 2):
            assert (
                oauth.handle("POST", route, headers, json.dumps({"sessions": count}).encode())[0]
                == 200
            )
        assert call(oauth, "DELETE", "/ragon/v1/users/me/keys/editor", user_token)[0] == 200
        assert store.revoke_refresh_token(desktop["refresh_token"])
        store.record_usage("ana", "web", 12, 3)
        day = UsageCounters(store).today()

    report = primary.run("node.user.usage", {"from": day, "to": day, "by": "user"})
    assert report["ok"], report
    assert [row for row in report["fields"]["rows"] if row["key"] == "ana"] == [
        {"key": "ana", "devices": 3, "sessions": 3, "tokens": 15, "keys": 1}
    ]
