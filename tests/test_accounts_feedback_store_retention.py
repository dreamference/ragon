"""FeedbackStore (RS-4): 30-day retention, admin-only reads, entry cap, damage never overwritten."""

import json

import pytest

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_feedback_store import (
    FEEDBACK_DAYS,
    FEEDBACK_LIMIT,
    FEEDBACK_MAX_ENTRIES,
    FeedbackStore,
)
from dreamference.accounts.accounts_remote_io import NOT_ADMIN

ADMIN = {"role": "admin"}


class Clock:
    def __init__(self, now: float = 1_000_000_000.0) -> None:
        self.now = now

    def __call__(self) -> float:
        return self.now


def make(tmp_path):
    clock = Clock()
    return FeedbackStore(tmp_path, clock), clock


def test_submit_returns_an_id_and_admin_lists_newest_first(tmp_path):
    store, clock = make(tmp_path)
    first = store.submit("u1", "ann", "one")
    clock.now += 10
    second = store.submit("u2", "bob", "two")
    assert first != second
    listed = store.list(ADMIN)
    assert [e["id"] for e in listed] == [second, first]
    assert listed[0]["username"] == "bob" and listed[0]["text"] == "two"


@pytest.mark.parametrize("actor", [None, {}, {"role": "user"}, {"role": "admin", "service": True}])
def test_list_refuses_everyone_but_a_person_admin(tmp_path, actor):
    store, _ = make(tmp_path)
    store.submit("u1", "ann", "hello")
    with pytest.raises(AccountsError) as error:
        store.list(actor)
    assert str(error.value) == NOT_ADMIN


@pytest.mark.parametrize("text", ["", "   \n", None, 5])
def test_submit_refuses_empty_or_non_text(tmp_path, text):
    store, _ = make(tmp_path)
    with pytest.raises(AccountsError, match="empty"):
        store.submit("u1", "ann", text)


def test_submit_limit_counts_bytes_not_characters(tmp_path):
    store, _ = make(tmp_path)
    store.submit("u1", "ann", "x" * FEEDBACK_LIMIT)
    # Two bytes per character: half the limit plus one character is over it.
    with pytest.raises(AccountsError, match="too large"):
        store.submit("u1", "ann", "é" * (FEEDBACK_LIMIT // 2 + 1))


def test_entries_older_than_thirty_days_are_hidden_and_purged(tmp_path):
    store, clock = make(tmp_path)
    store.submit("u1", "ann", "old")
    clock.now += (FEEDBACK_DAYS * 86400) - 5
    kept = store.submit("u2", "bob", "recent")
    assert len(store.list(ADMIN)) == 2
    clock.now += 10
    assert [e["id"] for e in store.list(ADMIN)] == [kept]
    assert len(json.loads(store.path.read_text())) == 2
    assert store.purge() == 1
    assert len(json.loads(store.path.read_text())) == 1
    assert store.purge() == 0


def test_submit_drops_expired_entries_when_writing(tmp_path):
    store, clock = make(tmp_path)
    store.submit("u1", "ann", "old")
    clock.now += FEEDBACK_DAYS * 86400 + 1
    store.submit("u2", "bob", "new")
    assert [e["text"] for e in json.loads(store.path.read_text())] == ["new"]


def test_the_oldest_entries_go_at_the_cap(tmp_path):
    store, clock = make(tmp_path)
    rows = [
        {"id": str(i), "time": clock.now + i, "user_id": "u", "username": "u", "text": "t"}
        for i in range(FEEDBACK_MAX_ENTRIES)
    ]
    store.path.write_text(json.dumps(rows))
    clock.now += FEEDBACK_MAX_ENTRIES
    store.submit("u", "u", "last")
    stored = json.loads(store.path.read_text())
    assert len(stored) == FEEDBACK_MAX_ENTRIES
    assert stored[0]["id"] == "1" and stored[-1]["text"] == "last"


@pytest.mark.parametrize("content", ["{not json", '{"a": 1}'])
def test_damaged_state_raises_and_is_left_untouched(tmp_path, content):
    store, _ = make(tmp_path)
    store.path.write_text(content)
    with pytest.raises(AccountsError, match="damaged"):
        store.submit("u1", "ann", "x")
    with pytest.raises(AccountsError, match="damaged"):
        store.purge()
    assert store.path.read_text() == content


def test_non_dict_rows_are_ignored(tmp_path):
    store, clock = make(tmp_path)
    store.path.write_text(json.dumps(["junk", 3, {"id": "a", "time": clock.now, "text": "ok"}]))
    assert [e["id"] for e in store.list(ADMIN)] == ["a"]
    assert store.purge() == 2
