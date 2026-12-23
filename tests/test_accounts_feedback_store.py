"""FeedbackStore: retention, cap, admin-only listing, damaged state (no network)."""

import json
import os
import stat

import pytest

from dreamference.accounts import accounts_feedback_store as fs
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_feedback_store import FeedbackStore
from dreamference.accounts.accounts_remote_io import NOT_ADMIN

ADMIN = {"role": "admin", "service": False}
MEMBER = {"role": "member", "service": False}
SERVICE = {"role": "admin", "service": True}
DAY = 86400.0


class Clock:
    """A settable clock."""

    def __init__(self, now: float = 1_000_000_000.0) -> None:
        self.now = now

    def __call__(self) -> float:
        return self.now


def test_submit_keeps_the_entry_and_lists_newest_first(tmp_path):
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    first = store.submit("u1", "kim", "one")
    clock.now += 10
    second = store.submit("u2", "lee", "two")
    assert first != second
    entries = store.list(ADMIN)
    assert [e["id"] for e in entries] == [second, first]
    assert entries[0]["username"] == "lee" and entries[0]["text"] == "two"
    if os.name != "nt":
        assert stat.S_IMODE((tmp_path / fs.FEEDBACK_FILE).stat().st_mode) == 0o600


@pytest.mark.parametrize("actor", [None, {}, MEMBER, SERVICE])
def test_only_a_person_admin_may_list(tmp_path, actor):
    store = FeedbackStore(tmp_path)
    store.submit("u1", "kim", "hello")
    with pytest.raises(AccountsError, match=NOT_ADMIN):
        store.list(actor)


@pytest.mark.parametrize("text", ["", "   \n", None, 5])
def test_empty_or_non_text_feedback_is_refused(tmp_path, text):
    with pytest.raises(AccountsError, match="empty"):
        FeedbackStore(tmp_path).submit("u1", "kim", text)
    assert not (tmp_path / fs.FEEDBACK_FILE).exists()


def test_the_size_limit_counts_bytes_not_characters(tmp_path):
    store = FeedbackStore(tmp_path)
    store.submit("u1", "kim", "a" * fs.FEEDBACK_LIMIT)
    with pytest.raises(AccountsError, match="too large"):
        store.submit("u1", "kim", "é" * (fs.FEEDBACK_LIMIT // 2 + 1))


def test_entries_older_than_thirty_days_are_hidden_and_dropped_by_the_next_submit(tmp_path):
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    store.submit("u1", "kim", "old")
    assert fs.FEEDBACK_DAYS == 30
    clock.now += 30 * DAY - 1
    assert [e["text"] for e in store.list(ADMIN)] == ["old"]
    clock.now += 2
    assert store.list(ADMIN) == []
    store.submit("u1", "kim", "new")
    stored = json.loads((tmp_path / fs.FEEDBACK_FILE).read_text())
    assert [e["text"] for e in stored] == ["new"]


def test_purge_counts_what_it_drops_and_leaves_the_rest(tmp_path):
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    assert store.purge() == 0
    store.submit("u1", "kim", "old1")
    store.submit("u1", "kim", "old2")
    clock.now += 20 * DAY
    store.submit("u1", "kim", "mid")
    clock.now += 15 * DAY
    assert store.purge() == 2
    assert [e["text"] for e in store.list(ADMIN)] == ["mid"]
    assert store.purge() == 0


def test_the_file_never_holds_more_than_the_cap(tmp_path, monkeypatch):
    monkeypatch.setattr(fs, "FEEDBACK_MAX_ENTRIES", 3)
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    for i in range(5):
        clock.now += 1
        store.submit("u1", "kim", f"n{i}")
    assert [e["text"] for e in store.list(ADMIN)] == ["n4", "n3", "n2"]
    stored = json.loads((tmp_path / fs.FEEDBACK_FILE).read_text())
    assert sorted(e["text"] for e in stored) == ["n2", "n3", "n4"]


@pytest.mark.parametrize("content", ["{not json", '{"a": 1}', "5"])
def test_damaged_state_raises_and_is_not_overwritten(tmp_path, content):
    path = tmp_path / fs.FEEDBACK_FILE
    path.write_text(content)
    store = FeedbackStore(tmp_path)
    with pytest.raises(AccountsError, match="damaged"):
        store.submit("u1", "kim", "x")
    with pytest.raises(AccountsError, match="damaged"):
        store.purge()
    assert path.read_text() == content


def test_non_dict_rows_are_skipped_and_purged(tmp_path):
    clock = Clock()
    path = tmp_path / fs.FEEDBACK_FILE
    path.write_text(json.dumps(["junk", 3, {"id": "a", "time": clock.now, "text": "ok"}]))
    store = FeedbackStore(tmp_path, clock)
    assert [e["id"] for e in store.list(ADMIN)] == ["a"]
    assert store.purge() == 2


def test_purging_the_last_entries_leaves_an_empty_list_on_disk(tmp_path):
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    store.submit("u1", "kim", "a")
    store.submit("u1", "kim", "b")
    clock.now += fs.FEEDBACK_DAYS * DAY + 1
    assert store.purge() == 2
    assert json.loads(store.path.read_text()) == []
    assert store.purge() == 0


def test_an_entry_exactly_thirty_days_old_is_gone(tmp_path):
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    store.submit("u1", "kim", "edge")
    clock.now += fs.FEEDBACK_DAYS * DAY
    assert store.list(ADMIN) == []
    assert store.purge() == 1


def test_purge_with_no_file_creates_none(tmp_path):
    store = FeedbackStore(tmp_path)
    assert store.purge() == 0
    assert not store.path.exists()


@pytest.mark.skipif(os.name == "nt", reason="making a symlink needs a privilege on Windows")
@pytest.mark.parametrize("target", ["[]", None], ids=["to a list", "dangling"])
def test_a_symlinked_store_is_refused_and_left_alone(tmp_path, target):
    elsewhere = tmp_path / "elsewhere.json"
    if target is not None:
        elsewhere.write_text(target)
    store = FeedbackStore(tmp_path)
    store.path.symlink_to(elsewhere)
    for call in (lambda: store.submit("u1", "kim", "x"), lambda: store.list(ADMIN), store.purge):
        with pytest.raises(AccountsError, match="damaged"):
            call()
    assert store.path.is_symlink()
    assert (elsewhere.read_text() if elsewhere.exists() else None) == target
