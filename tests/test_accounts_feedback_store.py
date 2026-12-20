"""FeedbackStore: retention, cap, admin-only listing and damaged-file refusal."""

import json

import pytest

from dreamference.accounts import accounts_feedback_store as fs
from dreamference.accounts.accounts_error import AccountsError

DAY = 86400.0
ADMIN = {"role": "admin"}


class Clock:
    def __init__(self, now: float = 1_000_000_000.0) -> None:
        self.now = now

    def __call__(self) -> float:
        return self.now


def test_submit_rejects_empty_and_oversized_text(tmp_path):
    store = fs.FeedbackStore(tmp_path, Clock())
    for bad in ("", "   \n", None):
        with pytest.raises(AccountsError, match="empty"):
            store.submit("u1", "ann", bad)
    with pytest.raises(AccountsError, match="too large"):
        store.submit("u1", "ann", "x" * (fs.FEEDBACK_LIMIT + 1))
    assert not (tmp_path / fs.FEEDBACK_FILE).exists()
    assert store.submit("u1", "ann", "x" * fs.FEEDBACK_LIMIT)


def test_list_is_admin_only_and_newest_first(tmp_path):
    clock = Clock()
    store = fs.FeedbackStore(tmp_path, clock)
    first = store.submit("u1", "ann", "one")
    clock.now += 10
    second = store.submit("u2", "bob", "two")
    for actor in (None, {}, {"role": "user"}, {"role": "admin", "service": True}):
        with pytest.raises(AccountsError):
            store.list(actor)
    assert [e["id"] for e in store.list(ADMIN)] == [second, first]


def test_entries_older_than_thirty_days_are_hidden_and_purged(tmp_path):
    clock = Clock()
    store = fs.FeedbackStore(tmp_path, clock)
    store.submit("u1", "ann", "old")
    clock.now += fs.FEEDBACK_DAYS * DAY + 1
    fresh = store.submit("u2", "bob", "new")
    assert [e["id"] for e in store.list(ADMIN)] == [fresh]
    stored = json.loads((tmp_path / fs.FEEDBACK_FILE).read_text())
    assert [e["id"] for e in stored] == [fresh]  # submit itself dropped the old one
    clock.now += fs.FEEDBACK_DAYS * DAY + 1
    assert store.purge() == 1
    assert store.purge() == 0
    assert store.list(ADMIN) == []


def test_entry_cap_keeps_the_newest(tmp_path, monkeypatch):
    monkeypatch.setattr(fs, "FEEDBACK_MAX_ENTRIES", 3)
    clock = Clock()
    store = fs.FeedbackStore(tmp_path, clock)
    ids = []
    for n in range(5):
        clock.now += 1
        ids.append(store.submit("u", "ann", f"m{n}"))
    assert [e["id"] for e in store.list(ADMIN)] == ids[:1:-1]


def test_damaged_file_raises_and_is_not_overwritten(tmp_path):
    path = tmp_path / fs.FEEDBACK_FILE
    store = fs.FeedbackStore(tmp_path, Clock())
    for damage in ("{not json", '{"a": 1}'):
        path.write_text(damage)
        with pytest.raises(AccountsError):
            store.submit("u", "ann", "hello")
        with pytest.raises(AccountsError):
            store.purge()
        assert path.read_text() == damage
