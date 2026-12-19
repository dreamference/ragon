"""The activation preview of Required (spec §5 point 1, §6.3).

What an admin sees before switching to Required, and the conditions that must hold: a tested
provider revision, at least one company sign-in that succeeded, at least one local admin whose
password meets the policy, every member able to enforce Required, and no exposed member serving
anonymous model work. Nothing here changes the store; nothing it shows is a secret (usernames,
counts, node names and releases only).

Two inputs come from other parts and are passed in, so a test can supply them:

- the members and the release each one advertises (default: the paired nodes, as seen on the
  network now; a member not seen counts as unable);
- the password-policy verdict per account (default: the policy's `password_checks` table when this
  build has it; without it every verdict is unknown and Required cannot be activated).
"""

import ipaddress
import sqlite3
import time
from collections.abc import Callable
from typing import Any, Final

from dreamference.accounts.accounts_enterprise_enforcement import AccountsEnterpriseEnforcement
from dreamference.accounts.accounts_enterprise_store import SLOT_ACTIVE, AccountsEnterpriseStore
from dreamference.accounts.accounts_store import (
    PASSWORD_EMPTY,
    PASSWORD_NONE,
    ROLE_ADMIN,
)

Members = Callable[[], list[tuple[str, str | None]]]
Verdicts = Callable[[], dict[str, str] | None]

MIN_ENFORCING_RELEASE: Final[tuple[int, int, int]] = (0, 9, 11)
ANONYMOUS_DAYS: Final[int] = 2
DAY_S: Final[int] = 86400
VERDICT_OK: Final[str] = "ok"
VERDICT_BELOW: Final[str] = "below"
VERDICT_UNCHECKED: Final[str] = "unchecked"
VERDICT_UNKNOWN: Final[str] = "unknown"
PASSWORD_SET: Final[str] = "set"
LOOPBACK_WORDS: Final[frozenset[str]] = frozenset({"", "-", "local", "localhost", "loopback"})
BLOCKER_TEXT: Final[dict[str, str]] = {
    "untested": "No provider revision has passed the configuration test.",
    "no-company-sign-in": "Nobody has signed in with the company account yet.",
    "no-admin-password": "No local admin has a password known to meet the password policy.",
    "members": "A member cannot enforce Required: {names}.",
    "anonymous": "An exposed member serves model requests without a credential: {names}.",
}


