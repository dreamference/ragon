"""RS-4 feedback store: size limits, 30-day horizon, admin-only listing, damaged state."""

import json
import os
from pathlib import Path

import pytest

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_feedback_store import (
    FEEDBACK_DAYS,
    FEEDBACK_FILE,
    FEEDBACK_LIMIT,
    FEEDBACK_MAX_ENTRIES,
    FeedbackStore,
)
from dreamference.accounts.accounts_remote_io import ROLE_ADMIN

DAY = 86400.0
ADMIN = {"role": ROLE_ADMIN}


class Clock:
    """A settable clock."""

    def __init__(self, now: float = 10_000_000.0) -> None:
        self.now = now

    def __call__(self) -> float:
        return self.now


def make(tmp_path: Path) -> tuple[FeedbackStore, Clock]:
    clock = Clock()
    return FeedbackStore(tmp_path, clock), clock


def test_submit_rejects_empty_and_blank_text(tmp_path: Path) -> None:
    store, _ = make(tmp_path)
    for text in ("", "   \n\t"):
        with pytest.raises(AccountsError, match="empty"):
            store.submit("u1", "ann", text)
    assert not (tmp_path / FEEDBACK_FILE).exists()


def test_submit_limit_counts_bytes_not_characters(tmp_path: Path) -> None:
    store, _ = make(tmp_path)
    store.submit("u1", "ann", "a" * FEEDBACK_LIMIT)
    # Half as many characters as the limit, but two bytes each: over the limit.
    with pytest.raises(AccountsError, match="too large"):
        store.submit("u1", "ann", "é" * (FEEDBACK_LIMIT // 2 + 1))
    assert len(store.list(ADMIN)) == 1


def test_list_is_admin_only_and_service_accounts_are_refused(tmp_path: Path) -> None:
    store, _ = make(tmp_path)
    store.submit("u1", "ann", "hello")
    for actor in (None, {}, {"role": "user"}, {"role": ROLE_ADMIN, "service": True}):
        with pytest.raises(AccountsError):
            store.list(actor)
    assert [e["text"] for e in store.list(ADMIN)] == ["hello"]


def test_list_is_newest_first_and_hides_entries_past_30_days(tmp_path: Path) -> None:
    store, clock = make(tmp_path)
    store.submit("u1", "ann", "old")
    clock.now += (FEEDBACK_DAYS - 1) * DAY
    store.submit("u2", "bob", "mid")
    clock.now += 2 * DAY  # "old" is now 31 days old
    store.submit("u3", "cy", "new")
    assert [e["text"] for e in store.list(ADMIN)] == ["new", "mid"]


def test_entry_exactly_30_days_old_is_dropped(tmp_path: Path) -> None:
    store, clock = make(tmp_path)
    store.submit("u1", "ann", "edge")
    clock.now += FEEDBACK_DAYS * DAY
    assert store.list(ADMIN) == []


def test_purge_removes_old_entries_and_counts_them(tmp_path: Path) -> None:
    store, clock = make(tmp_path)
    rows = [
        {"id": "a", "time": clock.now - 40 * DAY, "user_id": "u", "username": "n", "text": "a"},
        {"id": "b", "time": clock.now - 31 * DAY, "user_id": "u", "username": "n", "text": "b"},
        {"id": "c", "time": clock.now - DAY, "user_id": "u", "username": "n", "text": "c"},
    ]
    (tmp_path / FEEDBACK_FILE).write_text(json.dumps(rows))
    assert store.purge() == 2
    stored = json.loads((tmp_path / FEEDBACK_FILE).read_text())
    assert [e["text"] for e in stored] == ["c"]
    assert store.purge() == 0


def test_submit_drops_expired_entries_from_the_file(tmp_path: Path) -> None:
    store, clock = make(tmp_path)
    store.submit("u1", "ann", "old")
    clock.now += 40 * DAY
    store.submit("u1", "ann", "new")
    stored = json.loads((tmp_path / FEEDBACK_FILE).read_text())
    assert [e["text"] for e in stored] == ["new"]


def test_purge_on_missing_file_is_zero_and_creates_nothing(tmp_path: Path) -> None:
    store, _ = make(tmp_path)
    assert store.purge() == 0
    assert not (tmp_path / FEEDBACK_FILE).exists()


def test_entries_cap_keeps_the_newest(tmp_path: Path) -> None:
    store, clock = make(tmp_path)
    path = tmp_path / FEEDBACK_FILE
    seed = [
        {"id": str(i), "time": clock.now - 1000 + i, "user_id": "u", "username": "n", "text": str(i)}
        for i in range(FEEDBACK_MAX_ENTRIES)
    ]
    path.write_text(json.dumps(seed))
    store.submit("u9", "zed", "last")
    stored = json.loads(path.read_text())
    assert len(stored) == FEEDBACK_MAX_ENTRIES
    assert stored[0]["text"] == "1"  # the oldest went
    assert stored[-1]["text"] == "last"


@pytest.mark.parametrize("content", ["{not json", '{"a": 1}', '"text"'])
def test_damaged_state_raises_and_is_never_overwritten(tmp_path: Path, content: str) -> None:
    store, _ = make(tmp_path)
    path = tmp_path / FEEDBACK_FILE
    path.write_text(content)
    with pytest.raises(AccountsError):
        store.submit("u1", "ann", "hello")
    with pytest.raises(AccountsError):
        store.list(ADMIN)
    with pytest.raises(AccountsError):
        store.purge()
    assert path.read_text() == content


def test_non_dict_and_untimed_entries_are_ignored_on_read(tmp_path: Path) -> None:
    store, clock = make(tmp_path)
    good = {"id": "g", "time": clock.now, "user_id": "u", "username": "n", "text": "ok"}
    (tmp_path / FEEDBACK_FILE).write_text(json.dumps([1, "x", {"text": "no time"}, good]))
    assert [e["id"] for e in store.list(ADMIN)] == ["g"]
    assert store.purge() == 3


def test_submit_returns_distinct_ids_and_records_the_sender(tmp_path: Path) -> None:
    store, _ = make(tmp_path)
    first = store.submit("u1", "ann", "x")
    second = store.submit("u2", "bob", "y")
    assert first != second
    by_id = {e["id"]: e for e in store.list(ADMIN)}
    assert by_id[first]["username"] == "ann"
    assert by_id[second]["user_id"] == "u2"


@pytest.mark.skipif(os.name == "nt", reason="symlinks need privileges on Windows")
def test_symlinked_state_file_is_refused(tmp_path: Path) -> None:
    store, _ = make(tmp_path)
    target = tmp_path / "elsewhere.json"
    target.write_text("[]")
    (tmp_path / FEEDBACK_FILE).symlink_to(target)
    with pytest.raises(AccountsError):
        store.list(ADMIN)
