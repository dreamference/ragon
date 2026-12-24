"""Whether somebody can sign in to the public page at all (PW-4, PW-6, PW-53).

The accounts store keeps password hashes, which do not tell a password's length. So the admin who
turns the page on types the name and password of one account, and that account must pass the internet
sign-in's rule: a password of at least 12 characters, not a service account, not barred.
"""

import getpass
import sqlite3
import sys
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.accounts.accounts_store import PASSWORD_OK, AccountsStore
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_store import PublicWebStore

MIN_PASSWORD_CHARS: Final[int] = 12  # ragon-rs/web/src/public_signin.rs MIN_PASSWORD_CHARS
NOBODY: Final[str] = (
    "no account can sign in from the internet: one needs a password of at least "
    f"{MIN_PASSWORD_CHARS} characters and must not be barred (`ragon-admin web public allow <user>`)."
)
UNREADABLE: Final[str] = "the node's accounts cannot be read, so nobody may be able to sign in."


class PublicWebAccounts:
    """The check, on the node's own accounts."""

    def __init__(
        self,
        store: PublicWebStore,
        accounts: Path | None = None,
        ask: Callable[[str], str] = input,
        ask_password: Callable[[str], str] = getpass.getpass,
        is_terminal: Callable[[], bool] | None = None,
    ) -> None:
        """`ask`, `ask_password` and `is_terminal` are the seams the tests replace."""
        self.store = store
        self.path = accounts or AccountsStore.default_path()
        self._ask = ask
        self._ask_password = ask_password
        self._is_terminal = is_terminal or sys.stdin.isatty

    def problem(self) -> str | None:
        """Why nobody can be shown to sign in; None when the typed account can."""
        if not self.path.is_file():
            return NOBODY
        try:
            barred = set(self.store.denied())
            accounts = AccountsStore(self.path)
            try:
                return self._checked(accounts, barred)
            finally:
                accounts.db.close()
        except (OSError, sqlite3.Error, PublicRouteError):
            return UNREADABLE

    def _checked(self, accounts: AccountsStore, barred: set[str]) -> str | None:
        candidates = {
            PublicWebStore.internet_key(user["username"])
            for user in accounts.list_users()
            if user["has_password"] and not user["service"]
        } - barred
        if not candidates:
            return NOBODY
        if not self._is_terminal():
            return "an account's password has to be checked first, at a terminal."
        print("Sign in once here, to show that an account can use the page from the internet.")
        try:
            name = self._ask("Account: ").strip()
            password = self._ask_password("Password: ")
        except (EOFError, OSError, ValueError):
            return "no account was checked."
        known = PublicWebStore.internet_key(name) in candidates
        if not known or accounts.password_state(name, password) != PASSWORD_OK:
            return "that account and password cannot sign in from the internet."
        if len(password) < MIN_PASSWORD_CHARS:
            return (
                f"the password of {name} is shorter than {MIN_PASSWORD_CHARS} characters, so it "
                "cannot sign in from the internet: change it first."
            )
        return None


__all__ = ["PublicWebAccounts"]
