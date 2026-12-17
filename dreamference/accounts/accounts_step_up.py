"""Step-up: the admin types the password again (ADMIN_UI §3.5, §10).

The accounts service only checks the password and counts the failures; the primary's `ragon web`
turns a good check into a token bound to the user, the action, the inputs and the node. The counting
lives here, beside the password hashes, so a caller that skips the web server and asks this service
directly is slowed the same way: five wrong passwords within ten minutes lock step-up for the
account for ten minutes.
"""

import time
from collections.abc import Callable
from typing import Final

from dreamference.accounts.accounts_store import (
    PASSWORD_EMPTY,
    PASSWORD_NONE,
    PASSWORD_OK,
    AccountsStore,
)

MAX_FAILURES: Final[int] = 5
WINDOW_S: Final[int] = 10 * 60
LOCK_S: Final[int] = 10 * 60

OK: Final[str] = "ok"
WRONG: Final[str] = "wrong"
LOCKED: Final[str] = "locked"
NO_PASSWORD: Final[str] = "no_password"
MUST_CHANGE: Final[str] = "must_change"
CHANGE_TEXT: Final[str] = (
    "Your password is below the policy: sign in again and choose a new one before Admin opens."
)

# The words shown to a person; kept in one place so the translation table can take them in one step.
TEXT: Final[dict[str, str]] = {
    "accounts.stepUp.wrong": "The password is wrong.",
    "accounts.stepUp.locked": "Too many wrong passwords. Try again in ten minutes.",
    "accounts.stepUp.noPassword": "Set a password for your account first.",
    "accounts.stepUp.notForKeys": "An API key has no password to type again.",
}


class AccountsStepUp:
    """Checks the password typed again and locks after five failures."""

    def __init__(
        self,
        store: AccountsStore,
        clock: Callable[[], float] = time.time,
        log: Callable[[str], None] | None = None,
    ) -> None:
        """Keeps the failure counts in memory (a restart forgives, as the audit still has them).

        Args:
            store: The accounts store whose hashes are checked.
            clock: Seconds since the epoch; a test moves it.
            log: Receives the audit lines of a lock.
        """
        self.store = store
        self.clock = clock
        self.log = log or (lambda _line: None)
        self.failures: dict[str, list[float]] = {}
        self.locked_until: dict[str, float] = {}

    def locked(self, username: str) -> bool:
        """Whether step-up is locked for the account now."""
        until = self.locked_until.get(username.lower())
        if until is None:
            return False
        if self.clock() >= until:
            del self.locked_until[username.lower()]
            self.failures.pop(username.lower(), None)
            return False
        return True

    def has_password(self, username: str) -> bool:
        """Whether the account has a password a step-up can check."""
        state = self.store.password_state(username, "\0")
        return state not in (PASSWORD_EMPTY, PASSWORD_NONE)

    def has_credential(self, username: str) -> bool:
        """Whether the account has any password, the empty one included."""
        return self.store.password_state(username, "\0") != PASSWORD_NONE

    def check(self, username: str, password: str) -> str:
        """Checks the typed password.

        Args:
            username: The signed-in admin.
            password: What they typed.

        Returns:
            str: `ok`, `wrong`, `locked` (nothing was checked) or `no_password` (the account has
                none, and an empty answer is refused too).
        """
        key = username.lower()
        if self.locked(username):
            return LOCKED
        state = self.store.password_state(username, password)
        if state in (PASSWORD_EMPTY, PASSWORD_NONE):
            return NO_PASSWORD
        if state == PASSWORD_OK and password:
            if self.store.policy.admin_must_change(username, password):
                return MUST_CHANGE
            self.failures.pop(key, None)
            self.store.audit("stepup", username, "ragon", "ok")
            return OK
        now = self.clock()
        recent = [at for at in self.failures.get(key, []) if now - at < WINDOW_S]
        recent.append(now)
        self.failures[key] = recent
        self.store.audit("stepup", username, "ragon", "invalid_grant")
        if len(recent) >= MAX_FAILURES:
            self.locked_until[key] = now + LOCK_S
            self.store.audit("stepup", username, "ragon", "locked")
            self.log(f"step-up locked for {username} for {LOCK_S // 60} minutes")
        return WRONG
