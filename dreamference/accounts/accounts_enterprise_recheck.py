"""Offboarding by a periodic re-check with the company provider (spec §4.2, owner ruling 3).

Once per interval each linked person's stored provider refresh token is used at the provider's
token endpoint. The answer is one of three:

* **yes**: the grant works and the subject is the linked one; the time is recorded;
* **no**: `invalid_grant`, or a validated answer naming another subject: the person's sessions,
  refresh tokens and pending approvals end, their keys and bindings are suspended;
* **unknown**: anything else (network, TLS, timeout, 429, 5xx, a malformed answer, a refused
  client credential, our own configuration): nothing is ended and a red line names the step.

The work goes in **rounds**. A round lists the links that can be checked, gives each an even
slot across the interval, and closes when every link has an answer. A *no* makes the round check
the rest of its links at once, so the mass-refusal guard sees the whole round before anything is
ended; the endings of a round are applied at its close. The guard holds them (red line) when more
than 20 % of the links, and at least three people, said no, until an admin confirms or releases.

State is in the account store and survives a restart: the settings, the open round with its
slots and answers, the held endings, the last round and the failing step.
"""

import json
import sqlite3
import time
from collections.abc import Callable, Mapping
from concurrent.futures import Future, ThreadPoolExecutor
from typing import Any, Final

from dreamference.accounts.accounts_enterprise_assignment import MISSING, EnterpriseAssignment
from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_links import (
    SUSPENSION_KEEP_S,
    AccountsEnterpriseLinks,
)
from dreamference.accounts.accounts_enterprise_provider import EnterpriseProvider
from dreamference.accounts.accounts_enterprise_recheck_probe import (
    GONE,
    NO,
    UNKNOWN,
    YES,
    Probe,
)
from dreamference.accounts.accounts_enterprise_store import SLOT_ACTIVE
from dreamference.accounts.accounts_store import ROLE_ADMIN

DEFAULT_HOURS: Final[int] = 4
MIN_HOURS: Final[int] = 1
MAX_HOURS: Final[int] = 24
MAX_CONCURRENT: Final[int] = 4
CALL_S: Final[float] = 10.0
IDLE_RETRY_S: Final[float] = 300.0
GUARD_SHARE: Final[float] = 0.2
GUARD_PEOPLE: Final[int] = 3
MAX_REASON: Final[int] = 80

INVALID_GRANT: Final[str] = "invalid_grant"
ID_TOKEN: Final[str] = "id_token"
EVERYONE: Final[str] = "*"

RED: Final[str] = "red"
AMBER: Final[str] = "amber"

# A provider error that points at our own side, and the step each reason code names.
STEPS: Final[dict[str, str]] = {
    "provider-unreachable": "connect",
    "provider-tls": "connect",
    "provider-timeout": "connect",
    "bad-url": "configuration",
    "air-gapped": "configuration",
    "airgapped": "configuration",
    "provider-answer": "answer",
    "token-refused": "token-endpoint",
    "invalid_client": "client-credential",
    "unauthorized_client": "client-credential",
    "invalid_request": "client-credential",
    "not-configured": "configuration",
    "no-config": "configuration",
    "secret": "client-credential",
    "secret-key": "client-credential",
    "no-id-token": "id-token",
    "jwks": "id-token",
    "signature": "id-token",
    "wrong-issuer": "id-token",
    "wrong-audience": "id-token",
    "wrong-authorized-party": "id-token",
    "no-subject": "id-token",
    "wrong-nonce": "id-token",
    "no-exp": "id-token",
    "no-iat": "id-token",
    "no-nbf": "id-token",
    "expired": "id-token",
    "not-yet-valid": "id-token",
    "userinfo": "userinfo",
    "no-access-token": "userinfo",
    "internal": "internal",
}

