"""Unit tests for primary feedback persistence, validation, and bounds (RS-4)."""

import json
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
from dreamference.accounts.accounts_remote_io import NOT_ADMIN

ADMIN_ACTOR = {"role": "admin"}
DAY_SECONDS = 86400


def test_empty_store_reads_empty_and_purge_is_noop(tmp_path: Path) -> None:
    store = FeedbackStore(tmp_path, clock=lambda: 1000.0)
    assert store.list(ADMIN_ACTOR) == []
    assert store.purge() == 0
    assert not (tmp_path / FEEDBACK_FILE).exists()


def test_submit_persists_and_lists_newest_first(tmp_path: Path) -> None:
    now = [1000.0]
    store = FeedbackStore(tmp_path, clock=lambda: now[0])
    first_id = store.submit("uid-1", "acct-1", "first note")
    now[0] = 2000.0
    second_id = store.submit("uid-2", "acct-2", "second note")
    assert len(first_id) == 16 and first_id != second_id
    entries = FeedbackStore(tmp_path, clock=lambda: now[0]).list(ADMIN_ACTOR)
    assert [entry["id"] for entry in entries] == [second_id, first_id]
    assert entries[0] == {
        "id": second_id,
        "time": 2000.0,
        "user_id": "uid-2",
        "username": "acct-2",
        "text": "second note",
    }
    assert entries[1]["user_id"] == "uid-1" and entries[1]["text"] == "first note"


@pytest.mark.parametrize("actor", [None, {}, {"role": "user"}, {"role": "admin", "service": True}])
def test_list_refuses_non_admin_and_service_actors(
    tmp_path: Path, actor: dict[str, object] | None
) -> None:
    store = FeedbackStore(tmp_path, clock=lambda: 1000.0)
    with pytest.raises(AccountsError, match=NOT_ADMIN):
        store.list(actor)


@pytest.mark.parametrize("bad_text", ["", "   \t\n  ", None, 123])
def test_submit_rejects_empty_or_non_string_feedback(tmp_path: Path, bad_text: object) -> None:
    store = FeedbackStore(tmp_path, clock=lambda: 1000.0)
    with pytest.raises(AccountsError, match="Feedback is empty"):
        store.submit("uid-1", "acct-1", bad_text)
    assert not (tmp_path / FEEDBACK_FILE).exists()


def test_submit_enforces_utf8_byte_limit(tmp_path: Path) -> None:
    store = FeedbackStore(tmp_path, clock=lambda: 1000.0)
    entry_id = store.submit("uid-1", "acct-1", "a" * FEEDBACK_LIMIT)
    assert store.list(ADMIN_ACTOR)[0]["id"] == entry_id
    for oversized in ("a" * (FEEDBACK_LIMIT + 1), "\u00e9" * (FEEDBACK_LIMIT // 2 + 1)):
        with pytest.raises(AccountsError, match="Feedback is too large"):
            store.submit("uid-1", "acct-1", oversized)
    assert len(store.list(ADMIN_ACTOR)) == 1


def test_retention_horizon_and_purge_drop_expired_and_non_dict_entries(tmp_path: Path) -> None:
    base_time = 100_000_000.0
    cutoff = base_time - FEEDBACK_DAYS * DAY_SECONDS
    raw_entries = [
        {"id": "old", "time": cutoff - 1.0, "user_id": "uid-1", "username": "acct-1", "text": "x"},
        {"id": "edge", "time": cutoff, "user_id": "uid-1", "username": "acct-1", "text": "y"},
        {"id": "kept", "time": cutoff + 1.0, "user_id": "uid-2", "username": "acct-2", "text": "z"},
        "stray-item",
    ]
    path = tmp_path / FEEDBACK_FILE
    path.write_text(json.dumps(raw_entries), encoding="utf-8")
    store = FeedbackStore(tmp_path, clock=lambda: base_time)
    assert [entry["id"] for entry in store.list(ADMIN_ACTOR)] == ["kept"]
    assert store.purge() == 3 and store.purge() == 0
    assert json.loads(path.read_text(encoding="utf-8")) == [raw_entries[2]]


def test_submit_caps_stored_entries_at_max(tmp_path: Path) -> None:
    now = 50_000_000.0
    row = {"user_id": "uid-1", "username": "acct-1", "text": "item"}
    seeded = [
        {"id": f"id-{i}", "time": now - FEEDBACK_MAX_ENTRIES + i, **row}
        for i in range(FEEDBACK_MAX_ENTRIES)
    ]
    (tmp_path / FEEDBACK_FILE).write_text(json.dumps(seeded), encoding="utf-8")
    store = FeedbackStore(tmp_path, clock=lambda: now + 10.0)
    newest_id = store.submit("uid-2", "acct-2", "latest")
    kept = store.list(ADMIN_ACTOR)
    assert len(kept) == FEEDBACK_MAX_ENTRIES
    assert kept[0]["id"] == newest_id and kept[-1]["id"] == "id-1"


@pytest.mark.parametrize("payload", [b"", b"{broken", b"null", b'{"not": "list"}', b"42"])
def test_corrupt_or_non_list_file_raises_without_overwriting(
    tmp_path: Path, payload: bytes
) -> None:
    path = tmp_path / FEEDBACK_FILE
    path.write_bytes(payload)
    store = FeedbackStore(tmp_path, clock=lambda: 1000.0)
    for call in (
        lambda: store.list(ADMIN_ACTOR),
        lambda: store.submit("uid-1", "acct-1", "note"),
        store.purge,
    ):
        with pytest.raises(AccountsError, match="damaged"):
            call()
    assert path.read_bytes() == payload
