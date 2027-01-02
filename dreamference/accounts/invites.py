"""Invites and reset links (specs/DREAMFERENCE_RAGON_ADMIN_UI.md, RQ-27.1, RQ-27.2, open question 8).

An invite is a one-time secret in three forms (link, QR, short code) that carries a role and an
expiry. The person who opens it chooses their own username and password; the admin never sees or
sets one. A reset is the same secret for an existing account: the link goes only to a chat bound to
that person, or, for a person with no bound chat, comes back to the admin as a hand-over link whose
issue and use are both audited. Secrets are stored as SHA-256 only. No answer, audit line or notice
holds a link or a code.
"""

import hashlib
import re
import secrets
import sqlite3
import time
from collections.abc import Callable, Mapping
from typing import Any, Final

from dreamference.accounts.accounts_bindings import AccountsBindings
from dreamference.accounts.accounts_enterprise_enforcement import USE_COMPANY
from dreamference.accounts.accounts_enterprise_enforcement import (
    AccountsEnterpriseEnforcement as Enforcement,
)
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_invite_error import AccountsInviteError
from dreamference.accounts.accounts_store import (
    NO_CREDENTIAL,
    PASSWORD_NONE,
    ROLE_ADMIN,
    ROLE_USER,
    AccountsStore,
)
from dreamference.accounts.groups import GROUPS_FILE, AccountsGroups

MAX_EXPIRY_SECONDS: Final[int] = 30 * 24 * 3600
DEFAULT_EXPIRY_SECONDS: Final[int] = 24 * 3600
RESET_EXPIRY_SECONDS: Final[int] = 3600
MAX_NOTE: Final[int] = 200
MIN_EXPIRY_SECONDS: Final[int] = 60
CODE_ALPHABET: Final[str] = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789"
CODE_LENGTH: Final[int] = 8
KIND_INVITE: Final[str] = "invite"
KIND_RESET: Final[str] = "reset"
# The token is a fragment: a browser sends it to no server, so no log, proxy or referrer has it.
LINK_PATH: Final[str] = "/invite#token="
# The codes of an `AccountsInviteError`.
INVALID: Final[str] = "invalid_invite"
BAD_NAME: Final[str] = "bad_name"
NAME_TAKEN: Final[str] = "name_taken"
PASSWORD_REFUSED: Final[str] = "password_refused"
PASSWORD_POLICY: Final[str] = "password_policy"  # The stricter rule while company sign-in is on.
COMPANY: Final[str] = "company"
NO_ADMIN: Final[str] = "no_admin"

SCHEMA: Final[str] = """
CREATE TABLE IF NOT EXISTS invites (
    invite_id TEXT PRIMARY KEY, kind TEXT NOT NULL, token_hash TEXT NOT NULL UNIQUE,
    code_hash TEXT NOT NULL UNIQUE, role TEXT NOT NULL, user_id TEXT, group_name TEXT,
    note TEXT, issued_by TEXT NOT NULL, hand_over INTEGER NOT NULL DEFAULT 0,
    created REAL NOT NULL, expires REAL NOT NULL, used REAL, revoked REAL
);
CREATE TABLE IF NOT EXISTS notices (
    notice_id INTEGER PRIMARY KEY AUTOINCREMENT, user_id TEXT NOT NULL, text TEXT NOT NULL,
    created REAL NOT NULL, shown REAL
);
"""

# User-facing text lives here only (keys ready for the translation table).
TEXT: Final[dict[str, str]] = {
    "invite.admin_needs_step_up": "An invite for an admin needs the admin's password (step-up).",
    "invite.bad_role": "The role of an invite is user or admin.",
    "invite.no_admin": "There is no admin yet: only an invite for an admin can be used now.",
    "invite.bad_expiry": "An invite expires after 1 minute to 30 days.",
    "invite.note_long": "The note is at most 200 characters.",
    "invite.invalid": "This invite is not valid, was used or has expired.",
    "invite.name_taken": "That username is taken.",
    "reset.needs_step_up": "A reset needs the admin's password (step-up).",
    "reset.no_target": "Choose one of the person's bound chats, or a hand-over link.",
    "reset.both": "Choose a bound chat or a hand-over link, not both.",
    "reset.not_bound": "That chat is not bound to this person.",
    "reset.has_chat": "This person has a bound chat: the link goes there, not to you.",
    "reset.send_failed": "The link could not be sent to that chat; nothing was changed.",
    "reset.message": "Open this link to choose a new password for your account: {link}",
    "reset.sent_to": "sent to {kind}",
    "reset.hand_over_page": "Give this link to {name} only; using it yourself is recorded.",
    "notice.reset_issued": "An administrator started a password reset for your account.",
    "notice.reset_used": "Your password was changed with a reset link.",
    "notice.reset_used_hand_over": "Your password was changed with a hand-over link.",
}

