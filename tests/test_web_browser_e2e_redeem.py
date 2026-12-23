"""Tests for the browser E2E Accounts invite-redemption and store-probe helper."""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path
from typing import Final

from dreamference.accounts.accounts_store import AccountsStore
from dreamference.accounts.invites import AccountsInvites

ROOT: Final[Path] = Path(__file__).resolve().parents[1]
HELPER: Final[Path] = ROOT / "scripts" / "qa" / "web_browser_e2e_redeem.py"


def test_redeem_helper_creates_and_verifies_invited_account(tmp_path: Path) -> None:
    """Redeeming an issued invite persists the new user and ``--check`` reads it back."""
    store_path = tmp_path / "accounts.db"
    store = AccountsStore(store_path, primary_name="box")
    try:
        store.create_user("root", "root-first-password")
        issued = AccountsInvites(store).issue(admin="root", role="user", expires=3600)
    finally:
        store.db.close()

    missing = subprocess.run(
        [sys.executable, "-I", str(HELPER), "--check", str(store_path), str(ROOT), "newbie"],
        check=False,
        capture_output=True,
        text=True,
    )
    assert missing.returncode == 1

    redeemed = subprocess.run(
        [
            sys.executable,
            "-I",
            str(HELPER),
            str(store_path),
            str(ROOT),
            str(issued["code"]),
            "newbie",
            "newbie-first-password",
        ],
        check=True,
        capture_output=True,
        text=True,
    )
    payload = json.loads(redeemed.stdout)
    assert payload["username"] == "newbie"
    assert payload["user_id"]

    checked = subprocess.run(
        [sys.executable, "-I", str(HELPER), "--check", str(store_path), str(ROOT), "newbie"],
        check=True,
        capture_output=True,
        text=True,
    )
    assert json.loads(checked.stdout) == {
        "user_id": payload["user_id"],
        "username": "newbie",
        "role": "user",
    }
