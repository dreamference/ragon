"""The audit routes of an administrator's read-only watch (ruling S23), over the real handler."""

import csv
import json
import os
import stat
import sys
import urllib.parse

import pytest

from dreamference.accounts import (
    AccountsJwt,
    AccountsOauth,
    AccountsService,
    AccountsStore,
    accounts_control_watch,
)
from dreamference.accounts.accounts_control_watch import (
    ACTION_END,
    ACTION_START,
    CHECK_PATH,
    END_PATH,
    LOST_AFTER_S,
    MAX_THREADS,
    WATCH_PATH,
    AccountsControlWatch,
)
from dreamference.accounts.accounts_store import ROLE_USER
from dreamference.audit.admin_audit import AdminAudit

CODEX_CLIENT = "app_EMoamEEZ73f0CkXaXp7hrann"
ADMIN_PW = "admin-pass-1"
USER_PW = "user-pass-2"


class Clock:
    def __init__(self) -> None:
        self.t = 1_000_000.0

    def __call__(self) -> float:
        return self.t


@pytest.fixture
def journal():
    return []


@pytest.fixture
def clock():
    return Clock()


@pytest.fixture
def store(tmp_path):
    made = AccountsStore(
        tmp_path / "state" / "accounts.db", primary_name="box", audit_sink=lambda _l: None
    )
    made.create_user("t-admin", ADMIN_PW)  # the first account is the admin
    made.create_user("t-user", USER_PW)
    return made


@pytest.fixture
def oauth(store, tmp_path, journal, clock):
    signer = AccountsJwt(
        tmp_path / "state" / "signing-key.pem", AccountsService.issuer("box"), "node-1", "box"
    )
    handler = AccountsOauth(store, signer)
    audit = AdminAudit(path=tmp_path / "audit.jsonl", journal=journal.append)
    handler.control_watch = AccountsControlWatch(handler, audit=audit, now=clock)
    handler.routes.update(handler.control_watch.routes())
    return handler


def token(oauth, username, password):
    fields = {
        "grant_type": "password",
        "username": username,
        "password": password,
        "client_id": CODEX_CLIENT,
    }
    body = urllib.parse.urlencode(fields).encode()
    status, _, answer = oauth.handle(
        "POST", "/oauth/token", {"content-type": "application/x-www-form-urlencoded"}, body
    )
    assert status == 200, answer
    return answer["access_token"]


def post(oauth, path, fields, credential=None):
    headers = {"content-type": "application/json"}
    if credential:
        headers["authorization"] = f"Bearer {credential}"
    status, _, body = oauth.handle("POST", path, headers, json.dumps(fields).encode())
    return status, body


def lines(tmp_path):
    path = tmp_path / "audit.jsonl"
    return [json.loads(raw) for raw in path.read_text().splitlines()] if path.exists() else []


def watch_fields(store, **over):
    owner = store.user_by_name("t-user")["user_id"]
    return {
        "owner": owner,
        "host": "host-1",
        "session": "client-1/stream-1",
        "client": "cli",
        **over,
    }


@pytest.fixture
def started(oauth, store):
    admin = token(oauth, "t-admin", ADMIN_PW)
    status, body = post(oauth, WATCH_PATH, watch_fields(store), admin)
    assert status == 200, body
    return admin, body


def test_an_admin_session_starts_a_watch_and_the_start_line_names_who_whose_and_which(
    oauth, store, started, tmp_path, journal
):
    _, body = started
    [line] = lines(tmp_path)
    assert line["action"] == ACTION_START
    assert (line["user"], line["result"], line["risk"], line["via"], line["node"]) == (
        "t-admin",
        "ok",
        "read",
        "page",
        "node-1",
    )
    assert line["inputs"] == {
        "watch": body["id"],
        "owner": store.user_by_name("t-user")["user_id"],
        "ownerName": "t-user",
        "host": "host-1",
        "session": "client-1/stream-1",
    }
    assert body["watch"] not in (tmp_path / "audit.jsonl").read_text()
    assert len(journal) == 1 and body["watch"] not in journal[0]


