"""FeedbackStore: retention, entry cap, size limit, damage handling and purge (no network)."""

import json

import pytest

from dreamference.accounts import accounts_feedback_store as fs
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_feedback_store import FeedbackStore

ADMIN = {"role": "admin"}
MEMBER = {"role": "member"}


class Clock:
    def __init__(self, now=1_000_000.0):
        self.now = now

    def __call__(self):
        return self.now


def test_empty_and_oversize_text_are_refused(tmp_path):
    store = FeedbackStore(tmp_path)
    for bad in ("", "   \n", None):
        with pytest.raises(AccountsError, match="empty"):
            store.submit("u", "n", bad)
    with pytest.raises(AccountsError, match="too large"):
        store.submit("u", "n", "x" * (fs.FEEDBACK_LIMIT + 1))
    assert not store.path.exists()


def test_limit_counts_bytes_not_characters(tmp_path):
    store = FeedbackStore(tmp_path)
    store.submit("u", "n", "x" * fs.FEEDBACK_LIMIT)
    with pytest.raises(AccountsError, match="too large"):
        store.submit("u", "n", "é" * (fs.FEEDBACK_LIMIT // 2 + 1))


def test_only_admin_lists_newest_first_and_service_account_is_refused(tmp_path):
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    store.submit("u", "n", "first")
    clock.now += 10
    store.submit("u", "n", "second")
    assert [e["text"] for e in store.list(ADMIN)] == ["second", "first"]
    for actor in (None, MEMBER, {"role": "admin", "service": True}):
        with pytest.raises(AccountsError, match="admin"):
            store.list(actor)


def test_entries_older_than_30_days_are_hidden_and_dropped_on_next_submit(tmp_path):
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    store.submit("u", "n", "old")
    clock.now += fs.FEEDBACK_DAYS * 86400 + 1
    assert store.list(ADMIN) == []
    store.submit("u", "n", "new")
    stored = json.loads(store.path.read_text())
    assert [e["text"] for e in stored] == ["new"]


def test_entry_just_inside_the_horizon_is_kept(tmp_path):
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    store.submit("u", "n", "edge")
    clock.now += fs.FEEDBACK_DAYS * 86400 - 1
    assert len(store.list(ADMIN)) == 1


def test_purge_counts_dropped_entries_and_is_idempotent(tmp_path):
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    store.submit("u", "n", "a")
    store.submit("u", "n", "b")
    clock.now += fs.FEEDBACK_DAYS * 86400 + 1
    store.submit("u", "n", "c")
    clock.now += 5
    assert store.purge() == 0
    clock.now += fs.FEEDBACK_DAYS * 86400
    assert store.purge() == 1
    assert json.loads(store.path.read_text()) == []
    assert store.purge() == 0


def test_entry_cap_keeps_the_newest(tmp_path, monkeypatch):
    monkeypatch.setattr(fs, "FEEDBACK_MAX_ENTRIES", 3)
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    for i in range(5):
        clock.now += 1
        store.submit("u", "n", f"m{i}")
    assert [e["text"] for e in store.list(ADMIN)] == ["m4", "m3", "m2"]


def test_damaged_file_raises_and_is_not_overwritten(tmp_path):
    store = FeedbackStore(tmp_path)
    for damaged in ("{not json", '{"a": 1}'):
        store.path.write_text(damaged)
        with pytest.raises(AccountsError, match="damaged"):
            store.submit("u", "n", "hi")
        with pytest.raises(AccountsError, match="damaged"):
            store.purge()
        assert store.path.read_text() == damaged


def test_non_dict_rows_are_ignored(tmp_path):
    store = FeedbackStore(tmp_path)
    store.path.write_text(json.dumps(["junk", 3, {"id": "x", "time": 2**40, "text": "ok"}]))
    assert [e["id"] for e in store.list(ADMIN)] == ["x"]
