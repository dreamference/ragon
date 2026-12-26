"""Whether somebody can sign in to the public page at all (PW-4, PW-6, PW-53).

The accounts store keeps password hashes, which do not tell a password's length. So the admin who
turns the page on types the name and password of one account, and that account must pass the internet
sign-in's rule: a password of at least 12 characters, not a service account, not barred, and the
account that this node's `ragon web` serves (`LiveAccounts::grant` refuses every other one).
"""

import getpass
import json
import os
import sqlite3
import sys
from collections.abc import Callable
from pathlib import Path
from typing import Any, Final

from dreamference.accounts.accounts_store import PASSWORD_OK, AccountsStore
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_store import PublicWebStore

MIN_PASSWORD_CHARS: Final[int] = 12  # ragon-rs/web/src/public_signin.rs MIN_PASSWORD_CHARS
NOBODY: Final[str] = (
    "no account can sign in from the internet: one needs a password of at least "
    f"{MIN_PASSWORD_CHARS} characters and must not be barred (`ragon-admin web public allow <user>`)."
)
NONE_SERVED: Final[str] = (
    "this node's web page serves no account yet, so nobody could sign in from the internet: "
    "sign in on this node first with `ragon login`."
)
SERVED_CANNOT: Final[str] = (
    "the account this node's web page serves cannot sign in from the internet: it needs a password "
    "here and must not be barred (`ragon-admin web public allow <user>`)."
)
NO_TERMINAL: Final[str] = "an account's password has to be checked first, at a terminal."
NO_JSON: Final[object] = object()  # what `_json` answers for no file or no JSON; `null` is JSON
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

    @staticmethod
    def _json(path: Path) -> object:
        def refuse(constant: str) -> None:
            raise ValueError(constant)  # NaN and Infinity, which are no JSON for `ragon web`

        try:
            return json.loads(path.read_text(encoding="utf-8"), parse_constant=refuse)
        except (OSError, ValueError):
            return NO_JSON

    @classmethod
    def served_account(cls) -> str | None:
        """The id of the account `ragon web` serves here, read as `served_account_in` does.

        That is in ragon-rs/web/src/server.rs: `served-account.json`, else the active sign-in.
        A file that parses decides alone, also when it names nobody.
        """
        home = Path(os.environ.get("CODEX_HOME") or Path.home() / ".ragon")
        served = cls._json(home / "web" / "served-account.json")
        if served is not NO_JSON:
            found = served.get("user_id") if isinstance(served, dict) else None
        else:
            found = cls._json(home / "auth.json")
            active = found.get("active") if isinstance(found, dict) else None
            for key in ("entries", active, "tokens", "account_id"):
                found = found.get(key) if isinstance(found, dict) and isinstance(key, str) else None
        return found if isinstance(found, str) and found else None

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

    def _refusal(
        self, able: dict[str, dict[str, Any]], barred: set[str], served: str | None
    ) -> str | None:
        """Why nobody has to be asked; None when the served account may sign in."""
        if not able.keys() - barred:
            return NOBODY
        if served is None:
            return NONE_SERVED
        if served not in {able[key]["user_id"] for key in able.keys() - barred}:
            return SERVED_CANNOT
        return None if self._is_terminal() else NO_TERMINAL

    def _checked(self, accounts: AccountsStore, barred: set[str]) -> str | None:
        able = {
            PublicWebStore.internet_key(user["username"]): user
            for user in accounts.list_users()
            if user["has_password"] and not user["service"]
        }
        served = self.served_account()
        if refusal := self._refusal(able, barred, served):
            return refusal
        print("Sign in once here, to show that an account can use the page from the internet.")
        try:
            name = self._ask("Account: ").strip()
            password = self._ask_password("Password: ")
        except (EOFError, OSError, ValueError):
            return "no account was checked."
        user = able.get(PublicWebStore.internet_key(name))
        if user and user["user_id"] != served:
            only = next(user["username"] for user in able.values() if user["user_id"] == served)
            return f"this node's web page serves only the account {only}: sign in with that one."
        if not user or accounts.password_state(name, password) != PASSWORD_OK:
            return "that account and password cannot sign in from the internet."
        if len(password) < MIN_PASSWORD_CHARS:
            return (
                f"the password of {name} is shorter than {MIN_PASSWORD_CHARS} characters, so it "
                "cannot sign in from the internet: change it first."
            )
        return None


__all__ = ["PublicWebAccounts"]