def test_no_credential_is_401_and_writes_nothing(oauth, store, tmp_path):
    status, _ = post(oauth, WATCH_PATH, watch_fields(store))
    assert status == 401
    assert lines(tmp_path) == []


def test_a_user_is_refused_and_like_the_admin_routes_writes_no_line(oauth, store, tmp_path):
    status, body = post(oauth, WATCH_PATH, watch_fields(store), token(oauth, "t-user", USER_PW))
    assert status == 403 and "watch" not in body
    assert lines(tmp_path) == []


def test_an_admin_api_key_may_not_watch(oauth, store, tmp_path):
    key = store.mint_key("t-admin", key_name="k", client="ragon")
    status, body = post(oauth, WATCH_PATH, watch_fields(store), key)
    assert status in (401, 403) and "watch" not in body
    assert all(line["result"] != "ok" for line in lines(tmp_path))


def test_a_service_account_may_not_watch(oauth, store, tmp_path):
    store.create_user("node-other", "", service=True)
    store.set_role("node-other", "admin")
    key = store.mint_key("node-other", key_name="svc", client="ragon")
    status, body = post(oauth, WATCH_PATH, watch_fields(store), key)
    assert status in (401, 403) and "watch" not in body
    assert all(line["result"] != "ok" for line in lines(tmp_path))


@pytest.mark.parametrize(
    "over",
    [
        {"client": "toaster"},
        {"client": ["cli"]},
        {"owner": ""},
        {"host": "h" * 300},
        {"from": "moon"},
        {"from": {"x": 1}},
        {"session": 7},
    ],
)
def test_a_bad_body_is_400_and_writes_nothing(oauth, store, tmp_path, over):
    status, _ = post(
        oauth, WATCH_PATH, watch_fields(store, **over), token(oauth, "t-admin", ADMIN_PW)
    )
    assert status == 400
    assert lines(tmp_path) == []


def test_an_unknown_owner_is_404(oauth, store, tmp_path):
    fields = watch_fields(store, owner="no-such-account")
    status, _ = post(oauth, WATCH_PATH, fields, token(oauth, "t-admin", ADMIN_PW))
    assert status == 404
    assert lines(tmp_path) == []


def test_the_watch_gets_no_id_when_the_start_line_cannot_be_written(oauth, store, tmp_path):
    def broken(_event):
        raise OSError("disk full")

    oauth.control_watch.audit.record = broken
    status, body = post(oauth, WATCH_PATH, watch_fields(store), token(oauth, "t-admin", ADMIN_PW))
    assert status == 503 and "watch" not in body
    assert oauth.control_watch.open == {}


@pytest.mark.parametrize(
    "directory",
    [False, pytest.param(True, marks=pytest.mark.skipif(os.name != "posix", reason="POSIX sync"))],
    ids=["file-sync", "directory-sync"],
)
def test_watch_start_refuses_to_issue_an_id_when_recovery_sync_fails(
    oauth, store, tmp_path, clock, monkeypatch, directory
):
    admin = token(oauth, "t-admin", ADMIN_PW)
    real_fsync = os.fsync

    def fail_sync(fd):
        if stat.S_ISDIR(os.fstat(fd).st_mode) == directory:
            raise OSError("recovery sync failed")
        real_fsync(fd)

    with monkeypatch.context() as patch:
        patch.setattr(accounts_control_watch.os, "fsync", fail_sync)
        status, body = post(oauth, WATCH_PATH, watch_fields(store), admin)
    assert status == 503
    assert "watch" not in body and "id" not in body
    [start] = lines(tmp_path)
    assert start["action"] == ACTION_START
    assert list(oauth.control_watch.path.parent.glob(".control-watches.json.*")) == []

    clock.t += LOST_AFTER_S + 1
    assert oauth.control_watch.sweep() == 1
    end = lines(tmp_path)[-1]
    assert end["action"] == ACTION_END
    assert end["inputs"]["watch"] == start["inputs"]["watch"]
    assert end["inputs"]["reason"] == "lost"