class AccountsEnterprisePreview:
    """Reads what switching to Required would mean, and whether it may be switched on now."""

    def __init__(
        self,
        state: AccountsEnterpriseStore,
        members: Members | None = None,
        verdicts: Verdicts | None = None,
        clock: Callable[[], float] | None = None,
    ) -> None:
        """Binds the preview to a primary's enterprise state.

        Args:
            state: The primary's enterprise state.
            members: The paired members and their advertised releases (None: browse now).
            verdicts: Password-policy verdicts by user ID (None: the policy table, if any).
            clock: The time source, for the anonymous-request window.
        """
        self.state = state
        self.store = state.accounts
        self.db = state.db
        self.members = members or self.paired_members
        self.verdicts = verdicts or self.policy_verdicts
        self.clock = clock or time.time

    # ----- sources ----------------------------------------------------------------------------

    @classmethod
    def paired_members(cls) -> list[tuple[str, str | None]]:
        """The paired members and the release each advertises now (None: not seen)."""
        from dreamference.node.node_browser import NodeBrowser
        from dreamference.node.node_pairing import NodePairing

        try:
            seen = {str(entry.get("node")): entry.get("version") for entry in NodeBrowser.browse()}
        except OSError:
            seen = {}
        members = []
        for record in NodePairing.paired():
            release = seen.get(str(record.get("node")))
            members.append((str(record.get("name")), str(release) if release else None))
        return members

    def policy_verdicts(self) -> dict[str, str] | None:
        """Verdicts of the password policy (§6.3) by user ID; None when this build has none."""
        try:
            rows = self.db.execute("SELECT user_id, below_policy FROM password_checks").fetchall()
        except sqlite3.OperationalError:
            return None
        return {str(row[0]): VERDICT_BELOW if row[1] else VERDICT_OK for row in rows}

    @classmethod
    def can_enforce(cls, release: str | None) -> bool:
        """Whether an advertised release (`0.9.11`, `0.9.11-rc.2`, `1.0.0`) knows Required."""
        if not release:
            return False
        base = release.split("-", 1)[0].split("+", 1)[0]
        pieces = base.split(".")
        # `int()` also reads "+9", "9_0", " 9" and non-ASCII digits: only plain ASCII digits count.
        if not all(piece.isascii() and piece.isdigit() for piece in pieces):
            return False
        try:
            parts = tuple(int(piece) for piece in pieces)
        except ValueError:  # a piece of thousands of digits is over int()'s limit
            return False
        width = len(MIN_ENFORCING_RELEASE)
        return len(parts) >= width and parts[:width] >= MIN_ENFORCING_RELEASE

    @classmethod
    def exposed(cls, source: str) -> bool:
        """Whether a counted request came from another machine (not this node's loopback)."""
        if source.lower() in LOOPBACK_WORDS:
            return False
        try:
            return not ipaddress.ip_address(source.split("%", 1)[0]).is_loopback
        except ValueError:
            return True

    # ----- the preview ------------------------------------------------------------------------

    def people(self) -> list[dict[str, Any]]:
        """Every live person (no service account) with what the preview needs to know."""
        linked: dict[str, dict[str, Any]] = {}
        try:
            for row in self.db.execute("SELECT user_id, refresh, suspended FROM enterprise_links"):
                linked[str(row[0])] = {"refresh": bool(row[1]), "suspended": row[2] is not None}
        except sqlite3.OperationalError:
            pass
        live_sessions = dict(
            self.db.execute(
                "SELECT user_id, COUNT(*) FROM tokens WHERE revoked IS NULL GROUP BY user_id"
            ).fetchall()
        )
        live_keys = dict(
            self.db.execute(
                "SELECT user_id, COUNT(*) FROM keys WHERE revoked IS NULL GROUP BY user_id"
            ).fetchall()
        )
        people = []
        for row in self.db.execute(
            "SELECT user_id, username, role FROM users WHERE removed IS NULL AND service = 0"
            " ORDER BY username_lower"
        ).fetchall():
            user_id, username, role = str(row[0]), str(row[1]), str(row[2])
            state = self.store.password_state(username, "\0")
            people.append(
                {
                    "user_id": user_id,
                    "username": username,
                    "admin": role == ROLE_ADMIN,
                    "password": state if state in (PASSWORD_EMPTY, PASSWORD_NONE) else PASSWORD_SET,
                    "link": linked.get(user_id),
                    "sessions": int(live_sessions.get(user_id, 0)),
                    "keys": int(live_keys.get(user_id, 0)),
                }
            )
        return people

    def anonymous(self) -> list[dict[str, Any]]:
        """Nodes that served model requests without a credential to another machine lately."""
        since = time.strftime("%Y-%m-%d", time.gmtime(self.clock() - ANONYMOUS_DAYS * DAY_S))
        try:
            rows = self.db.execute(
                "SELECT node_id, source, SUM(requests) FROM unauthenticated_usage"
                " WHERE day >= ? AND requests > 0 GROUP BY node_id, source",
                (since,),
            ).fetchall()
        except sqlite3.OperationalError:
            return []
        totals: dict[str, int] = {}
        for node_id, source, requests in rows:
            if self.exposed(str(source or "")):
                totals[str(node_id)] = totals.get(str(node_id), 0) + int(requests or 0)
        names = self.node_names()
        return [
            {"node": names.get(node_id, node_id), "requests": count}
            for node_id, count in sorted(totals.items())
        ]

    @classmethod
    def node_names(cls) -> dict[str, str]:
        """Node IDs to names, from the pairings and this node's own ID."""
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.node.node_pairing import NodePairing

        names = {
            str(record.get("node")): str(record.get("name")) for record in NodePairing.paired()
        }
        try:
            own = NodeIdentity.read()
        except OSError:
            own = None
        if own:
            names[str(own)] = "this node"
        return names

    def preview(self) -> dict[str, Any]:
        """The activation preview: who keeps what, who is at risk, and what blocks Required.

        Returns:
            dict[str, Any]: `mode`, `revision`, the lists `localOnlyLive`, `emptyPassword`,
                `belowPolicy` (None while the policy gives no verdicts), `noPassword`,
                `companyOnly`, `uncheckedLinks`, `admins`, `members`, `anonymous`, the
                `conditions` and the `blockers` (codes with text) that refuse activation.
        """
        verdicts = self.verdicts()
        people = self.people()
        admins = []
        for person in (p for p in people if p["admin"]):
            if person["password"] != PASSWORD_SET:
                verdict = person["password"]
            elif verdicts is None:
                verdict = VERDICT_UNKNOWN
            else:
                verdict = verdicts.get(person["user_id"], VERDICT_UNCHECKED)
            admins.append({"username": person["username"], "policy": verdict})
        members = [
            {"name": name, "release": release, "canEnforce": self.can_enforce(release)}
            for name, release in self.members()
        ]
        anonymous = self.anonymous()
        conditions = {
            "testedRevision": self.state.config(SLOT_ACTIVE) is not None,
            "companySignIn": any(p["link"] is not None for p in people),
            "adminPassword": any(a["policy"] == VERDICT_OK for a in admins),
            "membersEnforce": all(m["canEnforce"] for m in members),
            "noAnonymous": not anonymous,
        }
        blockers = self.blockers(conditions, members, anonymous)
        return {
            "mode": self.state.mode(),
            "revision": AccountsEnterpriseEnforcement.revision(self.store),
            "localOnlyLive": [
                {"username": p["username"], "sessions": p["sessions"], "keys": p["keys"]}
                for p in people
                if p["link"] is None and (p["sessions"] or p["keys"])
            ],
            "emptyPassword": [p["username"] for p in people if p["password"] == PASSWORD_EMPTY],
            "belowPolicy": None
            if verdicts is None
            else [
                p["username"]
                for p in people
                if p["password"] == PASSWORD_SET and verdicts.get(p["user_id"]) == VERDICT_BELOW
            ],
            "noPassword": [
                p["username"] for p in people if p["password"] == PASSWORD_NONE and not p["link"]
            ],
            "companyOnly": [
                p["username"] for p in people if p["password"] == PASSWORD_NONE and p["link"]
            ],
            "uncheckedLinks": [
                p["username"] for p in people if p["link"] is not None and not p["link"]["refresh"]
            ],
            "admins": admins,
            "members": members,
            "anonymous": anonymous,
            "conditions": conditions,
            "blockers": blockers,
        }

    @classmethod
    def blockers(
        cls,
        conditions: dict[str, bool],
        members: list[dict[str, Any]],
        anonymous: list[dict[str, Any]],
    ) -> list[dict[str, str]]:
        """The conditions that refuse activation, each with a code and a sentence."""
        found = []
        for code, key in (
            ("untested", "testedRevision"),
            ("no-company-sign-in", "companySignIn"),
            ("no-admin-password", "adminPassword"),
        ):
            if not conditions[key]:
                found.append({"code": code, "text": BLOCKER_TEXT[code]})
        if not conditions["membersEnforce"]:
            names = ", ".join(
                f"{m['name']} ({m['release'] or 'release unknown'})"
                for m in members
                if not m["canEnforce"]
            )
            found.append({"code": "members", "text": BLOCKER_TEXT["members"].format(names=names)})
        if not conditions["noAnonymous"]:
            names = ", ".join(str(a["node"]) for a in anonymous)
            found.append(
                {"code": "anonymous", "text": BLOCKER_TEXT["anonymous"].format(names=names)}
            )
        return found
