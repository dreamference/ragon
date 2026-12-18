"""Tests for the enterprise enforcement mode change."""

import sqlite3
from types import SimpleNamespace
from typing import Any
from unittest.mock import MagicMock

import pytest

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_mode_change import (
    ACKNOWLEDGE_TEXT,
    AUDIT_EVENT,
    AccountsEnterpriseModeChange,
)


def make(mode: str = "off", config: Any = None, blockers: Any = (), rev: int | None = None):
    """Builds a change over an in-memory database and mocked collaborators."""
    db = sqlite3.connect(":memory:")
    db.execute("CREATE TABLE enterprise_state (name TEXT PRIMARY KEY, value TEXT)")
    db.execute("CREATE TABLE enterprise_transactions (ticket_hash TEXT)")
    db.execute("CREATE TABLE enterprise_handoffs (x TEXT)")
    if rev is not None:
        db.execute("INSERT INTO enterprise_state VALUES ('policy_revision', ?)", (str(rev),))
    state = SimpleNamespace(
        db=db,
        accounts=SimpleNamespace(db=db, audit=MagicMock()),
        mode=lambda: mode,
        config=lambda slot: config,
        clock=lambda: 12.5,
    )
    preview = MagicMock()
    preview.preview.return_value = {"blockers": list(blockers)}
    return AccountsEnterpriseModeChange(state, preview), state, db  # type: ignore[arg-type]


def test_bad_mode_is_refused() -> None:
    change, _, _ = make()
    with pytest.raises(EnterpriseError, match="The mode is one of"):
        change.change("bogus", "node-a", True, "cli")


def test_same_mode_changes_nothing() -> None:
    change, state, _ = make(mode="optional", config={"x": 1}, rev=3)
    result = change.change("optional", "node-a", False, "cli")
    assert result == {
        "mode": "optional",
        "previous": "optional",
        "revision": 3,
        "changed": False,
        "cancelled": 0,
    }
    state.accounts.audit.assert_not_called()


def test_missing_provider_revision_blocks_step_up() -> None:
    change, _, _ = make(mode="off", config=None)
    with pytest.raises(EnterpriseError, match="sso test"):
        change.change("optional", "node-a", False, "cli")


def test_required_needs_activation_conditions() -> None:
    change, _, _ = make(mode="optional", config={}, blockers=[{"text": "No admin."}])
    with pytest.raises(EnterpriseError, match="No admin"):
        change.change("required", "node-a", False, "cli")


def test_step_up_bumps_revision_and_audits() -> None:
    change, state, db = make(mode="off", config={}, rev=1)
    result = change.change("required", "node-a", False, "admin-api")
    assert result["changed"] and result["revision"] == 2 and result["cancelled"] == 0
    assert db.execute("SELECT value FROM enterprise_state WHERE name='mode'").fetchone() == (
        "required",
    )
    state.accounts.audit.assert_called_once_with(
        AUDIT_EVENT, "node-a", "admin-api", "mode-required-from-off-rev-2-cancelled-0"
    )


def test_step_down_needs_acknowledgement() -> None:
    change, state, _ = make(mode="required", config={})
    with pytest.raises(EnterpriseError, match="Acknowledge"):
        change.change("optional", "node-a", False, "cli")
    assert ACKNOWLEDGE_TEXT["off"] != ACKNOWLEDGE_TEXT["optional"]
    state.accounts.audit.assert_not_called()


def test_step_down_cancels_sign_ins_and_skips_missing_tables() -> None:
    change, _, db = make(mode="required", config={})
    db.execute("INSERT INTO enterprise_transactions VALUES (NULL)")
    db.execute("INSERT INTO enterprise_transactions VALUES ('t')")
    db.execute("INSERT INTO enterprise_handoffs VALUES ('h')")
    result = change.change("off", "node-a", True, "cli")
    assert result["cancelled"] == 2 and result["previous"] == "required"
    assert db.execute("SELECT COUNT(*) FROM enterprise_transactions").fetchone() == (1,)
    stepped = db.execute("SELECT value FROM enterprise_state WHERE value = '12.5'").fetchone()
    assert stepped == ("12.5",)


def test_has_table() -> None:
    change, _, _ = make()
    assert change.has_table("enterprise_handoffs")
    assert not change.has_table("enterprise_pending")
