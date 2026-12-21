"""FeedbackStore: size limit, 30-day retention, entry cap, damage handling, admin-only listing."""

import json

import pytest

from dreamference.accounts import accounts_feedback_store as module
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_feedback_store import FeedbackStore
from dreamference.accounts.accounts_remote_io import NOT_ADMIN

ADMIN = {"role": "admin"}
DAY = 86400.0
RETENTION_DAYS = 30  # fixed by specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md, not read from production


class Clock:
    """A settable clock."""

    def __init__(self, now: float = 1_000_000_000.0) -> None:
        self.now = now

    def __call__(self) -> float:
        return self.now


def test_blank_and_oversize_text_is_refused_and_nothing_is_written(tmp_path):
    store = FeedbackStore(tmp_path)
    for text in ("", "  \n ", None):
        with pytest.raises(AccountsError, match="empty"):
            store.submit("u1", "ann", text)  # type: ignore[arg-type]
    with pytest.raises(AccountsError, match="too large"):
        store.submit("u1", "ann", "x" * (module.FEEDBACK_LIMIT + 1))
    assert not store.path.exists()
    # The limit counts bytes, not characters: two-byte characters overflow at half the length.
    with pytest.raises(AccountsError, match="too large"):
        store.submit("u1", "ann", "é" * (module.FEEDBACK_LIMIT // 2 + 1))
    store.submit("u1", "ann", "x" * module.FEEDBACK_LIMIT)


def test_listing_is_admin_only_and_newest_first(tmp_path):
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    for name in ("first", "second", "third"):
        store.submit("u1", "ann", name)
        clock.now += 10
    assert [e["text"] for e in store.list(ADMIN)] == ["third", "second", "first"]
    for actor in (None, {}, {"role": "member"}, {"role": "admin", "service": True}):
        with pytest.raises(AccountsError, match=NOT_ADMIN):
            store.list(actor)


def test_entries_expire_after_the_retention_window_and_purge_counts_them(tmp_path):
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    store.submit("u1", "ann", "old")
    clock.now += RETENTION_DAYS * DAY - 60
    store.submit("u1", "ann", "recent")
    assert [e["text"] for e in store.list(ADMIN)] == ["recent", "old"]
    clock.now += 120
    assert [e["text"] for e in store.list(ADMIN)] == ["recent"]
    assert len(json.loads(store.path.read_text())) == 2
    assert store.purge() == 1
    assert [e["text"] for e in json.loads(store.path.read_text())] == ["recent"]
    assert store.purge() == 0


def test_submit_keeps_at_most_the_entry_cap_dropping_the_oldest(tmp_path, monkeypatch):
    monkeypatch.setattr(module, "FEEDBACK_MAX_ENTRIES", 3)
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    for i in range(5):
        store.submit("u1", "ann", f"n{i}")
        clock.now += 1
    assert [e["text"] for e in store.list(ADMIN)] == ["n4", "n3", "n2"]


def test_submit_returns_the_stored_id_and_the_submitter(tmp_path):
    store = FeedbackStore(tmp_path)
    first = store.submit("u7", "kim", "hello")
    second = store.submit("u7", "kim", "hello")
    assert first != second
    stored = {e["id"]: e for e in store.list(ADMIN)}
    assert stored[first]["user_id"] == "u7" and stored[first]["username"] == "kim"


@pytest.mark.parametrize("content", ["{not json", '{"a": 1}', '"text"'])
def test_a_damaged_file_raises_and_is_never_overwritten(tmp_path, content):
    store = FeedbackStore(tmp_path)
    store.path.write_text(content)
    with pytest.raises(AccountsError, match="damaged"):
        store.submit("u1", "ann", "hello")
    with pytest.raises(AccountsError, match="damaged"):
        store.purge()
    assert store.path.read_text() == content


def test_non_dict_and_timeless_entries_are_ignored_not_fatal(tmp_path):
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    store.path.write_text(json.dumps(["junk", 5, {"text": "no time"}, {"time": clock.now, "text": "ok"}]))
    assert [e["text"] for e in store.list(ADMIN)] == ["ok"]
    assert store.purge() == 3