def test_check_keeps_an_admin_watch_and_end_writes_one_end_line(oauth, started, tmp_path):
    admin, body = started
    assert post(oauth, CHECK_PATH, {"watch": body["watch"], "threads": ["t1"]}, admin)[0] == 200
    status, ended = post(
        oauth, END_PATH, {"watch": body["watch"], "reason": "closed", "threads": ["t2", "t1"]}
    )
    assert (status, ended) == (200, {"ended": True})
    assert post(oauth, END_PATH, {"watch": body["watch"], "reason": "closed"}) == (
        200,
        {"ended": False},
    )
    ends = [line for line in lines(tmp_path) if line["action"] == ACTION_END]
    assert len(ends) == 1
    assert ends[0]["inputs"]["reason"] == "closed"
    assert ends[0]["inputs"]["threads"] == ["t1", "t2"]
    assert ends[0]["inputs"]["watch"] == body["id"]
    assert post(oauth, CHECK_PATH, {"watch": body["watch"]}, admin)[0] == 404


def test_an_unknown_end_reason_is_written_as_error(oauth, started, tmp_path):
    _, body = started
    post(oauth, END_PATH, {"watch": body["watch"], "reason": ["closed"]})
    assert lines(tmp_path)[-1]["inputs"]["reason"] == "error"


def test_an_end_reason_that_is_not_a_known_word_is_written_as_error(oauth, started, tmp_path):
    _, body = started
    post(oauth, END_PATH, {"watch": body["watch"], "reason": "because"})
    assert lines(tmp_path)[-1]["inputs"]["reason"] == "error"


@pytest.mark.parametrize("change", ["demote", "sign_out", "remove"])
def test_check_ends_a_revoked_watch_itself(oauth, store, started, tmp_path, change):
    admin, body = started
    user_id = store.user_by_name("t-admin")["user_id"]
    store.create_user("t-other-admin", "x-pass-3")
    store.set_role("t-other-admin", "admin")
    if change == "demote":
        store.set_role("t-admin", ROLE_USER)
    elif change == "sign_out":
        store.revoke_sessions(user_id)
    else:
        store.remove_user("t-admin")
    status, _ = post(oauth, CHECK_PATH, {"watch": body["watch"]}, admin)
    assert status == 403
    [end] = [line for line in lines(tmp_path) if line["action"] == ACTION_END]
    assert (end["user"], end["userId"], end["inputs"]["reason"]) == ("t-admin", user_id, "revoked")
    # The gate's own end in its `finally` is then a no-op, not a second line.
    assert post(oauth, END_PATH, {"watch": body["watch"], "reason": "revoked"}) == (
        200,
        {"ended": False},
    )
    assert sum(line["action"] == ACTION_END for line in lines(tmp_path)) == 1


def test_the_secret_and_the_store_decide_a_check_not_the_bearer(oauth, started, tmp_path):
    # The gate's copy of the watcher's access token expires within the hour; a watch may last
    # longer, so neither a missing nor another account's bearer revokes or refuses a live watch.
    _, body = started
    assert post(oauth, CHECK_PATH, {"watch": body["watch"]})[0] == 200
    other = token(oauth, "t-user", USER_PW)
    assert post(oauth, CHECK_PATH, {"watch": body["watch"]}, other)[0] == 200
    assert all(line["action"] != ACTION_END for line in lines(tmp_path))


def test_a_check_racing_an_end_answers_404_not_200(oauth, started, monkeypatch):
    _, body = started
    watch = oauth.control_watch
    real = watch.still_admin

    def ended_meanwhile(open_watch):
        post(oauth, END_PATH, {"watch": body["watch"], "reason": "closed"})
        return real(open_watch)

    monkeypatch.setattr(watch, "still_admin", ended_meanwhile)
    assert post(oauth, CHECK_PATH, {"watch": body["watch"]})[0] == 404


def test_an_unknown_watch_is_404_on_check_and_not_ended_on_end(oauth, started):
    admin, _ = started
    assert post(oauth, CHECK_PATH, {"watch": "nope"}, admin)[0] == 404
    assert post(oauth, CHECK_PATH, {"watch": ["x"]}, admin)[0] == 404
    assert post(oauth, END_PATH, {"watch": "nope", "reason": "closed"}) == (200, {"ended": False})