Sender = Callable[[str, str, str], None]
"""Sends text to one chat: (chat kind, chat identity, text). Raises on failure."""


class AccountsInvites:
    """Invites, reset links and notices over one `AccountsStore`."""

    def __init__(
        self,
        store: AccountsStore,
        sender: Sender | None = None,
        clock: Callable[[], float] = time.time,
    ) -> None:
        """Binds to the store and creates the tables.

        Args:
            store: The account store.
            sender: Delivers a reset link to a bound chat; None refuses chat delivery.
            clock: Seconds since the epoch, replaceable in tests.
        """
        self.store = store
        self.bindings = AccountsBindings(store)
        self.sender = sender
        self.clock = clock
        store.db.executescript(SCHEMA)
        store.db.commit()

    @staticmethod
    def _hash(value: str) -> str:
        return hashlib.sha256(value.encode()).hexdigest()

    @staticmethod
    def normalize_code(code: str) -> str:
        """Upper-cases a typed short code and drops spaces and dashes."""
        return re.sub(r"[\s-]", "", code.upper())

    @classmethod
    def format_code(cls, code: str) -> str:
        """Shows a short code as XXXX-XXXX."""
        return f"{code[:4]}-{code[4:]}"

    def _make(
        self,
        kind: str,
        role: str,
        issued_by: str,
        ttl: int,
        extra: dict[str, Any] | None = None,
    ) -> dict[str, Any]:
        extra = extra or {}
        token = secrets.token_urlsafe(32)
        code = "".join(secrets.choice(CODE_ALPHABET) for _ in range(CODE_LENGTH))
        invite_id = secrets.token_hex(8)
        now = self.clock()
        self.store.db.execute(
            "INSERT INTO invites (invite_id, kind, token_hash, code_hash, role, user_id, group_name,"
            " note, issued_by, hand_over, created, expires) VALUES (?,?,?,?,?,?,?,?,?,?,?,?)",
            (
                invite_id,
                kind,
                self._hash(token),
                self._hash(code),
                role,
                extra.get("user_id"),
                extra.get("group"),
                extra.get("note"),
                issued_by,
                int(bool(extra.get("hand_over"))),
                now,
                now + ttl,
            ),
        )
        self.store.db.commit()
        return {
            "invite_id": invite_id,
            "link": LINK_PATH + token,
            "code": self.format_code(code),
            "expires": now + ttl,
        }

    def issue(
        self,
        admin: str,
        role: str = ROLE_USER,
        expires: int = DEFAULT_EXPIRY_SECONDS,
        group: str | None = None,
        note: str | None = None,
        step_up: bool = False,
    ) -> dict[str, Any]:
        """Issues an invite (`node.user.invite`).

        Args:
            admin: The issuing admin's username.
            role: `user` or `admin`; `admin` needs `step_up`.
            expires: Seconds until it expires, 60 to 30 days.
            group: An optional group name carried with the invite.
            note: An optional note for the admin's list.
            step_up: Whether the admin proved their password for this request.

        Returns:
            dict[str, Any]: `invite_id`, `link` (a path to put behind the node's address), `code`,
            `expires`. The secrets are shown once and stored only as hashes.

        Raises:
            AccountsError: On a bad role, expiry or note, or an admin role without step-up.
        """
        if role not in (ROLE_USER, ROLE_ADMIN):
            raise AccountsError(TEXT["invite.bad_role"])
        if role == ROLE_ADMIN and not step_up:
            raise AccountsError(TEXT["invite.admin_needs_step_up"])
        if not isinstance(expires, int) or not MIN_EXPIRY_SECONDS <= expires <= MAX_EXPIRY_SECONDS:
            raise AccountsError(TEXT["invite.bad_expiry"])
        if note is not None and len(note) > MAX_NOTE:
            raise AccountsError(TEXT["invite.note_long"])
        made = self._make(KIND_INVITE, role, admin, expires, {"group": group, "note": note})
        self.store.audit(
            f"invite-issue:role={role}:id={made['invite_id']}:by={admin}", admin, "admin", "ok"
        )
        return made

    def open_invites(self) -> list[dict[str, Any]]:
        """Lists invites that can still be used (`node.user.invites`); no secret is returned."""
        rows = self.store.db.execute(
            "SELECT invite_id, role, group_name, note, issued_by, created, expires FROM invites"
            " WHERE kind = ? AND used IS NULL AND revoked IS NULL AND expires > ? ORDER BY created",
            (KIND_INVITE, self.clock()),
        ).fetchall()
        return [dict(r) for r in rows]

    def revoke(self, invite_id: str, admin: str) -> bool:
        """Revokes an open invite (`node.user.invite-revoke`); False when none was open."""
        cur = self.store.db.execute(
            "UPDATE invites SET revoked = ? WHERE invite_id = ? AND kind = ? AND used IS NULL"
            " AND revoked IS NULL",
            (self.clock(), invite_id, KIND_INVITE),
        )
        self.store.db.commit()
        if cur.rowcount:
            self.store.audit(f"invite-revoke:id={invite_id}:by={admin}", admin, "admin", "ok")
        return bool(cur.rowcount)

    def _claim(self, secret: str, kind: str) -> sqlite3.Row | None:
        """Marks the invite behind a token or short code used, atomically; None when invalid."""
        digests = {self._hash(secret), self._hash(self.normalize_code(secret))}
        now = self.clock()
        for digest in digests:
            cur = self.store.db.execute(
                "UPDATE invites SET used = ? WHERE (token_hash = ? OR code_hash = ?) AND kind = ?"
                " AND used IS NULL AND revoked IS NULL AND expires > ?",
                (now, digest, digest, kind, now),
            )
            if cur.rowcount:
                self.store.db.commit()
                return self.store.db.execute(
                    "SELECT * FROM invites WHERE token_hash = ? OR code_hash = ?", (digest, digest)
                ).fetchone()
        return None

    def kind_of(self, secret: str) -> str | None:
        """The kind of the open invite or reset behind a token or short code, or None.

        A reset whose person was removed is no longer open: its password could never be set.
        """
        digests = (self._hash(secret), self._hash(self.normalize_code(secret)))
        row = self.store.db.execute(
            "SELECT kind FROM invites WHERE (token_hash = ? OR code_hash = ?)"
            " AND used IS NULL AND revoked IS NULL AND expires > ? AND (kind = ? OR EXISTS"
            " (SELECT 1 FROM users WHERE users.user_id = invites.user_id AND removed IS NULL))",
            (*digests, self.clock(), KIND_INVITE),
        ).fetchone()
        return None if row is None else str(row["kind"])

    def _password_code(self) -> str:
        """Which password rule the page has to explain: the company's, or that of every account."""
        return PASSWORD_POLICY if self.store.policy.active() else PASSWORD_REFUSED

    def _taken(self, username: str) -> bool:
        try:
            self.store.user_by_name(username)
        except AccountsError:
            return False
        return True

    def _give_back(self, row: sqlite3.Row) -> None:
        self.store.db.execute(
            "UPDATE invites SET used = NULL WHERE invite_id = ?", (row["invite_id"],)
        )
        self.store.db.commit()

    def redeem(self, secret: str, username: str, password: str) -> dict[str, Any]:
        """Creates the account an invite is for; the person chose the name and the password.

        Args:
            secret: The link's token or the short code.
            username: The person's chosen username.
            password: The person's chosen password (never seen by the admin).

        Returns:
            dict[str, Any]: The new user.

        Raises:
            AccountsInviteError: When the invite is invalid, used, revoked or expired, or the name
                or password is refused (the invite is then still open).
        """
        with AccountsInviteError.coded(BAD_NAME):
            self.store.check_username(username)
        with AccountsInviteError.coded(self._password_code()):
            self.store.check_password(password)
        row = self._claim(secret, KIND_INVITE)
        if row is None:
            raise AccountsInviteError(INVALID, TEXT["invite.invalid"])
        if row["role"] != ROLE_ADMIN and self.store._admins() == 0:
            # The first account would become admin and could not be demoted: refuse now.
            self._give_back(row)
            raise AccountsInviteError(NO_ADMIN, TEXT["invite.no_admin"])
        if Enforcement.invite_refused(self.store, str(row["role"]), username):
            self._give_back(row)
            raise AccountsInviteError(COMPANY, USE_COMPANY)
        try:
            user = self.store.create_user(username, password)
        except AccountsError as error:
            # No account was made: give the invite back.
            self._give_back(row)
            if self._taken(username):
                raise AccountsInviteError(NAME_TAKEN, TEXT["invite.name_taken"]) from error
            raise AccountsInviteError(self._password_code(), str(error)) from error
        if user["role"] != row["role"]:
            self.store.set_role(username, row["role"])
            user = self.store.user_by_name(username)
        self.store.audit(
            f"invite-use:role={row['role']}:id={row['invite_id']}:by={row['issued_by']}",
            username,
            "web",
            "ok",
        )
        self._join_group(row, user)
        return user

    def _join_group(self, row: Any, user: Mapping[str, Any]) -> None:  # noqa: ANN401
        """Puts a new account into its invite's group; the audit line tells the admin when not.

        The groups file is beside the store, in the folder this process owns. An account already
        made is kept whatever happens here.
        """
        group = row["group_name"]
        if not group:
            return
        groups = AccountsGroups(self.store.path.with_name(GROUPS_FILE))
        try:
            added = groups.add_member(str(group), user["user_id"])
        except (AccountsError, OSError):
            added = False
        if not added:
            self.store.audit(
                f"invite-group-not-applied:group={group}:id={row['invite_id']}:by={row['issued_by']}",
                user["username"],
                "web",
                "failed",
            )

    def reset(
        self,
        admin: str,
        name: str,
        channel: str | None = None,
        hand_over: bool = False,
        step_up: bool = False,
        base_url: str = "",
    ) -> dict[str, Any]:
        """Starts a password reset for a person (`node.user.reset`); danger, so it needs step-up.

        Args:
            admin: The admin's username.
            name: The person.
            channel: The id of one of the person's own bound chats (`AccountsBindings.list`).
            hand_over: Ask for a link for the admin to hand over; refused while a chat is bound.
            step_up: Whether the admin proved their password for this request.
            base_url: What to put before the link in the chat message (the node's address).

        Returns:
            dict[str, Any]: With a channel `{"sent": "sent to <kind>", "once": ""}`; with
            `hand_over` `{"once": <link>, "page": <text>}`. The person's devices are signed out.

        Raises:
            AccountsError: On a missing step-up, both or neither target, a chat that is not the
                person's, a hand-over while a chat is bound, or a failed send (nothing changes).
        """
        if not step_up:
            raise AccountsError(TEXT["reset.needs_step_up"])
        if channel and hand_over:
            raise AccountsError(TEXT["reset.both"])
        if not channel and not hand_over:
            raise AccountsError(TEXT["reset.no_target"])
        user = self.store.user_by_name(name)
        if self.store.password_state(user["username"], "\0") == PASSWORD_NONE:
            # Refused before anything is sent or signed out: the link could never be redeemed.
            raise AccountsError(NO_CREDENTIAL.format(name=user["username"]))
        bound = self.bindings.list(user["user_id"])
        if hand_over and bound:
            raise AccountsError(TEXT["reset.has_chat"])
        made = self._make(
            KIND_RESET,
            user["role"],
            admin,
            RESET_EXPIRY_SECONDS,
            {"user_id": user["user_id"], "hand_over": hand_over},
        )
        answer: dict[str, Any]
        if channel:
            target = next((b for b in bound if b["id"] == channel), None)
            if target is None or self.sender is None:
                self._drop(made["invite_id"])
                raise AccountsError(TEXT["reset.not_bound"])
            try:
                self.sender(
                    target["chat_kind"],
                    target["chat_identity"],
                    TEXT["reset.message"].format(link=base_url + made["link"]),
                )
            except Exception as err:
                self._drop(made["invite_id"])
                raise AccountsError(TEXT["reset.send_failed"]) from err
            answer = {"sent": TEXT["reset.sent_to"].format(kind=target["chat_kind"]), "once": ""}
            via = target["chat_kind"]
        else:
            answer = {
                "once": made["link"],
                "page": TEXT["reset.hand_over_page"].format(name=user["username"]),
            }
            via = "hand-over"
        self._end_other_resets(user["user_id"], made["invite_id"])
        self.store.revoke_sessions(user["user_id"], reason="reset")
        self.add_notice(user["user_id"], TEXT["notice.reset_issued"])
        self.store.audit(
            f"reset-issue:via={via}:id={made['invite_id']}:by={admin}",
            user["username"],
            "admin",
            "ok",
        )
        return answer

    def _end_other_resets(self, user_id: str, invite_id: str) -> None:
        """Ends the person's earlier reset links: only the newest one works."""
        self.store.db.execute(
            "UPDATE invites SET revoked = ? WHERE kind = ? AND user_id = ? AND invite_id != ?"
            " AND used IS NULL AND revoked IS NULL",
            (self.clock(), KIND_RESET, user_id, invite_id),
        )
        self.store.db.commit()

    def _drop(self, invite_id: str) -> None:
        self.store.db.execute("DELETE FROM invites WHERE invite_id = ?", (invite_id,))
        self.store.db.commit()

    def redeem_reset(self, secret: str, password: str) -> dict[str, Any]:
        """Sets the new password the person chose from a reset link; single use.

        Args:
            secret: The link's token or the short code.
            password: The person's new password.

        Returns:
            dict[str, Any]: The person.

        Raises:
            AccountsInviteError: When the link is invalid, used or expired, or the password is refused.
        """
        with AccountsInviteError.coded(self._password_code()):
            self.store.check_password(password)
        row = self._claim(secret, KIND_RESET)
        if row is None:
            raise AccountsInviteError(INVALID, TEXT["invite.invalid"])
        user = self.store.user_by_id(row["user_id"])
        if user is None:
            raise AccountsInviteError(INVALID, TEXT["invite.invalid"])
        if Enforcement.reset_refused(self.store, user):
            self._give_back(row)
            raise AccountsInviteError(COMPANY, USE_COMPANY)
        try:
            self.store.set_password(user["username"], password, session_reason="reset")
        except AccountsError as error:
            # Refused (the password policy): no password changed, so the link stays usable.
            self._give_back(row)
            raise AccountsInviteError(self._password_code(), str(error)) from error
        self.store.revoke_sessions(user["user_id"], reason="reset")
        hand = bool(row["hand_over"])
        self.add_notice(
            user["user_id"], TEXT["notice.reset_used_hand_over" if hand else "notice.reset_used"]
        )
        self.store.audit(
            f"reset-use:via={'hand-over' if hand else 'chat'}:id={row['invite_id']}:by={row['issued_by']}",
            user["username"],
            "web",
            "ok",
        )
        return user

    def add_notice(self, user_id: str, text: str) -> None:
        """Queues a notice shown at the person's next sign-in and on a chat bound later."""
        self.store.db.execute(
            "INSERT INTO notices (user_id, text, created) VALUES (?, ?, ?)",
            (user_id, text, self.clock()),
        )
        self.store.db.commit()

    def take_notices(self, user_id: str) -> list[str]:
        """Returns the person's unseen notices and marks them seen."""
        rows = self.store.db.execute(
            "SELECT notice_id, text FROM notices WHERE user_id = ? AND shown IS NULL ORDER BY notice_id",
            (user_id,),
        ).fetchall()
        now = self.clock()
        for row in rows:
            self.store.db.execute(
                "UPDATE notices SET shown = ? WHERE notice_id = ?", (now, row["notice_id"])
            )
        self.store.db.commit()
        return [r["text"] for r in rows]
