"""The feedback store: kept 30 days, admin-readable, damage never overwritten (RS-4)."""

import json

import pytest

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_feedback_store import (
    FEEDBACK_DAYS,
    FEEDBACK_FILE,
    FEEDBACK_LIMIT,
    FEEDBACK_MAX_ENTRIES,
    FeedbackStore,
)

DAY = 86400
ADMIN = {"role": "admin"}


class Clock:
    def __init__(self, now: float = 1_000_000_000.0) -> None:
        self.now = now

    def __call__(self) -> float:
        return self.now


def test_submit_rejects_empty_and_oversized_text(tmp_path):
    store = FeedbackStore(tmp_path)
    with pytest.raises(AccountsError, match="empty"):
        store.submit("u1", "ann", "   ")
    with pytest.raises(AccountsError, match="too large"):
        store.submit("u1", "ann", "x" * (FEEDBACK_LIMIT + 1))
    assert not (tmp_path / FEEDBACK_FILE).exists()


def test_only_an_admin_person_can_list(tmp_path):
    store = FeedbackStore(tmp_path)
    store.submit("u1", "ann", "hello")
    for actor in (None, {}, {"role": "member"}, {"role": "admin", "service": True}):
        with pytest.raises(AccountsError):
            store.list(actor)
    assert [e["text"] for e in store.list(ADMIN)] == ["hello"]


def test_list_is_newest_first_and_hides_entries_past_30_days(tmp_path):
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    store.submit("u1", "ann", "old")
    clock.now += (FEEDBACK_DAYS - 1) * DAY
    store.submit("u2", "bob", "new")
    assert [e["text"] for e in store.list(ADMIN)] == ["new", "old"]
    clock.now += 2 * DAY
    assert [e["text"] for e in store.list(ADMIN)] == ["new"]


def test_purge_drops_only_expired_entries_and_counts_them(tmp_path):
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    old = {"id": "a", "time": clock.now - FEEDBACK_DAYS * DAY - 1, "text": "old"}
    new = {"id": "b", "time": clock.now, "text": "new"}
    (tmp_path / FEEDBACK_FILE).write_text(json.dumps([old, new]))
    assert store.purge() == 1
    stored = json.loads((tmp_path / FEEDBACK_FILE).read_text())
    assert [e["text"] for e in stored] == ["new"]
    assert store.purge() == 0


def test_a_damaged_file_raises_and_is_left_untouched(tmp_path):
    path = tmp_path / FEEDBACK_FILE
    path.write_text('{"not": "a list"}')
    store = FeedbackStore(tmp_path)
    with pytest.raises(AccountsError):
        store.submit("u1", "ann", "hello")
    with pytest.raises(AccountsError):
        store.purge()
    assert path.read_text() == '{"not": "a list"}'


def test_the_file_is_capped_at_the_entry_limit(tmp_path):
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    seed = [
        {"id": str(i), "time": clock.now, "user_id": "u", "username": "u", "text": f"t{i}"}
        for i in range(FEEDBACK_MAX_ENTRIES)
    ]
    (tmp_path / FEEDBACK_FILE).write_text(json.dumps(seed))
    store.submit("u1", "ann", "last")
    stored = json.loads((tmp_path / FEEDBACK_FILE).read_text())
    assert len(stored) == FEEDBACK_MAX_ENTRIES
    assert stored[-1]["text"] == "last"
    assert stored[0]["text"] == "t1"


def test_submit_itself_drops_expired_entries(tmp_path):
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    store.submit("u1", "ann", "old")
    clock.now += FEEDBACK_DAYS * DAY + 1
    store.submit("u2", "bob", "new")
    stored = json.loads((tmp_path / FEEDBACK_FILE).read_text())
    assert [e["text"] for e in stored] == ["new"]
