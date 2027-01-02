"""The links between a person at the company provider and a local account (spec §4.1, §4.3).

A link is the exact pair `(iss, sub)`, compared byte for byte, and one active human user. Both
are unique, so a simultaneous or retried first sign-in cannot make two accounts. A removed
account takes its link with it and leaves a **deny record**, a keyed digest of the pair, that
refuses the identity until an admin clears it; a database trigger does this, so every way of
removing an account does. Removal and unlinking also set the account's **cutoff**: an approval
given before it (a device or Forgejo code the service holds in memory) is no longer redeemed,
whichever process removed the account and whether or not it was restored since. None of these
tables is part of `user export`: restoring the primary's account directory (store and key)
restores the links under the same user IDs.
"""

import contextlib
import hashlib
import hmac
import json
import re
import sqlite3
import time
import uuid
from collections.abc import Iterator, Mapping
from typing import Any, Final

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_store import (
    SLOT_ACTIVE,
    TRANSACTION_LIFETIME_S,
    AccountsEnterpriseStore,
)
from dreamference.accounts.accounts_store import (
    NO_PASSWORD_HASH,
    ROLE_ADMIN,
    ROLE_USER,
    USERNAME_PATTERN,
    AccountsError,
)
from dreamference.accounts.accounts_store import (
    SUSPENSION_KEEP_S as SUSPENSION_KEEP_S,
)

MAX_USERNAME: Final[int] = 32
FALLBACK_NAME: Final[str] = "user"
NOT_IN_NAMES: Final[re.Pattern[str]] = re.compile(r"[^A-Za-z0-9._-]+")

SCHEMA: Final[str] = """
CREATE TABLE IF NOT EXISTS enterprise_links (
    iss TEXT NOT NULL, sub TEXT NOT NULL, user_id TEXT NOT NULL UNIQUE,
    client_id TEXT NOT NULL, revision INTEGER NOT NULL, created REAL NOT NULL,
    checked REAL, check_result TEXT, refresh TEXT, suspended REAL,
    review INTEGER NOT NULL DEFAULT 0, deny_digest TEXT NOT NULL, PRIMARY KEY (iss, sub)
);
CREATE TABLE IF NOT EXISTS enterprise_deny (
    digest TEXT PRIMARY KEY, user_id TEXT NOT NULL, username TEXT NOT NULL, created REAL NOT NULL,
    relink INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS enterprise_cutoffs (user_id TEXT PRIMARY KEY, at REAL NOT NULL);
CREATE TABLE IF NOT EXISTS enterprise_pending (
    handle_hash TEXT PRIMARY KEY, identity TEXT NOT NULL, suggested TEXT NOT NULL,
    label TEXT NOT NULL, expires REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS enterprise_link_requests (
    state_hash TEXT PRIMARY KEY, user_id TEXT NOT NULL, session_id INTEGER NOT NULL,
    started REAL NOT NULL, expires REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS enterprise_company_sessions (
    session_id INTEGER PRIMARY KEY, user_id TEXT NOT NULL
);
CREATE TRIGGER IF NOT EXISTS enterprise_unlink_removed
AFTER UPDATE OF removed ON people
WHEN NEW.removed IS NOT NULL
BEGIN
    INSERT OR REPLACE INTO enterprise_deny (digest, user_id, username, created)
        SELECT deny_digest, OLD.user_id, OLD.username, NEW.removed
        FROM enterprise_links WHERE user_id = OLD.user_id;
    DELETE FROM enterprise_links WHERE user_id = OLD.user_id;
    DELETE FROM provider_suspensions WHERE user_id = OLD.user_id;
    DELETE FROM enterprise_company_sessions WHERE user_id = OLD.user_id;
    DELETE FROM enterprise_handoffs WHERE user_id = OLD.user_id;
    DELETE FROM enterprise_link_requests WHERE user_id = OLD.user_id;
    INSERT OR REPLACE INTO enterprise_cutoffs VALUES (OLD.user_id, NEW.removed);
END;
"""


