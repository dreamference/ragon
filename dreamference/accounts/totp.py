"""The second sign-in step of an admin: an authenticator app's code (ADMIN_UI §8.1, RQ-36.1, RQ-36.2).

An admin may add an authenticator app (RFC 6238: SHA-1, six digits, 30-second steps) on the
Account page; Admin mode over the remote access overlay then asks for its code after the password,
and refuses an admin who has none (the primary's `ragon web` decides "over the overlay" from the
connection, never from a header). On the LAN the step stays optional.

Enrolment has two phases: the secret is made and shown, and it counts only after a first good code.
That code's confirmation also gives the one printed set of recovery codes (answer 36: more than one
set waits for 3.0), each good once. A code is accepted one step either side of now, and never again
once used: the last accepted step is kept and any code at or before it is refused. Five wrong codes
within ten minutes lock the check for ten minutes, as step-up does. The secret and the codes are
never written to an audit line or a log.
"""

import base64
import hashlib
import hmac
import secrets
import struct
import threading
import time
import urllib.parse
from collections.abc import Callable
from typing import Final

from dreamference.accounts.accounts_store import AccountsStore

SECRET_BYTES: Final[int] = 20
DIGITS: Final[int] = 6
STEP_S: Final[int] = 30
# How many steps either side of now a code may come from (clock drift of the phone).
DRIFT_STEPS: Final[int] = 1
RECOVERY_CODES: Final[int] = 10
RECOVERY_LENGTH: Final[int] = 10
MAX_FAILURES: Final[int] = 5
WINDOW_S: Final[int] = 10 * 60
LOCK_S: Final[int] = 10 * 60
ISSUER: Final[str] = "Ragon"
# What a typed code may carry besides its letters and digits.
CODE_SEPARATORS: Final[str] = " -\t"

OK: Final[str] = "ok"
WRONG: Final[str] = "wrong"
LOCKED: Final[str] = "locked"
NOT_ENROLLED: Final[str] = "not_enrolled"

SCHEMA: Final[str] = """
CREATE TABLE IF NOT EXISTS second_step (
    user_id TEXT PRIMARY KEY,
    secret TEXT NOT NULL,
    confirmed INTEGER NOT NULL DEFAULT 0,
    last_step INTEGER NOT NULL DEFAULT -1,
    created REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS second_step_recovery (
    user_id TEXT NOT NULL,
    code_hash TEXT NOT NULL,
    used REAL,
    PRIMARY KEY (user_id, code_hash)
);
"""

# The words shown to a person; kept in one place so the translation table can take them in one step.
TEXT: Final[dict[str, str]] = {
    "accounts.secondStep.wrong": "That code is not right, or it was used already.",
    "accounts.secondStep.locked": "Too many wrong codes. Try again in ten minutes.",
    "accounts.secondStep.notEnrolled": "No authenticator app is set up for this account.",
    "accounts.secondStep.enrolled": "An authenticator app is set up already. Remove it first.",
    "accounts.secondStep.adminsOnly": "The second sign-in step is for admins signed in with a password.",
}


