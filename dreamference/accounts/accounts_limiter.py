"""Lockout and rate limits of the primary's sign-in entry points (enterprise auth spec §6.1).

One limiter in the accounts service counts by source and by account. Everything is in memory
and a restart resets it. A `*_wait` method answers how many seconds the caller must wait, 0
when it may go on, and audits each refusal with a reason code only.
"""

import math
import threading
import time
from collections import OrderedDict
from collections.abc import Callable
from typing import Final

from dreamference.accounts.accounts_source import LOCAL_SOURCE
from dreamference.accounts.accounts_tally import Tally

PASSWORD_FAILURES: Final[int] = 10
PASSWORD_WINDOW_S: Final[int] = 600
PASSWORD_BLOCK_S: Final[int] = 900
# The slow limit per account across addresses (browser sign-in): more than this many failures from
# non-loopback sources within the window lock the account for them until the window passes.
PASSWORD_GLOBAL_FAILURES: Final[int] = 50
PASSWORD_GLOBAL_WINDOW_S: Final[int] = 3600
ACCOUNT_FAILURES: Final[int] = 5
ACCOUNT_LOCK_S: Final[int] = 900
ACCOUNT_LOCK_MAX_S: Final[int] = 4 * 3600
SIGNUP_PER_SOURCE: Final[int] = 5
SIGNUP_PER_PRIMARY: Final[int] = 30
SIGNUP_WINDOW_S: Final[int] = 3600
CODE_FAILURES: Final[int] = 10
CODE_WINDOW_S: Final[int] = 600
CODE_BLOCK_S: Final[int] = 900
ATTEMPTS_PER_REQUEST: Final[int] = 5
ENTERPRISE_PER_SOURCE: Final[int] = 30
ENTERPRISE_WINDOW_S: Final[int] = 60
DEVICE_STARTS_PER_SOURCE: Final[int] = 30
DEVICE_START_WINDOW_S: Final[int] = 60
# The most sources or account names remembered in one table; the least recently used go first.
TABLE_LIMIT: Final[int] = 10_000

LOCKED: Final[str] = "locked"
RATE_LIMITED: Final[str] = "rate-limited"
DEVICE: Final[str] = "device"
PAIRING: Final[str] = "pairing"

Audit = Callable[[str, str, str, str], None]


