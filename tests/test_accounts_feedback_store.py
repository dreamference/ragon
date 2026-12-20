"""The primary's feedback store: admin-only reads, 30-day retention, size limits, damage kept."""

import json
from pathlib import Path

import pytest

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_feedback_store import (
    FEEDBACK_FILE,
    FEEDBACK_LIMIT,
    FEEDBACK_MAX_ENTRIES,
    FeedbackStore,
)
from dreamference.accounts.accounts_remote_io import NOT_ADMIN
from dreamference.accounts.accounts_store import ROLE_ADMIN

ADMIN = {"role": ROLE_ADMIN}


class Clock:
    def __init__(self, now: float = 1_000_000_000.0) -> None:
        self.now = now

    def __call__(self) -> float:
        return self.now


def test_submit_then_admin_lists_newest_first(tmp_path: Path) -> None:
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    first = store.submit("u1", "ann", "one")
    clock.now += 10
    second = store.submit("u2", "bob", "two")
    assert first != second
    assert [e["id"] for e in store.list(ADMIN)] == [second, first]


@pytest.mark.parametrize(
    "actor",
    [None, {}, {"role": "member"}, {"role": ROLE_ADMIN, "service": True}],
)
def test_list_refuses_everyone_but_a_person_admin(tmp_path: Path, actor: dict | None) -> None:
    store = FeedbackStore(tmp_path)
    store.submit("u1", "ann", "hello")
    with pytest.raises(AccountsError, match=NOT_ADMIN):
        store.list(actor)


@pytest.mark.parametrize("text", ["", "   \n", None, 5])
def test_submit_refuses_empty_or_non_text(tmp_path: Path, text: object) -> None:
    store = FeedbackStore(tmp_path)
    with pytest.raises(AccountsError, match="empty"):
        store.submit("u1", "ann", text)  # type: ignore[arg-type]
    assert not (tmp_path / FEEDBACK_FILE).exists()


def test_submit_limit_counts_bytes_not_characters(tmp_path: Path) -> None:
    store = FeedbackStore(tmp_path)
    store.submit("u1", "ann", "a" * FEEDBACK_LIMIT)
    with pytest.raises(AccountsError, match="too large"):
        store.submit("u1", "ann", "a" * FEEDBACK_LIMIT + "b")
    with pytest.raises(AccountsError, match="too large"):
        store.submit("u1", "ann", "é" * (FEEDBACK_LIMIT // 2 + 1))


THIRTY_DAYS = 30 * 86400  # Q2 of the remote-sessions spec, not read from production


def test_entries_older_than_the_horizon_are_hidden_and_purged(tmp_path: Path) -> None:
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    store.submit("u1", "ann", "old")
    clock.now += THIRTY_DAYS - 1
    store.submit("u2", "bob", "mid")
    assert len(store.list(ADMIN)) == 2
    clock.now += 2
    assert [e["text"] for e in store.list(ADMIN)] == ["mid"]
    assert len(json.loads((tmp_path / FEEDBACK_FILE).read_text())) == 2
    assert store.purge() == 1
    assert len(json.loads((tmp_path / FEEDBACK_FILE).read_text())) == 1
    assert store.purge() == 0


def test_submit_keeps_at_most_the_entry_cap(tmp_path: Path) -> None:
    clock = Clock()
    rows = [
        {"id": str(i), "time": clock.now + i, "user_id": "u", "username": "n", "text": "t"}
        for i in range(FEEDBACK_MAX_ENTRIES)
    ]
    (tmp_path / FEEDBACK_FILE).write_text(json.dumps(rows))
    clock.now += FEEDBACK_MAX_ENTRIES
    store = FeedbackStore(tmp_path, clock)
    new_id = store.submit("u", "n", "latest")
    kept = json.loads((tmp_path / FEEDBACK_FILE).read_text())
    assert len(kept) == FEEDBACK_MAX_ENTRIES
    assert kept[-1]["id"] == new_id
    assert kept[0]["id"] == "1"


def test_damaged_file_raises_and_is_not_overwritten(tmp_path: Path) -> None:
    path = tmp_path / FEEDBACK_FILE
    path.write_text('{"not": "a list"}')
    store = FeedbackStore(tmp_path)
    with pytest.raises(AccountsError, match="damaged"):
        store.submit("u", "n", "x")
    with pytest.raises(AccountsError, match="damaged"):
        store.purge()
    assert path.read_text() == '{"not": "a list"}'


def test_non_dict_and_untimed_rows_are_dropped(tmp_path: Path) -> None:
    clock = Clock()
    rows = ["junk", 3, {"id": "no-time", "text": "x"}, {"id": "ok", "time": clock.now, "text": "y"}]
    (tmp_path / FEEDBACK_FILE).write_text(json.dumps(rows))
    store = FeedbackStore(tmp_path, clock)
    assert [e["id"] for e in store.list(ADMIN)] == ["ok"]
    assert store.purge() == 3