def test_thread_ids_are_bounded(oauth, started, tmp_path):
    admin, body = started
    many = [f"t{index}" for index in range(MAX_THREADS + 30)] + ["x" * 300, 5]
    post(oauth, CHECK_PATH, {"watch": body["watch"], "threads": many}, admin)
    post(oauth, END_PATH, {"watch": body["watch"], "reason": "closed", "threads": many})
    threads = lines(tmp_path)[-1]["inputs"]["threads"]
    assert len(threads) == MAX_THREADS and all(len(item) <= 256 for item in threads)


def test_the_sweeper_ends_a_watch_with_no_check_as_lost(oauth, started, clock, tmp_path):
    admin, body = started
    clock.t += LOST_AFTER_S - 1
    assert oauth.control_watch.sweep() == 0
    assert post(oauth, CHECK_PATH, {"watch": body["watch"]}, admin)[0] == 200
    clock.t += LOST_AFTER_S + 1
    assert oauth.control_watch.sweep() == 1
    assert lines(tmp_path)[-1]["inputs"]["reason"] == "lost"
    assert post(oauth, CHECK_PATH, {"watch": body["watch"]}, admin)[0] == 404


def test_a_restarted_service_keeps_open_watches_and_sweeps_the_stale_ones(
    oauth, started, tmp_path, journal, clock
):
    _, body = started
    path = oauth.control_watch.path
    if sys.platform != "win32":  # Windows has no POSIX mode bits.
        assert stat.S_IMODE(path.stat().st_mode) == 0o600
    assert body["watch"] not in path.read_text()
    audit = AdminAudit(path=tmp_path / "audit.jsonl", journal=journal.append)
    again = AccountsControlWatch(oauth, audit=audit, now=clock)
    # Building a handler writes nothing: another process over the same store ends no watch.
    assert len(again.open) == 1
    assert [line["action"] for line in lines(tmp_path)] == [ACTION_START]
    assert again.sweep() == 0
    clock.t += LOST_AFTER_S + 1
    assert again.sweep() == 1
    end = lines(tmp_path)[-1]
    assert (end["action"], end["inputs"]["reason"], end["inputs"]["watch"]) == (
        ACTION_END,
        "lost",
        body["id"],
    )
    assert json.loads(path.read_text()) == {}


def test_the_audit_readers_take_the_watch_lines(oauth, started, tmp_path):
    _, body = started
    post(oauth, END_PATH, {"watch": body["watch"], "reason": "closed", "threads": ["t1"]})
    audit = oauth.control_watch.audit
    [start] = audit.search(action=ACTION_START)
    [end] = audit.search(who="t-admin", action=ACTION_END, result="ok")
    assert end["inputs"]["threads"] == ["t1"]
    assert ACTION_END in AdminAudit.format_line(end) and ACTION_START in AdminAudit.format_line(
        start
    )
    target = tmp_path / "export.csv"
    assert audit.export("2000-01-01", "2100-01-01", target, fmt="csv") == 2
    rows = list(csv.DictReader(target.open()))
    assert json.loads(rows[-1]["inputs"])["threads"] == ["t1"]


def test_a_failed_end_line_keeps_the_watch_for_the_sweeper(oauth, started, clock, tmp_path):
    _, body = started
    real = oauth.control_watch.audit.record

    def broken(_event):
        raise OSError("disk full")

    oauth.control_watch.audit.record = broken
    status, _ = post(oauth, END_PATH, {"watch": body["watch"], "reason": "closed"})
    assert status == 503
    oauth.control_watch.audit.record = real
    clock.t += LOST_AFTER_S + 1
    assert oauth.control_watch.sweep() == 1
    assert lines(tmp_path)[-1]["inputs"]["reason"] == "lost"


def test_the_handler_wires_the_routes_by_default(store, tmp_path):
    signer = AccountsJwt(
        tmp_path / "state" / "signing-key.pem", AccountsService.issuer("box"), "node-1", "box"
    )
    handler = AccountsOauth(store, signer)
    assert {WATCH_PATH, CHECK_PATH, END_PATH} <= set(handler.routes)
    assert handler.control_watch.path == tmp_path / "state" / "control-watches.json"