class AccountsLimiter:
    """Counters of failures and requests, by source and by account."""

    def __init__(
        self,
        audit: Audit,
        clock: Callable[[], float] = time.monotonic,
        unlocks: Callable[[str], int] | None = None,
        lock_note: Callable[[str, int], None] | None = None,
    ) -> None:
        """Starts with empty counters.

        Args:
            audit: The accounts journal, `(event, username, client, result)`.
            clock: Seconds, monotonic; tests pass their own.
            unlocks: How many times an operator has unlocked an account name; a change clears its
                lock (`ragon-admin accounts unlock` runs in another process).
            lock_note: Told an account name and the seconds it is locked for (0: not locked);
                Admin reads the note, because these counters live only in this process.
        """
        self.audit = audit
        self.clock = clock
        self.unlocks = unlocks or (lambda name: 0)
        self.lock_note = lock_note or (lambda name, seconds: None)
        self.lock = threading.Lock()
        self.passwords: OrderedDict[str, Tally] = OrderedDict()
        self.accounts: OrderedDict[str, Tally] = OrderedDict()
        self.codes: OrderedDict[str, Tally] = OrderedDict()
        self.signups: OrderedDict[str, Tally] = OrderedDict()
        self.enterprise: OrderedDict[str, Tally] = OrderedDict()
        self.device_starts: OrderedDict[str, Tally] = OrderedDict()
        self.all_signups = Tally()

    # ----- the tables ---------------------------------------------------------------------

    def _tally(self, table: OrderedDict[str, Tally], key: str) -> Tally:
        """The row of `key`, made if missing; a full table drops an unblocked, old row."""
        row = table.get(key)
        if row is None:
            if len(table) >= TABLE_LIMIT:
                now = self.clock()
                old = next((k for k, v in table.items() if v.until <= now), next(iter(table)))
                del table[old]
            row = table[key] = Tally()
        table.move_to_end(key)
        return row

    def _left(self, row: Tally | None) -> int:
        """Whole seconds left of a row's block, 0 when it has none."""
        if row is None:
            return 0
        return max(0, math.ceil(row.until - self.clock()))

    def _recent(self, row: Tally, window: int) -> int:
        """Drops the times older than `window` and answers how many remain."""
        floor = self.clock() - window
        while row.times and row.times[0] <= floor:
            row.times.popleft()
        return len(row.times)

    def _window_wait(self, row: Tally, limit: int, window: int) -> int:
        """Seconds until a sliding window of `limit` has room again."""
        if self._recent(row, window) < limit:
            return 0
        return max(1, math.ceil(row.times[0] + window - self.clock()))

    def _block(self, row: Tally, limit: int, window: int, block: int) -> None:
        """Counts one failure; the `limit`th within `window` blocks the row for `block`."""
        row.times.append(self.clock())
        if self._recent(row, window) >= limit:
            row.until = self.clock() + block
            row.times.clear()

    def _account(self, name: str) -> Tally:
        """The account's row, cleared first when an operator unlocked it."""
        row = self._tally(self.accounts, name)
        unlocked = self.unlocks(name)
        if unlocked != row.unlocked:
            row = self.accounts[name] = Tally(unlocked=unlocked)
        return row

    # ----- password grant and web sign-in -------------------------------------------------

    def password_wait(self, source: str, username: str) -> int:
        """Whether this source may try this account's password now.

        The primary's own loopback is never refused.
        """
        if source == LOCAL_SOURCE:
            return 0
        name = username.lower()
        with self.lock:
            blocked = self._left(self.passwords.get(source))
            locked = self._left(self._account(name)) if name in self.accounts else 0
        if locked:
            self.audit("signin", username, "-", LOCKED)
        elif blocked:
            self.audit("signin", username, "-", RATE_LIMITED)
        return max(blocked, locked)

    def password_failed(self, source: str, username: str) -> None:
        """Counts a wrong password (or unknown name) against its source and account."""
        if source == LOCAL_SOURCE:
            return
        name = username.lower()
        locked_for = 0
        with self.lock:
            self._block(
                self._tally(self.passwords, source),
                PASSWORD_FAILURES,
                PASSWORD_WINDOW_S,
                PASSWORD_BLOCK_S,
            )
            row = self._account(name)
            row.failures += 1
            if row.failures >= ACCOUNT_FAILURES:
                lasts = min(ACCOUNT_LOCK_S * 2**row.level, ACCOUNT_LOCK_MAX_S)
                row.until = self.clock() + lasts
                row.failures = 0
                row.level = min(row.level + 1, ACCOUNT_LOCK_MAX_S // ACCOUNT_LOCK_S)
                locked_for = lasts
        if locked_for:
            self.lock_note(name, locked_for)

    def password_succeeded(self, username: str) -> None:
        """A successful sign-in clears the account's count, lock and doubling."""
        with self.lock:
            had = self.accounts.pop(username.lower(), None) is not None
        if had:
            self.lock_note(username.lower(), 0)

    def locks(self) -> dict[str, int]:
        """The locked account names and the seconds each lock has left (Admin shows them)."""
        with self.lock:
            names = list(self.accounts)
            found = {name: self._left(self._account(name)) for name in names}
        return {name: left for name, left in found.items() if left}

    def unlock(self, username: str) -> None:
        """Clears the account's lock and counts (the Admin action, in this process)."""
        with self.lock:
            self.accounts.pop(username.lower(), None)
        self.lock_note(username.lower(), 0)

    # ----- account creation ---------------------------------------------------------------

    def signup_wait(self, source: str) -> int:
        """Admits and counts one account creation: 5 an hour per source, 30 for the primary."""
        with self.lock:
            row = self._tally(self.signups, source)
            wait = max(
                self._window_wait(row, SIGNUP_PER_SOURCE, SIGNUP_WINDOW_S),
                self._window_wait(self.all_signups, SIGNUP_PER_PRIMARY, SIGNUP_WINDOW_S),
            )
            if not wait:
                row.times.append(self.clock())
                self.all_signups.times.append(self.clock())
        if wait:
            self.audit("create", "-", "-", RATE_LIMITED)
        return wait

    # ----- device codes and pairing codes -------------------------------------------------

    def device_start_wait(self, source: str) -> int:
        """Admits and counts one new device sign-in: 30 a minute per source, as a company start.

        Anyone who reaches the gate may ask for a code, and each is held for its lifetime.
        """
        with self.lock:
            row = self._tally(self.device_starts, source)
            wait = self._window_wait(row, DEVICE_STARTS_PER_SOURCE, DEVICE_START_WINDOW_S)
            if not wait:
                row.times.append(self.clock())
        if wait:
            self.audit(DEVICE, "-", "-", RATE_LIMITED)
        return wait

    def code_wait(self, source: str, kind: str) -> int:
        """Whether this source may try a user code (`DEVICE`) or pairing code (`PAIRING`)."""
        with self.lock:
            row = self.codes.get(f"{kind}\0{source}")
            if kind == PAIRING:  # no block: refused while the window holds ten failures
                wait = self._window_wait(row, CODE_FAILURES, CODE_WINDOW_S) if row else 0
            else:
                wait = self._left(row)
        if wait:
            self.audit(kind, "-", "-", RATE_LIMITED)
        return wait

    def code_failed(self, source: str, kind: str) -> None:
        """Counts a wrong code; the tenth user code in ten minutes blocks the source."""
        with self.lock:
            row = self._tally(self.codes, f"{kind}\0{source}")
            if kind == PAIRING:
                row.times.append(self.clock())
            else:
                self._block(row, CODE_FAILURES, CODE_WINDOW_S, CODE_BLOCK_S)

    # ----- enterprise sign-in (row EA1 calls this) ----------------------------------------

    def enterprise_wait(self, source: str) -> int:
        """Admits and counts one sign-in start or callback: 30 a minute per source."""
        with self.lock:
            row = self._tally(self.enterprise, source)
            wait = self._window_wait(row, ENTERPRISE_PER_SOURCE, ENTERPRISE_WINDOW_S)
            if not wait:
                row.times.append(self.clock())
        if wait:
            self.audit("oidc", "-", "-", RATE_LIMITED)
        return wait
