"""The operator's unlock counts and lock notes (enterprise auth spec §6.1)."""

import secrets
from typing import Final

import pytest

from dreamference.accounts.accounts_store import AccountsStore
from dreamference.accounts.accounts_unlocks import AccountsUnlocks

PASSWORD: Final[str] = secrets.token_urlsafe(12)
NOW: Final[float] = 1_000_000.0


def advance(monkeypatch, seconds: int) -> None:
    """Pins the unlock clock at 1,000,000 + `seconds`."""
    monkeypatch.setattr("dreamference.accounts.accounts_unlocks.time.time", lambda: NOW + seconds)


@pytest.fixture
def lines():
    return []


@pytest.fixture
def store(tmp_path, lines, monkeypatch):
    made = AccountsStore(tmp_path / "accounts.db", "node-a", audit_sink=lines.append)
    made.create_user("t-alice", PASSWORD)
    made.create_user("t-bob", PASSWORD)
    advance(monkeypatch, 0)
    return made


def test_record_grants_accumulate_case_insensitively(store, lines):
    unlocks = AccountsUnlocks(store)

    assert unlocks.count("t-alice") == 0
    unlocks.record("t-alice")
    unlocks.record("T-ALICE")

    assert unlocks.count("t-alice") == 2
    assert "user=t-alice event=unlock client=cli result=ok" in lines


def test_locked_for_reports_whole_seconds(store, monkeypatch):
    unlocks = AccountsUnlocks(store)

    assert unlocks.locked_for("t-alice") == 0
    unlocks.note_lock("t-alice", 900)
    assert unlocks.locked_for("t-alice") == 900
    assert unlocks.locked_for("T-ALICE") == 900


def test_expired_notes_are_pruned_and_cleared_notes_do_not_return(store, monkeypatch):
    unlocks = AccountsUnlocks(store)

    unlocks.note_lock("t-alice", 300)
    advance(monkeypatch, 300)
    assert unlocks.locked_for("t-alice") == 0, "an expired note is 0 at the deadline"
    unlocks.note_lock("t-bob", 600)

    assert unlocks.locked_for("t-alice") == 0, "the stale note is pruned by the new note"
    assert unlocks.locked_for("t-bob") == 600
    unlocks.note_lock("t-bob", 0)
    assert unlocks.locked_for("t-bob") == 0, "a zero note clears the lock"


def test_notes_are_written_only_for_live_person_accounts(store, monkeypatch):
    unlocks = AccountsUnlocks(store)

    store.ensure_service_account("12345678" * 4)
    service_name = store.service_name("12345678" * 4)
    unlocks.note_lock(service_name, 300)
    assert unlocks.locked_for(service_name) == 0, "a service account is not noted"
    unlocks.note_lock("nobody", 300)
    assert unlocks.locked_for("nobody") == 0, "an invented name writes nothing"

    store.remove_user("t-bob")
    unlocks.note_lock("t-bob", 300)
    assert unlocks.locked_for("t-bob") == 0, "a removed account is not noted"


def test_reset_locks_forgets_every_note(store, monkeypatch):
    unlocks = AccountsUnlocks(store)

    unlocks.note_lock("t-alice", 300)
    unlocks.note_lock("t-bob", 600)
    unlocks.reset_locks()

    assert (unlocks.locked_for("t-alice"), unlocks.locked_for("t-bob")) == (0, 0)