SCHEMA: Final[str] = """
CREATE TABLE IF NOT EXISTS enterprise_recheck_round (
    user_id TEXT PRIMARY KEY, slot REAL NOT NULL, done REAL, result TEXT, reason TEXT
);
CREATE TABLE IF NOT EXISTS enterprise_recheck_requests (
    id INTEGER PRIMARY KEY AUTOINCREMENT, user_id TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS enterprise_recheck_held (
    user_id TEXT PRIMARY KEY, held REAL NOT NULL, reason TEXT NOT NULL
);
"""


class AccountsEnterpriseRecheck:
    """The re-check of one primary: settings, rounds, endings and what Admin shows."""

    def __init__(
        self,
        links: AccountsEnterpriseLinks,
        provider: EnterpriseProvider,
        clock: Callable[[], float] | None = None,
    ) -> None:
        """Creates the round tables beside the links (idempotent)."""
        self.links = links
        self.state = links.state
        self.accounts = links.accounts
        self.db = links.db
        self.provider = provider
        self.assignment = EnterpriseAssignment(self.state)
        # Read on the scheduler thread, used by the workers (they touch no database).
        self.required: tuple[str, str] | None = None
        self.clock = clock or self.state.clock
        self.db.executescript(SCHEMA)
        self.db.commit()

    # ----- settings ----------------------------------------------------------------------

    def hours(self) -> int:
        """The interval in hours (`enterprise.recheck_hours`)."""
        try:
            value = int(self.state.state("recheck_hours") or DEFAULT_HOURS)
        except ValueError:
            return DEFAULT_HOURS
        return min(MAX_HOURS, max(MIN_HOURS, value))

    def interval(self) -> float:
        """The interval in seconds."""
        return self.hours() * 3600.0

    def set_hours(self, hours: int) -> None:
        """Changes the interval; the caller has checked the second step.

        Raises:
            EnterpriseError: `bad-hours` outside 1 to 24.
        """
        if (
            isinstance(hours, bool)
            or not isinstance(hours, int)
            or not (MIN_HOURS <= hours <= MAX_HOURS)
        ):
            raise EnterpriseError("bad-hours", f"The interval is {MIN_HOURS} to {MAX_HOURS} hours.")
        self.state.set_state("recheck_hours", str(hours))
        # A shorter interval brings the next round forward; the open round keeps its slots.
        following = float(self.state.state("recheck_next") or 0)
        if following > self.clock() + hours * 3600:
            self.state.set_state("recheck_next", str(self.clock() + hours * 3600))
        self.audit("-", "interval", f"hours-{hours}")

    def off_reason(self) -> str:
        """Why the re-check is switched off, or empty while it runs."""
        return self.state.state("recheck_off")

    def switch_off(self, reason: str) -> None:
        """Switches the re-check off for good, with the audited reason (second step checked).

        Raises:
            EnterpriseError: `no-reason` without a reason.
        """
        reason = " ".join(str(reason).split())[:MAX_REASON]
        if not reason:
            raise EnterpriseError("no-reason", "Switching the re-check off needs a reason.")
        self.state.set_state("recheck_off", reason)
        self.audit("-", "off", "off-" + reason.replace(" ", "_"))

    def switch_on(self) -> None:
        """Switches the re-check on again."""
        self.state.set_state("recheck_off", "")
        self.audit("-", "on", "on")

    def audit(self, name: str, client: str, result: str) -> None:
        """One journal line of the re-check."""
        self.accounts.audit("oidc-recheck", name, client, result)

    # ----- the call ----------------------------------------------------------------------

    def probe(
        self, link: Mapping[str, Any], config: dict[str, Any] | None, secret: str, token: str
    ) -> Probe:
        """Asks the provider about one link. Touches no database: it runs on a worker thread."""
        if config is None or not secret or not token:
            return Probe(UNKNOWN, "not-configured")
        deadline = time.monotonic() + CALL_S
        fields = {"grant_type": "refresh_token", "refresh_token": token}
        try:
            answer = self.provider.token_request(config, secret, fields, deadline)
        except EnterpriseError as error:
            return Probe(NO if error.code == INVALID_GRANT else UNKNOWN, error.code)
        except Exception:  # noqa: BLE001 - one answer for a bug, never an ending
            return Probe(UNKNOWN, "internal")
        rotated = answer.get("refresh_token")
        kept = rotated if isinstance(rotated, str) and rotated else ""
        return self.judge(link, config, answer, kept, deadline)

    def judge(
        self,
        link: Mapping[str, Any],
        config: dict[str, Any],
        answer: dict[str, Any],
        kept: str,
        deadline: float,
    ) -> Probe:
        """Whether a successful grant still names the linked person."""
        try:
            subject, issuer, claims = self.named(answer, config, deadline)
            if ID_TOKEN in answer:
                found = EnterpriseAssignment.judge(
                    self.required,
                    self.provider,
                    config,
                    claims,
                    answer.get("access_token"),
                    deadline,
                )
            else:
                found = EnterpriseAssignment.judge_claims(self.required, claims)
        except EnterpriseError as error:
            return Probe(UNKNOWN, error.code, kept)
        except Exception:  # noqa: BLE001
            return Probe(UNKNOWN, "internal", kept)
        if subject != link["sub"] or issuer != link["iss"]:
            return Probe(NO, "other-subject", kept)
        if found == MISSING:
            return Probe(NO, "unassigned", kept)
        return Probe(YES, "", kept)

    def named(
        self, answer: dict[str, Any], config: dict[str, Any], deadline: float
    ) -> tuple[str, str, dict[str, Any]]:
        """The subject, issuer and claims a refresh answer names: its ID token, else userinfo."""
        if ID_TOKEN in answer:
            claims = self.provider.validate_id_token(answer["id_token"], config, None, deadline)
            return claims["sub"], claims["iss"], claims
        access = answer.get("access_token")
        if not isinstance(access, str) or not access:
            raise EnterpriseError("no-access-token", "The refresh answer had no access token.")
        info = self.provider.userinfo_claims(config, access, deadline)
        return info["sub"], config["issuer"], info

    # ----- rounds ------------------------------------------------------------------------

    def checkable(self) -> list[dict[str, Any]]:
        """The links with a stored token that belong to the active client, by user ID."""
        rows = [link for link in self.links.links() if link["refresh"] and not link["review"]]
        return sorted(rows, key=lambda link: link["user_id"])

    def open_round(self, now: float, everyone_now: bool = False) -> int:
        """Starts a round: every checkable link gets an even slot across the interval.

        Returns:
            int: How many links are in the round.
        """
        rows = self.checkable()
        span = 0.0 if everyone_now else self.interval()
        with self.links.writing() as db:
            db.execute("DELETE FROM enterprise_recheck_round")
            for index, link in enumerate(rows):
                db.execute(
                    "INSERT INTO enterprise_recheck_round (user_id, slot) VALUES (?, ?)",
                    (link["user_id"], now + span * index / len(rows)),
                )
            self.set_state_in(db, "recheck_round_start", str(now))
            self.set_state_in(db, "recheck_round_forced", "1" if everyone_now else "")
        return len(rows)

    @staticmethod
    def set_state_in(db: sqlite3.Connection, name: str, value: str) -> None:
        """A state value inside the caller's transaction."""
        db.execute("INSERT OR REPLACE INTO enterprise_state VALUES (?, ?)", (name, value))

    def tick(self) -> dict[str, int]:
        """One step of the schedule: requests, due checks, a close. Safe to call often.

        Returns:
            dict[str, int]: How many links were checked and how many rounds closed.
        """
        now = self.clock()
        did = {"checked": 0, "closed": 0}
        self.finish_suspensions(now)
        if self.off_reason() or self.state.config(SLOT_ACTIVE) is None:
            return did
        did["checked"] += self.requested(now)
        if self.db.execute("SELECT 1 FROM enterprise_recheck_round LIMIT 1").fetchone() is None:
            if now < float(self.state.state("recheck_next") or 0):
                return did
            if self.open_round(now) == 0:
                self.state.set_state("recheck_next", str(now + IDLE_RETRY_S))
                return did
        did["checked"] += self.run_due(now)
        if (
            self.db.execute(
                "SELECT 1 FROM enterprise_recheck_round WHERE done IS NULL LIMIT 1"
            ).fetchone()
            is None
            and self.db.execute("SELECT 1 FROM enterprise_recheck_round LIMIT 1").fetchone()
        ):
            self.close_round(now)
            did["closed"] += 1
        return did

    def run_due(self, now: float) -> int:
        """Checks the links whose slot has come, four at a time; a *no* pulls the rest forward."""
        total = 0
        while True:
            due = self.db.execute(
                "SELECT user_id FROM enterprise_recheck_round WHERE done IS NULL AND slot <= ?"
                " ORDER BY slot, user_id LIMIT ?",
                (now, MAX_CONCURRENT),
            ).fetchall()
            if not due:
                return total
            total += self.check_batch([row["user_id"] for row in due], now, in_round=True)

    def client_secret(self, config: dict[str, Any] | None) -> tuple[str, str]:
        """The client secret, or empty and the reason code when ours cannot be read."""
        try:
            return (self.state.client_secret(config) if config else ""), ""
        except EnterpriseError as error:
            return "", error.code

    def prepare(
        self, user_id: str, secret_error: str
    ) -> tuple[dict[str, Any] | None, str, Probe | None]:
        """A person's link with its username, the token to use, and an answer when no call is due."""
        link = self.links.link_for_user(user_id)
        person = self.accounts.user_by_id(user_id)
        if link is None or person is None:
            return None, "", Probe(GONE)
        link = {**link, "username": person["username"]}
        if link["review"]:
            return link, "", Probe(GONE)
        try:
            token = self.links.open_refresh(link)
        except EnterpriseError as error:
            return link, "", Probe(UNKNOWN, error.code)
        if secret_error:
            return link, "", Probe(UNKNOWN, secret_error)
        return (link, token, None) if token else (link, "", Probe(GONE))

    @classmethod
    def settled(cls, future: "Future[Probe]") -> Probe:
        """A worker's answer; a bug in it is an unknown, never an ending."""
        try:
            return future.result()
        except Exception:  # noqa: BLE001
            return Probe(UNKNOWN, "internal")

    def check_batch(self, user_ids: list[str], now: float, in_round: bool) -> int:
        """Probes up to four people at once and records each answer."""
        config = self.state.config(SLOT_ACTIVE)
        secret, secret_error = self.client_secret(config)
        self.required = self.assignment.setting()
        prepared = {user_id: self.prepare(user_id, secret_error) for user_id in user_ids}
        answers: dict[str, Probe] = {}
        with ThreadPoolExecutor(max_workers=MAX_CONCURRENT) as pool:
            futures = {
                user_id: pool.submit(self.probe, link, config, secret, token)
                for user_id, (link, token, ready) in prepared.items()
                if ready is None and link is not None
            }
            answers = {user_id: self.settled(future) for user_id, future in futures.items()}
        for user_id, (link, _token, ready) in prepared.items():
            self.record(user_id, link, ready or answers[user_id], now, in_round)
        return len(prepared)

    def record(
        self, user_id: str, link: dict[str, Any] | None, probe: Probe, now: float, in_round: bool
    ) -> None:
        """Stores one answer: the rotated token first, then the result and its journal line."""
        if link is not None and probe.refresh:
            self.links.keep_refresh(link["iss"], link["sub"], probe.refresh)
        if link is not None and probe.result != GONE:
            with self.db:
                self.db.execute(
                    "UPDATE enterprise_links SET check_result = ?,"
                    " checked = CASE WHEN ? = 'yes' THEN ? ELSE checked END WHERE user_id = ?",
                    (probe.result, probe.result, now, user_id),
                )
            if probe.result != YES:
                self.audit(link["username"], "-", f"{probe.result}-{probe.reason}")
        if in_round:
            with self.db:
                self.db.execute(
                    "UPDATE enterprise_recheck_round SET done = ?, result = ?, reason = ?"
                    " WHERE user_id = ?",
                    (now, probe.result, probe.reason, user_id),
                )
            if probe.result == NO:
                self.pull_forward(now)
        elif probe.result == NO and link is not None:
            self.end_person(user_id)

    def pull_forward(self, now: float) -> None:
        """The rest of the round is checked at once, and the next round follows the close."""
        with self.db:
            self.db.execute(
                "UPDATE enterprise_recheck_round SET slot = ? WHERE done IS NULL AND slot > ?",
                (now, now),
            )
            self.db.execute(
                "INSERT OR REPLACE INTO enterprise_state VALUES ('recheck_round_forced', '1')"
            )

    def requested(self, now: float) -> int:
        """The people an admin asked to check now (`ragon-admin ... recheck now`)."""
        rows = self.db.execute("SELECT id, user_id FROM enterprise_recheck_requests").fetchall()
        if not rows:
            return 0
        with self.db:
            self.db.execute(
                "DELETE FROM enterprise_recheck_requests WHERE id <= ?",
                (max(r["id"] for r in rows),),
            )
        ids = {row["user_id"] for row in rows}
        if EVERYONE in ids:
            self.open_round(now, everyone_now=True)
            return 0
        total = 0
        for start in range(0, len(ids), MAX_CONCURRENT):
            total += self.check_batch(sorted(ids)[start : start + MAX_CONCURRENT], now, False)
        return total

    def ask_now(self, user_id: str | None) -> None:
        """Queues a check of one person (a user ID) or of everyone (None) for the service."""
        with self.db:
            self.db.execute(
                "INSERT INTO enterprise_recheck_requests (user_id) VALUES (?)",
                (user_id or EVERYONE,),
            )

    # ----- the close of a round ----------------------------------------------------------

    def close_round(self, now: float) -> dict[str, Any]:
        """Counts a finished round, applies or holds its endings, and plans the next round."""
        rows = [
            dict(row)
            for row in self.db.execute(
                "SELECT r.*, u.username FROM enterprise_recheck_round r"
                " LEFT JOIN users u USING (user_id)"
            )
        ]
        counted = [row for row in rows if row["result"] != GONE]
        yes = [row for row in counted if row["result"] == YES]
        refused = [row for row in counted if row["result"] == NO]
        unknown = [row for row in counted if row["result"] == UNKNOWN]
        start = float(self.state.state("recheck_round_start") or now)
        forced = bool(self.state.state("recheck_round_forced"))
        following = now if forced else max(now, start + self.interval())
        number = int(self.state.state("recheck_rounds") or 0) + 1
        self.state.set_state("recheck_rounds", str(number))
        summary = {
            "round": number,
            "closed": now,
            "links": len(counted),
            "yes": len(yes),
            "no": len(refused),
            "unknown": len(unknown),
            "held": 0,
            "ended": 0,
        }
        self.audit("-", "-", f"round-yes-{len(yes)}-no-{len(refused)}-unknown-{len(unknown)}")
        trips = self.guard_trips(len(refused), len(counted))
        with self.links.writing() as db:
            for row in yes:
                db.execute(
                    "DELETE FROM enterprise_recheck_held WHERE user_id = ?", (row["user_id"],)
                )
            db.execute("DELETE FROM enterprise_recheck_round")
        # Only after the recovered people left the hold: a hold nobody is in holds no one.
        held_now = trips or bool(self.held_users())
        if held_now:
            self.hold([row["user_id"] for row in refused], now, len(refused), len(counted))
            summary["held"] = len(self.held_users())
        else:
            for row in refused:
                self.end_person(row["user_id"])
                summary["ended"] += 1
        if not self.held_users():
            self.state.set_state("recheck_guard", "")
        self.note_unknown(unknown, now)
        self.state.set_state("recheck_last", json.dumps(summary))
        self.state.set_state("recheck_next", str(following))
        self.state.set_state("recheck_round_forced", "")
        return summary

    @classmethod
    def guard_trips(cls, refused: int, links: int) -> bool:
        """More than 20 % of the links and at least three people (spec §4.2)."""
        return refused >= GUARD_PEOPLE and links > 0 and refused / links > GUARD_SHARE

    def held_users(self) -> list[str]:
        """The people whose endings wait for an admin's decision."""
        rows = self.db.execute("SELECT user_id FROM enterprise_recheck_held").fetchall()
        return [row["user_id"] for row in rows]

    def hold(self, user_ids: list[str], now: float, refused: int, links: int) -> None:
        """Keeps a round's endings back and raises the red line."""
        fresh = [user for user in user_ids if user not in self.held_users()]
        with self.links.writing() as db:
            for user_id in user_ids:
                db.execute(
                    "INSERT OR IGNORE INTO enterprise_recheck_held VALUES (?, ?, 'refused')",
                    (user_id, now),
                )
            self.set_state_in(
                db, "recheck_guard", json.dumps({"since": now, "refused": refused, "links": links})
            )
        if fresh:
            self.audit("-", "-", f"guard-held-{len(fresh)}-of-{links}")

    def confirm(self) -> int:
        """An admin confirms the held endings (second step checked by the caller).

        Returns:
            int: How many people were ended.
        """
        ended = 0
        for user_id in self.held_users():
            with self.db:
                self.db.execute("DELETE FROM enterprise_recheck_held WHERE user_id = ?", (user_id,))
            if self.links.link_for_user(user_id) is not None:
                self.end_person(user_id)
                ended += 1
        self.state.set_state("recheck_guard", "")
        self.audit("-", "-", f"guard-confirmed-{ended}")
        return ended

    def release(self) -> int:
        """An admin releases the round: nobody is ended, the next round decides again."""
        held = len(self.held_users())
        with self.db:
            self.db.execute("DELETE FROM enterprise_recheck_held")
        self.state.set_state("recheck_guard", "")
        self.audit("-", "-", f"guard-released-{held}")
        return held

    def note_unknown(self, unknown: list[dict[str, Any]], now: float) -> None:
        """The red line of a failed round names the step; a clean round takes it away."""
        if not unknown:
            self.state.set_state("recheck_unknown", "")
            return
        code = unknown[0]["reason"] or "internal"
        before = self.state.state("recheck_unknown")
        since = json.loads(before)["since"] if before else now
        step = STEPS.get(code, "answer")
        self.state.set_state(
            "recheck_unknown",
            json.dumps({"step": step, "code": code, "people": len(unknown), "since": since}),
        )

    # ----- endings -----------------------------------------------------------------------

    def end_person(self, user_id: str) -> dict[str, int]:
        """The provider refuses this person: sessions and approvals end, keys and bindings pause.

        Sessions and refresh tokens (web, terminal, desktop, Forgejo grants) are revoked, the
        pending device and pairing approvals are cancelled, and the link is suspended, which
        refuses the person's keys (ordinary and scoped Admin), bindings, password and any session
        opened meanwhile from now on. A linked local admin keeps password sign-in (rulings 4, 7).

        Returns:
            dict[str, int]: What was ended, by kind.
        """
        link = self.links.link_for_user(user_id)
        user = self.accounts.user_by_id(user_id)
        if link is None or user is None:
            return {}
        sessions = self.accounts.revoke_sessions(user_id)
        keys = self.db.execute(
            "SELECT COUNT(*) FROM keys WHERE user_id = ? AND revoked IS NULL", (user_id,)
        ).fetchone()[0]
        bindings = self.db.execute(
            "SELECT COUNT(*) FROM bindings WHERE user_id = ?", (user_id,)
        ).fetchone()[0]
        with self.links.writing() as db:
            approvals = db.execute(
                "DELETE FROM device_codes WHERE approved_user_id = ? AND consumed = 0", (user_id,)
            ).rowcount
            approvals += db.execute(
                "DELETE FROM pairing_codes WHERE user_id = ?", (user_id,)
            ).rowcount
            db.execute("DELETE FROM enterprise_handoffs WHERE user_id = ?", (user_id,))
            db.execute("DELETE FROM enterprise_link_requests WHERE user_id = ?", (user_id,))
            db.execute("DELETE FROM enterprise_company_sessions WHERE user_id = ?", (user_id,))
            db.execute(
                "INSERT OR REPLACE INTO enterprise_cutoffs VALUES (?, ?)", (user_id, time.time())
            )
        self.links.suspend(user_id)
        ended = {"sessions": sessions, "keys": keys, "bindings": bindings, "approvals": approvals}
        what = "-".join(f"{name}-{count}" for name, count in ended.items())
        self.audit(user["username"], "-", f"ended-{what}")
        return ended

    def finish_suspensions(self, now: float) -> int:
        """After 30 days of suspension the keys and bindings are revoked for good (§4.2)."""
        rows = self.db.execute(
            "SELECT l.user_id, u.username FROM enterprise_links l JOIN users u USING (user_id)"
            " WHERE l.suspended IS NOT NULL AND l.suspended < ? AND u.removed IS NULL",
            (now - SUSPENSION_KEEP_S,),
        ).fetchall()
        total = 0
        for row in rows:
            with self.links.writing() as db:
                keys = db.execute(
                    "UPDATE keys SET revoked = ? WHERE user_id = ? AND revoked IS NULL",
                    (now, row["user_id"]),
                ).rowcount
                bindings = db.execute(
                    "DELETE FROM bindings WHERE user_id = ?", (row["user_id"],)
                ).rowcount
            if keys or bindings:
                self.audit(row["username"], "-", f"revoked-keys-{keys}-bindings-{bindings}")
            total += keys + bindings
        return total

    # ----- what Admin and the node's health show -----------------------------------------

    def lines(self) -> list[dict[str, str]]:
        """The red and amber lines: `level`, `code` and a sentence naming what to do."""
        lines: list[dict[str, str]] = []
        off = self.off_reason()
        if off:
            lines.append(
                {
                    "level": AMBER,
                    "code": "recheck-off",
                    "text": "The provider re-check is switched off: offboarding is local removal.",
                }
            )
        guard = self.state.state("recheck_guard")
        if guard:
            held = json.loads(guard)
            lines.append(
                {
                    "level": RED,
                    "code": "guard-held",
                    "text": f"The provider refused {len(self.held_users())} of {held['links']}"
                    " people in one round; nothing was ended. Fix the provider application, or"
                    " confirm the endings (`ragon-admin node sso recheck confirm`).",
                }
            )
        failing = self.state.state("recheck_unknown")
        if failing:
            found = json.loads(failing)
            lines.append(
                {
                    "level": RED,
                    "code": "recheck-failing",
                    "text": f"The provider re-check fails at the step {found['step']}"
                    f" ({found['code']}); nothing was ended and it is retried next interval.",
                }
            )
        for link in self.links.links():
            if link["suspended"] is not None and link["role"] == ROLE_ADMIN:
                lines.append(
                    {
                        "level": RED,
                        "code": "admin-refused",
                        "text": f"Administrator {link['username']} refused by the provider:"
                        " demote or remove them locally.",
                    }
                )
        unchecked = [link["username"] for link in self.links.links() if not link["refresh"]]
        if unchecked:
            lines.append(
                {
                    "level": AMBER,
                    "code": "unchecked",
                    "text": f"{len(unchecked)} linked people have no stored provider token and"
                    " are not re-checked until they sign in with the company again: "
                    + ", ".join(unchecked[:10]),
                }
            )
        return lines

    def status(self) -> dict[str, Any]:
        """Settings, the last and the open round, and the lines, for Admin and the CLI."""
        total = self.db.execute("SELECT COUNT(*) FROM enterprise_recheck_round").fetchone()[0]
        done = self.db.execute(
            "SELECT COUNT(*) FROM enterprise_recheck_round WHERE done IS NOT NULL"
        ).fetchone()[0]
        last = self.state.state("recheck_last")
        return {
            "hours": self.hours(),
            "off": self.off_reason(),
            "last_round": json.loads(last) if last else None,
            "open_round": {"links": total, "done": done},
            "next_round": float(self.state.state("recheck_next") or 0),
            "held": len(self.held_users()),
            "lines": self.lines(),
        }
