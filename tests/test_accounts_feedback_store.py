"""FeedbackStore: 30-day retention, the entry cap, purge and damage handling (no network)."""

import json

import pytest

from dreamference.accounts import accounts_feedback_store as store_module
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_feedback_store import FEEDBACK_DAYS, FEEDBACK_FILE, FeedbackStore

ADMIN = {"role": "admin"}
DAY = 86400.0


class Clock:
    def __init__(self, now: float = 10_000_000.0) -> None:
        self.now = now

    def __call__(self) -> float:
        return self.now


def test_submit_rejects_empty_blank_and_oversize_text(tmp_path):
    store = FeedbackStore(tmp_path)
    for text in ("", "   \n", None):
        with pytest.raises(AccountsError, match="empty"):
            store.submit("u1", "ann", text)
    with pytest.raises(AccountsError, match="too large"):
        store.submit("u1", "ann", "é" * (store_module.FEEDBACK_LIMIT // 2 + 1))
    assert not (tmp_path / FEEDBACK_FILE).exists()


def test_list_is_admin_only_and_newest_first(tmp_path):
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    store.submit("u1", "ann", "first")
    clock.now += 5
    store.submit("u2", "kim", "second")
    assert [e["text"] for e in store.list(ADMIN)] == ["second", "first"]
    for actor in (None, {}, {"role": "member"}, {"role": "admin", "service": True}):
        with pytest.raises(AccountsError):
            store.list(actor)


def test_entries_older_than_the_horizon_are_hidden_and_purged(tmp_path):
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    store.submit("u1", "ann", "old")
    clock.now += FEEDBACK_DAYS * DAY - 1
    store.submit("u2", "kim", "recent")
    assert len(store.list(ADMIN)) == 2
    clock.now += 2
    assert [e["text"] for e in store.list(ADMIN)] == ["recent"]
    assert store.purge() == 1
    assert len(json.loads((tmp_path / FEEDBACK_FILE).read_text())) == 1
    assert store.purge() == 0


def test_submit_caps_the_stored_entries(tmp_path, monkeypatch):
    monkeypatch.setattr(store_module, "FEEDBACK_MAX_ENTRIES", 3)
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    for i in range(5):
        clock.now += 1
        store.submit("u1", "ann", f"n{i}")
    assert [e["text"] for e in store.list(ADMIN)] == ["n4", "n3", "n2"]


def test_a_damaged_file_raises_and_is_left_alone(tmp_path):
    path = tmp_path / FEEDBACK_FILE
    for damaged in ("{not json", '{"a": 1}', "null"):
        path.write_text(damaged)
        store = FeedbackStore(tmp_path)
        with pytest.raises(AccountsError, match="damaged"):
            store.submit("u1", "ann", "hi")
        with pytest.raises(AccountsError, match="damaged"):
            store.purge()
        assert path.read_text() == damaged


def test_non_dict_rows_are_dropped_by_purge(tmp_path):
    clock = Clock()
    (tmp_path / FEEDBACK_FILE).write_text(json.dumps(["junk", {"id": "x", "time": clock.now, "text": "ok"}]))
    store = FeedbackStore(tmp_path, clock)
    assert store.purge() == 1
    assert [e["id"] for e in store.list(ADMIN)] == ["x"]
