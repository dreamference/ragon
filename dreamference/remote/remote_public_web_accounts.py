"""Whether somebody can sign in to the public page at all (PW-4, PW-6, PW-53).

The accounts store keeps password hashes, which do not tell a password's length. So the admin who
turns the page on types the name and password of one account, and that account must pass the internet
sign-in's rule: a password of at least 12 characters, not a service account, not barred, and the
account that this node's `ragon web` serves (`LiveAccounts::grant` refuses every other one).
"""

import getpass
import json
import math
import os
import re
import sqlite3
import sys
from collections.abc import Callable
from pathlib import Path
from typing import Any, Final, TypeGuard

from dreamference.accounts.accounts_store import PASSWORD_OK, AccountsStore
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_store import PublicWebStore
from dreamference.remote.remote_record_error import RemoteRecordError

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
MAX_DEPTH: Final[int] = 64  # serde_json, `ragon web`'s reader, gives up at 128
MAX_BITS: Final[int] = 64  # it reads a longer whole number as a float, or not at all
MAX_DIGITS: Final[int] = 20  # of such a number, with its sign; Python itself refuses thousands
# A member serde_json keeps for its own use: with some of its features the object is another value.
SERDE_MEMBER: Final[str] = "$serde_json::private::"
ODD: Final[object] = object()  # stands for what the file says and a decoded value would not show
# A node's id, a host name or an address: nothing in it means anything in a JSON pointer.
PLAIN_ID: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9._:%-]+")
SURROGATE: Final[re.Pattern[str]] = re.compile("[\ud800-\udfff]")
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

    @classmethod
    def _plain(cls, value: object, depth: int = 0) -> bool:
        """Whether `ragon web` takes this for JSON too: it refuses what Python lets through here."""
        if value is ODD:
            return False
        if isinstance(value, dict | list):
            inner = [*value, *value.values()] if isinstance(value, dict) else value
            return depth < MAX_DEPTH and all(cls._plain(item, depth + 1) for item in inner)
        if isinstance(value, str):
            return SURROGATE.search(value) is None
        if isinstance(value, int):
            return value.bit_length() <= MAX_BITS
        return not isinstance(value, float) or math.isfinite(value)

    @classmethod
    def _json(cls, path: Path) -> object:
        """The file's JSON; `NO_JSON` where `ragon web` finds none either; None when that is unsure.

        Raises:
            RemoteRecordError: The file is there and could not be read now: `ragon web` may read it.
        """

        def refuse(constant: str) -> None:
            raise ValueError(constant)  # NaN and Infinity, which are no JSON for `ragon web`

        def members(pairs: list[tuple[str, Any]]) -> object:
            # Of a member given twice only the last is kept, and `ragon web` may refuse the first.
            found = dict(pairs)
            odd = len(found) != len(pairs) or any(key.startswith(SERDE_MEMBER) for key in found)
            return ODD if odd else found

        def whole(digits: str) -> object:
            return int(digits) if len(digits) <= MAX_DIGITS else ODD

        try:
            value = json.loads(
                path.read_text(encoding="utf-8"),
                parse_constant=refuse,
                parse_int=whole,
                object_pairs_hook=members,
            )
        except FileNotFoundError:
            return NO_JSON
        except OSError as error:
            reason = error.strerror or type(error).__name__
            raise RemoteRecordError(f"{path.name} cannot be read: {reason}") from error
        except ValueError:
            return NO_JSON
        except RecursionError:
            return None
        return value if cls._plain(value) else None

    @classmethod
    def served_account(cls) -> str | None:
        """The id of the account `ragon web` serves here; None for nobody or a state that is not plain.

        `ragon web` answers this in `served_account_in` (ragon-rs/web/src/server.rs):
        `served-account.json`, which decides alone when it parses, else the active sign-in, whose key
        it puts into a JSON pointer. An id with a character that means something there, or a file the
        two JSON readers may not agree on, is refused here instead of read by the same rules. Both
        are held to ragon-rs/web/vectors/served-account.json.

        Raises:
            RemoteRecordError: One of the two files is there and could not be read.
        """
        home = Path(os.environ.get("CODEX_HOME") or Path.home() / ".ragon")
        served = cls._json(home / "web" / "served-account.json")
        if served is not NO_JSON:
            found = served.get("user_id") if isinstance(served, dict) else None
        else:
            found = cls._json(home / "auth.json")
            active = found.get("active") if isinstance(found, dict) else None
            if not cls._plain_id(active):
                return None
            for key in ("entries", active, "tokens", "account_id"):
                found = found.get(key) if isinstance(found, dict) else None
        return found if cls._plain_id(found) else None

    @staticmethod
    def _plain_id(value: object) -> TypeGuard[str]:
        return isinstance(value, str) and PLAIN_ID.fullmatch(value) is not None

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
        except RemoteRecordError as error:
            return f"{error}, so the account this node's web page serves is not known."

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