class Totp:
    """Enrols, checks and removes an admin's authenticator app."""

    def __init__(
        self,
        store: AccountsStore,
        clock: Callable[[], float] = time.time,
        log: Callable[[str], None] | None = None,
    ) -> None:
        """Adds the tables to the accounts store; failure counts stay in memory.

        Args:
            store: The accounts store whose database keeps the secrets.
            clock: Seconds since the epoch; a test moves it.
            log: Receives the line of a lock.
        """
        self.store = store
        self.clock = clock
        self.log = log or (lambda _line: None)
        self.failures: dict[str, list[float]] = {}
        self.locked_until: dict[str, float] = {}
        self.guard = threading.Lock()
        store.db.executescript(SCHEMA)
        store.db.commit()

    @classmethod
    def new_secret(cls) -> str:
        """A new random secret, base32 without padding (what authenticator apps read)."""
        return base64.b32encode(secrets.token_bytes(SECRET_BYTES)).decode().rstrip("=")

    @classmethod
    def code_at(cls, secret: str, counter: int, digits: int = DIGITS, digest: str = "sha1") -> str:
        """The RFC 4226 code of a base32 secret at a counter.

        Args:
            secret: The base32 secret (padding optional, any case).
            counter: The step number (the time divided by the step length).
            digits: How many digits the code has.
            digest: The HMAC hash (`sha1` for authenticator apps; the RFC vectors use others too).

        Returns:
            str: The code, zero-padded.
        """
        key = base64.b32decode(secret.upper() + "=" * (-len(secret) % 8))
        mac = hmac.new(key, struct.pack(">Q", counter), digest).digest()
        offset = mac[-1] & 0x0F
        number = struct.unpack(">I", mac[offset : offset + 4])[0] & 0x7FFFFFFF
        return str(number % 10**digits).zfill(digits)

    @classmethod
    def uri(cls, secret: str, account: str, issuer: str = ISSUER) -> str:
        """The `otpauth://` link an authenticator app scans as a QR code."""
        label = urllib.parse.quote(f"{issuer}:{account}")
        query = urllib.parse.urlencode(
            {
                "secret": secret,
                "issuer": issuer,
                "algorithm": "SHA1",
                "digits": DIGITS,
                "period": STEP_S,
            }
        )
        return f"otpauth://totp/{label}?{query}"

    @classmethod
    def hash_recovery(cls, code: str) -> str:
        """The stored form of a recovery code: its normalised text, hashed."""
        return hashlib.sha256(cls.normalise(code).encode()).hexdigest()

    @classmethod
    def normalise(cls, code: str) -> str:
        """A typed code without spaces and dashes, in capitals."""
        return "".join(char for char in code.upper() if char not in CODE_SEPARATORS)

    def enrolled(self, user_id: str) -> bool:
        """Whether the account has a confirmed authenticator app."""
        row = self.store.db.execute(
            "SELECT confirmed FROM second_step WHERE user_id = ?", (user_id,)
        ).fetchone()
        return bool(row and row["confirmed"])

    def recovery_left(self, user_id: str) -> int:
        """How many recovery codes are still unused."""
        row = self.store.db.execute(
            "SELECT COUNT(*) AS n FROM second_step_recovery WHERE user_id = ? AND used IS NULL",
            (user_id,),
        ).fetchone()
        return int(row["n"])

    def locked(self, user_id: str) -> bool:
        """Whether the code check is locked for the account now."""
        until = self.locked_until.get(user_id)
        if until is None:
            return False
        if self.clock() >= until:
            del self.locked_until[user_id]
            self.failures.pop(user_id, None)
            return False
        return True

    def begin(self, user_id: str, username: str) -> dict[str, str] | None:
        """Makes a new secret for an account with no confirmed one (replacing a pending one).

        Args:
            user_id: The account's id.
            username: Its name, shown in the app.

        Returns:
            dict[str, str] | None: `secret` and `uri` to show once, or None when the account has
                a confirmed authenticator already.
        """
        with self.guard:
            if self.enrolled(user_id):
                return None
            secret = self.new_secret()
            self.store.db.execute(
                "INSERT OR REPLACE INTO second_step (user_id, secret, confirmed, last_step, created)"
                " VALUES (?, ?, 0, -1, ?)",
                (user_id, secret, self.clock()),
            )
            self.store.db.commit()
        self.store.audit("second_step_begin", username, "ragon", "ok")
        return {"secret": secret, "uri": self.uri(secret, username)}

    def confirm(self, user_id: str, username: str, code: str) -> tuple[str, list[str]]:
        """Confirms a pending secret with its first code, and makes the recovery codes.

        Args:
            user_id: The account's id.
            username: Its name, for the audit line.
            code: The six digits the app shows.

        Returns:
            tuple[str, list[str]]: `ok` with the recovery codes to show once, or `wrong`,
                `locked` or `not_enrolled` (nothing pending) with an empty list.
        """
        with self.guard:
            if self.locked(user_id):
                return LOCKED, []
            row = self.store.db.execute(
                "SELECT secret, confirmed FROM second_step WHERE user_id = ?", (user_id,)
            ).fetchone()
            if row is None or row["confirmed"]:
                return NOT_ENROLLED, []
            step = self.matching_step(row["secret"], code, -1)
            if step is None:
                self.failed(user_id, username, "second_step_confirm")
                return WRONG, []
            codes = [self.new_recovery() for _ in range(RECOVERY_CODES)]
            self.store.db.execute(
                "UPDATE second_step SET confirmed = 1, last_step = ? WHERE user_id = ?",
                (step, user_id),
            )
            self.store.db.execute("DELETE FROM second_step_recovery WHERE user_id = ?", (user_id,))
            self.store.db.executemany(
                "INSERT INTO second_step_recovery (user_id, code_hash, used) VALUES (?, ?, NULL)",
                [(user_id, self.hash_recovery(one)) for one in codes],
            )
            self.store.db.commit()
            self.failures.pop(user_id, None)
        self.store.audit("second_step_enrol", username, "ragon", "ok")
        return OK, codes

    def check(self, user_id: str, username: str, code: str) -> str:
        """Checks a code from the app, or one of the recovery codes.

        Args:
            user_id: The account's id.
            username: Its name, for the audit line.
            code: Six digits, or a recovery code.

        Returns:
            str: `ok`, `wrong` (a reused code included), `locked` (nothing was checked) or
                `not_enrolled`.
        """
        with self.guard:
            if self.locked(user_id):
                return LOCKED
            row = self.store.db.execute(
                "SELECT secret, confirmed, last_step FROM second_step WHERE user_id = ?",
                (user_id,),
            ).fetchone()
            if row is None or not row["confirmed"]:
                return NOT_ENROLLED
            typed = self.normalise(code)
            if len(typed) == DIGITS and typed.isdigit():
                step = self.matching_step(row["secret"], typed, row["last_step"])
                if step is not None:
                    self.store.db.execute(
                        "UPDATE second_step SET last_step = ? WHERE user_id = ?", (step, user_id)
                    )
                    self.store.db.commit()
                    self.failures.pop(user_id, None)
                    self.store.audit("second_step", username, "ragon", "ok")
                    return OK
            elif typed and self.use_recovery(user_id, typed):
                self.failures.pop(user_id, None)
                self.store.audit("second_step", username, "ragon", "recovery_code")
                return OK
            self.failed(user_id, username, "second_step")
            return WRONG

    def remove(self, user_id: str, username: str) -> bool:
        """Removes the account's authenticator app and its recovery codes; False when it had none."""
        with self.guard:
            gone = self.store.db.execute(
                "DELETE FROM second_step WHERE user_id = ?", (user_id,)
            ).rowcount
            self.store.db.execute("DELETE FROM second_step_recovery WHERE user_id = ?", (user_id,))
            self.store.db.commit()
        if gone:
            self.store.audit("second_step_remove", username, "ragon", "ok")
        return bool(gone)

    def matching_step(self, secret: str, code: str, last_step: int) -> int | None:
        """The step within the drift window whose code is `code` and comes after `last_step`."""
        typed = self.normalise(code)
        if len(typed) != DIGITS or not typed.isdigit():
            return None
        now = int(self.clock()) // STEP_S
        found = None
        for step in range(now - DRIFT_STEPS, now + DRIFT_STEPS + 1):
            if step < 0:
                continue
            # Every step is compared, so the time taken does not say which one matched.
            if hmac.compare_digest(self.code_at(secret, step), typed) and step > last_step:
                found = step
        return found

    def use_recovery(self, user_id: str, typed: str) -> bool:
        """Marks an unused recovery code used; False when it is not one."""
        done = self.store.db.execute(
            "UPDATE second_step_recovery SET used = ?"
            " WHERE user_id = ? AND code_hash = ? AND used IS NULL",
            (self.clock(), user_id, self.hash_recovery(typed)),
        ).rowcount
        self.store.db.commit()
        return bool(done)

    def failed(self, user_id: str, username: str, event: str) -> None:
        """Counts a wrong code and locks the check after five within ten minutes."""
        now = self.clock()
        recent = [at for at in self.failures.get(user_id, []) if now - at < WINDOW_S]
        recent.append(now)
        self.failures[user_id] = recent
        self.store.audit(event, username, "ragon", "invalid_code")
        if len(recent) >= MAX_FAILURES:
            self.locked_until[user_id] = now + LOCK_S
            self.store.audit(event, username, "ragon", "locked")
            self.log(f"second step locked for {username} for {LOCK_S // 60} minutes")

    @classmethod
    def new_recovery(cls) -> str:
        """One recovery code, `XXXXX-XXXXX` in base32 letters and digits."""
        text = base64.b32encode(secrets.token_bytes(10)).decode()[:RECOVERY_LENGTH]
        return f"{text[:5]}-{text[5:]}"