class AccountsEnterpriseLinks:
    """The link, deny, pending and company-session tables of one primary."""

    def __init__(self, state: AccountsEnterpriseStore) -> None:
        """Creates the tables and the removal trigger beside the accounts (idempotent)."""
        self.state = state
        self.accounts = state.accounts
        self.db = state.db
        self.db.executescript(SCHEMA)
        self.db.commit()
        used = self.db.execute(
            "SELECT 1 FROM enterprise_links UNION ALL SELECT 1 FROM enterprise_deny"
        ).fetchone()
        if used:
            # Before anything can be removed: a removal copies the link's digest as it is. A
            # changed key with deny records stays refused at every sign-in.
            with contextlib.suppress(EnterpriseError):
                self.check_key()

    @contextlib.contextmanager
    def writing(self) -> Iterator[sqlite3.Connection]:
        """One transaction that holds the write lock from its first read."""
        self.db.commit()
        self.db.execute("BEGIN IMMEDIATE")
        try:
            yield self.db
        except BaseException:
            self.db.rollback()
            raise
        self.db.commit()

    def check_key(self) -> None:
        """Refuses to work with another key than the one the deny records were made with.

        A lost key file is silently made anew by the secret box; a removed person's deny record
        would then match nobody. With no deny record the links are digested again instead.

        Raises:
            EnterpriseError: `secret-key`, when deny records were made with a lost key.
        """
        current = hmac.new(self.state.box.key(), b"deny-key", hashlib.sha256).hexdigest()
        stored = self.state.state("deny_key")
        if stored == current:
            return
        with self.writing() as db:
            if stored and db.execute("SELECT 1 FROM enterprise_deny").fetchone():
                raise EnterpriseError(
                    "secret-key",
                    "The enterprise secret key changed: restore it, or clear the deny records.",
                )
            for iss, sub in db.execute("SELECT iss, sub FROM enterprise_links").fetchall():
                db.execute(
                    "UPDATE enterprise_links SET deny_digest = ? WHERE iss = ? AND sub = ?",
                    (self.deny_digest(iss, sub), iss, sub),
                )
            db.execute("INSERT OR REPLACE INTO enterprise_state VALUES ('deny_key', ?)", (current,))

    def deny_digest(self, iss: str, sub: str) -> str:
        """The keyed digest a deny record holds; the pair itself is not kept there."""
        return hmac.new(
            self.state.box.key(), json.dumps(["deny", iss, sub]).encode(), hashlib.sha256
        ).hexdigest()

    # ----- reading -----------------------------------------------------------------------

    def link_of(self, iss: str, sub: str) -> dict[str, Any] | None:
        """The link of an identity."""
        row = self.db.execute(
            "SELECT * FROM enterprise_links WHERE iss = ? AND sub = ?", (iss, sub)
        ).fetchone()
        return None if row is None else dict(row)

    def link_for_user(self, user_id: str) -> dict[str, Any] | None:
        """The one link of a user."""
        row = self.db.execute(
            "SELECT * FROM enterprise_links WHERE user_id = ?", (user_id,)
        ).fetchone()
        return None if row is None else dict(row)

    def links(self) -> list[dict[str, Any]]:
        """Every link of a live account, with its username and role (sealed tokens included)."""
        self.mark_review()
        rows = self.db.execute(
            "SELECT l.*, u.username, u.role FROM enterprise_links l JOIN users u USING (user_id)"
            " WHERE u.removed IS NULL ORDER BY u.username_lower"
        ).fetchall()
        return [dict(row) for row in rows]

    def cancelled(self, user_id: str, approved_at: float) -> bool:
        """Whether an approval given at that time was cancelled by a later removal or unlink."""
        row = self.db.execute(
            "SELECT at FROM enterprise_cutoffs WHERE user_id = ?", (user_id,)
        ).fetchone()
        return row is not None and approved_at <= row["at"]

    def denied(self, iss: str, sub: str, user_id: str = "") -> bool:
        """Whether a deny record refuses the identity.

        Args:
            iss: The issuer.
            sub: The subject.
            user_id: The account asking to link it: allowed once an admin cleared the record of
                that same, since restored, account.

        Returns:
            bool: True when refused.
        """
        row = self.db.execute(
            "SELECT user_id, relink FROM enterprise_deny WHERE digest = ?",
            (self.deny_digest(iss, sub),),
        ).fetchone()
        return row is not None and not (row["relink"] and row["user_id"] == user_id)

    def deny_records(self) -> list[dict[str, Any]]:
        """Who is denied, by the name their account had."""
        rows = self.db.execute(
            "SELECT user_id, username, created FROM enterprise_deny ORDER BY created"
        ).fetchall()
        return [dict(row) for row in rows]

    def clear_deny(self, name: str) -> int:
        """Clears the deny records of a removed account, named by user ID or username.

        A record of an account that was restored since is kept, marked: its identity may be
        linked back to that account only, never make a second one.

        Args:
            name: The user ID or the username.

        Returns:
            int: How many records were cleared.
        """
        cleared = 0
        with self.writing() as db:
            rows = db.execute(
                "SELECT digest, user_id FROM enterprise_deny"
                " WHERE user_id = ? OR lower(username) = ?",
                (name, name.lower()),
            ).fetchall()
            for row in rows:
                if self.accounts.user_by_id(row["user_id"]) is None:
                    db.execute("DELETE FROM enterprise_deny WHERE digest = ?", (row["digest"],))
                else:
                    db.execute(
                        "UPDATE enterprise_deny SET relink = 1 WHERE digest = ?", (row["digest"],)
                    )
                cleared += 1
        return cleared

    def mark_review(self) -> None:
        """Marks the links another issuer or client than the active one made."""
        config = self.state.config(SLOT_ACTIVE)
        if config is None:
            return
        with self.db:
            self.db.execute(
                "UPDATE enterprise_links SET review = 1 WHERE iss <> ? OR client_id <> ?",
                (config["issuer"], config["client_id"]),
            )

    def approve_review(self, user_id: str) -> None:
        """An admin's review of a link: it now counts for the active client.

        The caller has checked the second step.

        Args:
            user_id: The person.

        Raises:
            EnterpriseError: Without a link under review, or one of another issuer.
        """
        self.mark_review()
        link = self.link_for_user(user_id)
        config = self.state.config(SLOT_ACTIVE)
        if link is None or config is None or not link["review"]:
            raise EnterpriseError("no-review", "That account has no link to review.")
        if link["iss"] != config["issuer"]:
            raise EnterpriseError(
                "other-issuer", "The link is of another issuer: the person links again."
            )
        with self.db:
            self.db.execute(
                "UPDATE enterprise_links SET client_id = ?, revision = ?, review = 0"
                " WHERE user_id = ?",
                (config["client_id"], config["revision"], user_id),
            )

    # ----- sign-in of a linked identity --------------------------------------------------

    def person(self, user_id: str) -> dict[str, Any]:
        """A live account a company identity may sign in to.

        Raises:
            EnterpriseError: For a removed account or a node's service account.
        """
        user = self.accounts.user_by_id(user_id)
        if user is None:
            raise EnterpriseError("removed", "This account was removed.")
        if user["service"]:
            raise EnterpriseError("service-account", "Not a person's account.")
        return user

    def signed_in(self, iss: str, sub: str) -> dict[str, Any] | None:
        """The user of a linked identity, after a fresh proof at the provider; None unlinked.

        A proof lifts a provider suspension younger than 30 days (§4.2). It never lifts a
        review mark: a link made under another client registration is not reinterpreted (§2).

        Raises:
            EnterpriseError: When the account may not be signed in to.
        """
        self.check_key()
        self.mark_review()
        link = self.link_of(iss, sub)
        if link is None:
            return None
        user = self.person(link["user_id"])
        if link["review"]:
            raise EnterpriseError(
                "link-review",
                "The company sign-in settings changed: sign in with your password and link"
                " again, or ask your admin to approve the link.",
            )
        if link["suspended"] is not None:
            self.resume(user["user_id"])
        return user

    # ----- the provider's refresh token and the re-check (EA3) ---------------------------

    @classmethod
    def refresh_purpose(cls, iss: str, sub: str) -> str:
        """What a sealed provider refresh token is bound to."""
        return f"refresh:{iss}:{sub}"

    def seal_refresh(self, iss: str, sub: str, token: str) -> str:
        """The stored form of a provider refresh token."""
        return self.state.box.seal(token, self.refresh_purpose(iss, sub))

    def open_refresh(self, link: Mapping[str, Any]) -> str:
        """A link's provider refresh token, or empty when there is none."""
        if not link["refresh"]:
            return ""
        return self.state.box.open(link["refresh"], self.refresh_purpose(link["iss"], link["sub"]))

    def keep_refresh(self, iss: str, sub: str, token: str) -> None:
        """Replaces the stored provider refresh token of a link."""
        with self.db:
            self.db.execute(
                "UPDATE enterprise_links SET refresh = ? WHERE iss = ? AND sub = ?",
                (self.seal_refresh(iss, sub, token), iss, sub),
            )

    def record_check(self, user_id: str, result: str) -> None:
        """Notes a re-check's result on the link."""
        with self.db:
            self.db.execute(
                "UPDATE enterprise_links SET checked = ?, check_result = ? WHERE user_id = ?",
                (self.state.clock(), result, user_id),
            )

    def suspend(self, user_id: str) -> None:
        """Marks the account suspended by the provider; the first mark's time stays."""
        with self.db:
            self.db.execute(
                "UPDATE enterprise_links SET suspended = COALESCE(suspended, ?) WHERE user_id = ?",
                (self.state.clock(), user_id),
            )
            # Keys and bindings are refused while this row stands (AccountsStore.verify_key,
            # the binding check): one flag, so a key minted afterwards is refused too.
            self.db.execute(
                "INSERT OR IGNORE INTO provider_suspensions SELECT user_id, suspended"
                " FROM enterprise_links WHERE user_id = ? AND suspended IS NOT NULL",
                (user_id,),
            )

    def resume(self, user_id: str, by_admin: bool = False) -> bool:
        """Lifts a suspension: keys and bindings work again, the ended sessions do not.

        The 30 days are judged and the suspension is lifted in one transaction. After them only an
        admin lifts it, and the keys and bindings are revoked in the same step, whether or not the
        re-check's timer has run since (tracker #2408).

        Returns:
            bool: Whether the 30 days were over, so that no key or binding came back.

        Raises:
            EnterpriseError: `suspended` after the 30 days without an admin; `not-suspended`, for an
                admin, when there is nothing to lift.
        """
        with self.writing() as db:
            link = self.link_for_user(user_id)
            since = None if link is None else link["suspended"]
            if since is None and by_admin:
                name = self.person(user_id)["username"]
                raise EnterpriseError("not-suspended", f"{name} is not suspended.")
            over = self.lift_suspension(db, user_id, within_limit_only=not by_admin)
            db.execute("UPDATE enterprise_links SET suspended = NULL WHERE user_id = ?", (user_id,))
        return over

    def revoke_overdue(
        self, db: sqlite3.Connection, user_id: str, *, within_limit_only: bool = False
    ) -> tuple[int, int] | None:
        """Revokes the keys and bindings of a person suspended for more than 30 days (§4.2).

        In the caller's transaction, which reads the time of the suspension itself: whoever ends a
        suspension or acts on its age decides with the state it writes to.

        Returns:
            The counts of keys and bindings revoked, or None if the deadline has not passed.

        Raises:
            EnterpriseError: When the caller may lift only within the 30 days.
        """
        now = self.state.clock()
        # The link has its own copy: an older release suspended without the accounts' mark.
        since = db.execute(
            "SELECT MIN(since) FROM (SELECT since FROM provider_suspensions WHERE user_id = :user_id"
            " UNION ALL SELECT suspended FROM enterprise_links WHERE user_id = :user_id)",
            {"user_id": user_id},
        ).fetchone()[0]
        if since is None or not self.accounts.suspension_over(since, now):
            return None
        if within_limit_only:
            raise EnterpriseError("suspended", "This account is suspended; ask your admin.")
        keys = db.execute(
            "UPDATE keys SET revoked = ? WHERE user_id = ? AND revoked IS NULL", (now, user_id)
        ).rowcount
        return keys, db.execute("DELETE FROM bindings WHERE user_id = ?", (user_id,)).rowcount

    def lift_suspension(
        self, db: sqlite3.Connection, user_id: str, *, within_limit_only: bool = False
    ) -> bool:
        """Drops the suspension in the caller's transaction and ends the sessions it refused.

        One opened beside the ending was refused, not revoked. A local admin's are kept. What the
        30 days ended does not come back, whichever way the suspension goes.
        """
        revoked = self.revoke_overdue(db, user_id, within_limit_only=within_limit_only)
        db.execute(
            "UPDATE tokens SET revoked = ? WHERE user_id = ? AND revoked IS NULL"
            " AND user_id IN (SELECT s.user_id FROM provider_suspensions s JOIN users u"
            " USING (user_id) WHERE u.role != ?)",
            (time.time(), user_id, ROLE_ADMIN),
        )
        db.execute("DELETE FROM provider_suspensions WHERE user_id = ?", (user_id,))
        return revoked is not None

    # ----- first sign-in -----------------------------------------------------------------

    def refuse_new(self, iss: str, sub: str) -> None:
        """Why an unlinked identity may not get an account.

        Raises:
            EnterpriseError: For a denied identity, or a node that has no admin yet.
        """
        if self.denied(iss, sub):
            raise EnterpriseError("denied", "This company account is not allowed; ask your admin.")
        if self.accounts.first_account_open():
            raise EnterpriseError(
                "no-admin", "This node has no admin yet: its first account is made locally."
            )

    @classmethod
    def suggested_name(cls, claims: Mapping[str, Any]) -> str:
        """A local name proposed from the provider's mutable labels; never used to match."""
        for claim in ("preferred_username", "email", "name"):
            value = claims.get(claim)
            if not isinstance(value, str):
                continue
            name = NOT_IN_NAMES.sub(".", value.split("@")[0]).strip("._-")[:MAX_USERNAME]
            if name:
                return name
        return FALLBACK_NAME

    def keep_pending(
        self,
        handle: str,
        claims: Mapping[str, Any],
        refresh: str,
        config: Mapping[str, Any],
        return_to: str,
    ) -> None:
        """Holds a proven, unlinked identity for its browser while it chooses a name."""
        iss, sub = claims["iss"], claims["sub"]
        sealed = self.seal_refresh(iss, sub, refresh) if refresh else ""
        identity = json.dumps(
            {
                "iss": iss,
                "sub": sub,
                "client_id": config["client_id"],
                "revision": config["revision"],
                "refresh": sealed,
                "return_to": return_to,
            }
        )
        with self.db:
            self.db.execute(
                "DELETE FROM enterprise_pending WHERE expires <= ?", (self.state.clock(),)
            )
            self.db.execute(
                "INSERT OR REPLACE INTO enterprise_pending VALUES (?, ?, ?, ?, ?)",
                (
                    self.state.digest(handle),
                    identity,
                    self.suggested_name(claims),
                    config["label"],
                    self.state.clock() + TRANSACTION_LIFETIME_S,
                ),
            )

    def pending(self, handle: str) -> dict[str, Any]:
        """The first sign-in waiting for a browser.

        Raises:
            EnterpriseError: If the approval expired or its active registration changed.
        """
        row = self.db.execute(
            "SELECT * FROM enterprise_pending WHERE handle_hash = ? AND expires > ?",
            (self.state.digest(handle), self.state.clock()),
        ).fetchone()
        if row is None:
            raise EnterpriseError("expired", "Sign in with your company account again.")
        identity = json.loads(row["identity"])
        config = self.state.config(SLOT_ACTIVE)
        # Approvals written before registration binding have no revision or client ID.
        if (
            config is None
            or not config["approved"]
            or config["issuer"] != identity["iss"]
            or config["revision"] != identity.get("revision")
            or config["client_id"] != identity.get("client_id")
        ):
            raise EnterpriseError("changed", "The company sign-in settings changed; start again.")
        return {**identity, "suggested": row["suggested"], "label": row["label"]}

    def create_linked(self, handle: str, username: str) -> tuple[dict[str, Any], bool]:
        """The first sign-in: one regular user with no password, its link and its admission.

        All in one transaction. A second finish for an identity that got linked meanwhile
        admits the user it got, so a retry never makes a second account.

        Args:
            handle: The browser handle.
            username: The chosen name.

        Returns:
            tuple[dict[str, Any], bool]: The user, and whether it was made now.

        Raises:
            EnterpriseError: An expired or changed approval, or an account or name refusal.
        """
        self.check_key()
        made = False
        with self.writing() as db:
            pending = self.pending(handle)
            iss, sub = pending["iss"], pending["sub"]
            link = self.link_of(iss, sub)
            if link is not None:
                if link["review"] or link["client_id"] != pending["client_id"]:
                    raise EnterpriseError(
                        "changed", "The company sign-in settings changed; start again."
                    )
                user = self.person(link["user_id"])
            else:
                self.refuse_new(iss, sub)
                if not USERNAME_PATTERN.match(username):
                    raise EnterpriseError(
                        "bad-name", "A username is 1 to 32 letters, digits, '.', '_' or '-'."
                    )
                taken = db.execute(
                    "SELECT 1 FROM users WHERE username_lower = ? AND removed IS NULL",
                    (username.lower(),),
                ).fetchone()
                if taken:
                    raise EnterpriseError(
                        "name-taken",
                        f"{username} already exists. If it is yours, sign in with its password and"
                        " link your company account under Account, Sign-in methods; otherwise"
                        " choose another name.",
                    )
                user_id = uuid.uuid4().hex
                db.execute(
                    "INSERT INTO people (user_id, username, username_lower, password_hash, role,"
                    " service, must_change, created) VALUES (?, ?, ?, ?, ?, 0, 0, ?)",
                    (
                        user_id,
                        username,
                        username.lower(),
                        NO_PASSWORD_HASH,
                        ROLE_USER,
                        self.state.clock(),
                    ),
                )
                self.insert(db, (iss, sub), user_id, pending, pending["refresh"])
                user = self.person(user_id)
                made = True
            db.execute(
                "DELETE FROM enterprise_pending WHERE handle_hash = ?", (self.state.digest(handle),)
            )
        return user, made

    def insert(
        self,
        db: sqlite3.Connection,
        pair: tuple[str, str],
        user_id: str,
        config: Mapping[str, Any],
        sealed: str,
    ) -> None:
        """Writes the link of `(iss, sub)` inside the caller's transaction."""
        db.execute(
            "INSERT INTO enterprise_links (iss, sub, user_id, client_id, revision, created,"
            " refresh, deny_digest) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            (
                *pair,
                user_id,
                config["client_id"],
                config["revision"],
                self.state.clock(),
                sealed or None,
                self.deny_digest(*pair),
            ),
        )

    # ----- linking an existing account ---------------------------------------------------

    def linkable(self, user_id: str) -> dict[str, Any]:
        """A live person who may take a link: none yet, or only one under review.

        Raises:
            EnterpriseError: Otherwise.
        """
        user = self.person(user_id)
        link = self.link_for_user(user_id)
        if link is not None and not link["review"]:
            raise EnterpriseError("already-linked", "This account has a company sign-in already.")
        if user["must_change"]:
            raise EnterpriseError("must-change", "Choose a new password first.")
        return user

    def keep_link_request(self, state: str, user_id: str, session_id: int) -> None:
        """Binds a linking transaction to the account and session that proved the local side."""
        now = self.state.clock()
        with self.db:
            self.db.execute("DELETE FROM enterprise_link_requests WHERE expires <= ?", (now,))
            self.db.execute(
                "INSERT INTO enterprise_link_requests VALUES (?, ?, ?, ?, ?)",
                (self.state.digest(state), user_id, session_id, now, now + TRANSACTION_LIFETIME_S),
            )

    def take_link_request(self, state_hash: str) -> dict[str, Any]:
        """A linking transaction's local side, once.

        Raises:
            EnterpriseError: When there is none.
        """
        with self.writing() as db:
            row = db.execute(
                "SELECT * FROM enterprise_link_requests WHERE state_hash = ? AND expires > ?",
                (state_hash, self.state.clock()),
            ).fetchone()
            db.execute("DELETE FROM enterprise_link_requests WHERE state_hash = ?", (state_hash,))
        if row is None:
            raise EnterpriseError("expired", "Start linking again.")
        return dict(row)

    def link(self, request: Mapping[str, Any], claims: Mapping[str, Any], refresh: str) -> dict:
        """Links the proven identity to the account that proved its side.

        Args:
            request: From `take_link_request`.
            claims: The fresh ID token's claims.
            refresh: The provider's refresh token, or empty.

        Returns:
            dict: The user.

        Raises:
            EnterpriseError: When the session ended, or either side is no longer free.
        """
        iss, sub = claims["iss"], claims["sub"]
        config = self.state.config(SLOT_ACTIVE)
        if config is None or config["issuer"] != iss:
            raise EnterpriseError("changed", "The company sign-in settings changed; start again.")
        sealed = self.seal_refresh(iss, sub, refresh) if refresh else ""
        self.mark_review()
        self.check_key()
        with self.writing() as db:
            if not self.accounts.session_alive(request["session_id"], request["user_id"]):
                raise EnterpriseError("session-ended", "Your session ended; sign in and try again.")
            user = self.linkable(request["user_id"])
            if self.denied(iss, sub, user["user_id"]):
                raise EnterpriseError(
                    "denied", "This company account is not allowed; ask your admin."
                )
            other = self.link_of(iss, sub)
            if other is not None and other["user_id"] != user["user_id"]:
                raise EnterpriseError(
                    "linked-elsewhere", "This company account belongs to another account."
                )
            self.lift_suspension(db, user["user_id"])
            db.execute("DELETE FROM enterprise_links WHERE user_id = ?", (user["user_id"],))
            self.insert(db, (iss, sub), user["user_id"], config, sealed)
            # Only a record an admin cleared for this account got past `denied` above.
            db.execute(
                "DELETE FROM enterprise_deny WHERE digest = ?", (self.deny_digest(iss, sub),)
            )
        return user

    # ----- company sessions and unlinking ------------------------------------------------

    def note_session(self, session_id: int, user_id: str) -> None:
        """Records that a session was opened by company sign-in."""
        with self.db:
            self.db.execute(
                "INSERT OR REPLACE INTO enterprise_company_sessions VALUES (?, ?)",
                (session_id, user_id),
            )

    def unlink(self, user_id: str) -> int:
        """Removes a person's link, sealed token, company sessions and pending approvals.

        The caller has checked the fresh local proof. No deny record: the identity may be
        linked again.

        Args:
            user_id: The person.

        Returns:
            int: How many company sessions ended.

        Raises:
            AccountsError: Without a link, or with no password to sign in with afterwards.
        """
        user = self.accounts.user_by_id(user_id)
        if user is None or self.link_for_user(user_id) is None:
            raise AccountsError("This account has no company sign-in.")
        if self.accounts.password_state(user["username"], "\0") not in ("ok", "wrong"):
            if user["role"] == ROLE_ADMIN:
                raise AccountsError("An admin must keep a password to sign in with.")
            raise AccountsError("Set a password first: it is how you sign in afterwards.")
        with self.writing() as db:
            ended = db.execute(
                "UPDATE tokens SET revoked = ? WHERE user_id = ? AND revoked IS NULL AND rowid IN"
                " (SELECT session_id FROM enterprise_company_sessions WHERE user_id = ?)",
                (self.state.clock(), user_id, user_id),
            ).rowcount
            self.lift_suspension(db, user_id)
            db.execute("DELETE FROM enterprise_links WHERE user_id = ?", (user_id,))
            db.execute("DELETE FROM enterprise_company_sessions WHERE user_id = ?", (user_id,))
            db.execute(
                "DELETE FROM device_codes WHERE approved_user_id = ? AND consumed = 0", (user_id,)
            )
            db.execute("DELETE FROM pairing_codes WHERE user_id = ?", (user_id,))
            db.execute("DELETE FROM enterprise_handoffs WHERE user_id = ?", (user_id,))
            db.execute("DELETE FROM enterprise_link_requests WHERE user_id = ?", (user_id,))
            # Wall-clock, as the removal trigger and the in-memory codes' times are.
            db.execute(
                "INSERT OR REPLACE INTO enterprise_cutoffs VALUES (?, ?)", (user_id, time.time())
            )
        return ended
