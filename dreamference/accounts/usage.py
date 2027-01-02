"""Usage counters for Admin mode (specs/DREAMFERENCE_RAGON_ADMIN_UI.md §7.4, RQ-12.1, RQ-12.2).

Four counters per user and UTC day, counts only:

- `devices`: signed-in devices, the user's live refresh tokens, sampled from the account store;
- `sessions`: the day's observed peak of local browser sign-ins and live public web sessions;
- `tokens`: input plus output tokens, read from the AUTH usage ledger (`AccountsStore.usage`), the
  one place tokens are counted, so nothing is counted twice;
- `api_keys`: the user's live API keys, sampled from the account store.

`report` answers any period the counters hold, by user, by group or by day, and `to_csv` exports
it. Nothing here stores or returns text a person wrote: the only strings kept are user ids and
UTC dates, and `ingest` refuses any field it does not know, so a message can never ride in.
"""

import csv
import io
import re
import time
from collections.abc import Callable, Mapping
from typing import Any, Final

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_store import PUBLIC_WEB_MACHINE, USERNAME_PATTERN, AccountsStore

SCHEMA: Final[str] = """
CREATE TABLE IF NOT EXISTS usage_counters (
    day TEXT NOT NULL, user_id TEXT NOT NULL,
    devices INTEGER NOT NULL DEFAULT 0, sessions INTEGER NOT NULL DEFAULT 0,
    api_keys INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (day, user_id)
);
"""
COUNTERS: Final[tuple[str, ...]] = ("devices", "sessions", "tokens", "api_keys")
BY_USER: Final[str] = "user"
BY_GROUP: Final[str] = "group"
USER_ID: Final[str] = "user_id"
BY_DAY: Final[str] = "day"
GROUPINGS: Final[tuple[str, ...]] = (BY_USER, BY_GROUP, BY_DAY)
DAY_FORMAT: Final[re.Pattern[str]] = re.compile(r"^\d{4}-\d{2}-\d{2}$")
WEB_CLIENT_ID: Final[str] = "ragon-web"
RETENTION_DAYS: Final[int] = 400
MAX_USERS: Final[int] = 500
MAX_COUNT: Final[int] = 1_000_000
SNAPSHOT_KEYS: Final[frozenset[str]] = frozenset({"day", "users"})
SNAPSHOT_USER_KEYS: Final[frozenset[str]] = frozenset({"user", "sessions"})
NO_GROUP: Final[str] = ""
CSV_FORMULA_START: Final[tuple[str, ...]] = ("=", "+", "-", "@", "\t", "\r")

# User-facing text, kept in one place until the translation table (row A3) takes it over.
TEXT: Final[dict[str, str]] = {
    "bad_day": "The date must be YYYY-MM-DD.",
    "bad_period": "The start date is after the end date.",
    "bad_by": "Group the usage by user, group or day.",
    "bad_snapshot": "The usage snapshot has an unknown or malformed field.",
    "too_many": "The usage snapshot lists too many users.",
    "column_user": "user",
    "column_group": "group",
    "column_day": "day",
    "column_devices": "signed-in devices",
    "column_sessions": "web sessions (peak)",
    "column_tokens": "tokens",
    "column_api_keys": "API keys",
}


class UsageCounters:
    """The usage counters of one primary, over its `AccountsStore`."""

    def __init__(self, store: AccountsStore, clock: Callable[[], float] = time.time) -> None:
        """Creates the counter table if missing.

        Args:
            store: The account store.
            clock: Seconds since the epoch; replaced in tests.
        """
        self.store = store
        self.clock = clock
        store.db.executescript(SCHEMA)

    def today(self) -> str:
        """Today's UTC date."""
        return time.strftime("%Y-%m-%d", time.gmtime(self.clock()))

    def sample(self, user_id: str | None = None) -> int:
        """Records today's account peaks, pruning old rows during the all-user sample."""
        day, db = self.today(), self.store.db
        users = db.execute(
            "SELECT user_id FROM users WHERE removed IS NULL AND service = 0"
            " AND (? IS NULL OR user_id = ?)",
            (user_id, user_id),
        ).fetchall()
        for row in users:
            uid = row["user_id"]
            devices = db.execute(
                "SELECT COUNT(*) FROM (SELECT DISTINCT client_id, machine FROM tokens"
                " WHERE user_id = ? AND revoked IS NULL)",
                (uid,),
            ).fetchone()[0]
            keys = db.execute(
                "SELECT COUNT(*) FROM keys WHERE user_id = ? AND revoked IS NULL", (uid,)
            ).fetchone()[0]
            sessions = self._local_web_sessions(uid)
            if user_id is None or devices or keys or sessions:
                self._upsert(day, uid, devices=devices, api_keys=keys, sessions=sessions)
        if user_id is None:
            cutoff = time.strftime("%Y-%m-%d", time.gmtime(self.clock() - RETENTION_DAYS * 86400))
            db.execute("DELETE FROM usage_counters WHERE day < ?", (cutoff,))
        db.commit()
        return len(users)

    def _local_web_sessions(self, user_id: str) -> int:
        """Browser sign-ins owned by Accounts. The public listener owns its own lifetimes."""
        return int(
            self.store.db.execute(
                "SELECT COUNT(*) FROM tokens WHERE user_id = ? AND revoked IS NULL"
                " AND client_id = ? AND machine != ?",
                (user_id, WEB_CLIENT_ID, PUBLIC_WEB_MACHINE),
            ).fetchone()[0]
        )

    def note_public_web_sessions(self, user_id: str, count: object) -> None:
        """Records the web listener's live count alongside local browser sign-ins."""
        self._check_count(count)
        assert isinstance(count, int)
        self._upsert(self.today(), user_id, sessions=self._local_web_sessions(user_id) + count)
        self.store.db.commit()

    def note_sessions(self, username: str, running: int) -> None:
        """Raises today's running-session peak of one user to `running` if higher.

        Args:
            username: The user.
            running: Sessions running now.

        Raises:
            AccountsError: When the user is unknown or the count is malformed.
        """
        self._check_count(running)
        self._upsert(self.today(), self._user_id(username), sessions=running)
        self.store.db.commit()

    def ingest(self, snapshot: Mapping[str, Any]) -> int:
        """Stores the web crate's counts-only snapshot: `{"day", "users": [{"user", "sessions"}]}`.

        A repeat send keeps the day's peak, never adds. Any field beyond those named is refused,
        so text cannot reach the store through this door.

        Args:
            snapshot: The parsed snapshot.

        Returns:
            int: The number of users stored.

        Raises:
            AccountsError: When the snapshot has an unknown or malformed field or an unknown user.
        """
        if not isinstance(snapshot, Mapping) or set(snapshot) != SNAPSHOT_KEYS:
            raise AccountsError(TEXT["bad_snapshot"])
        day, users = snapshot["day"], snapshot["users"]
        self._check_day(day)
        if not isinstance(users, list):
            raise AccountsError(TEXT["bad_snapshot"])
        if len(users) > MAX_USERS:
            raise AccountsError(TEXT["too_many"])
        rows = []
        for item in users:
            if not isinstance(item, Mapping) or set(item) != SNAPSHOT_USER_KEYS:
                raise AccountsError(TEXT["bad_snapshot"])
            name, running = item["user"], item["sessions"]
            if not isinstance(name, str) or not USERNAME_PATTERN.match(name):
                raise AccountsError(TEXT["bad_snapshot"])
            self._check_count(running)
            rows.append((self._user_id(name), running))
        for uid, running in rows:
            self._upsert(day, uid, sessions=running)
        self.store.db.commit()
        return len(rows)

    def period(self) -> tuple[str, str] | None:
        """The first and last day the counters hold, or None when they hold none."""
        row = self.store.db.execute(
            "SELECT MIN(d), MAX(d) FROM (SELECT day d FROM usage_counters"
            " UNION ALL SELECT day FROM usage)"
        ).fetchone()
        return None if row[0] is None else (row[0], row[1])

    def report(
        self,
        start: str,
        end: str,
        by: str = "user",
        groups: Mapping[str, str] | None = None,
        routed: Mapping[tuple[str, str], int] | None = None,
    ) -> list[dict[str, Any]]:
        """Counts for the days `start` to `end` (UTC, both included).

        Per user: the peak of devices, sessions and API keys over the period and the sum of
        tokens. By group: the sums of the members' per-user rows (`groups` maps account ID to
        group name; a user in none counts under the empty group). By day: the sums over users of
        each day's counters.

        Args:
            start: The first day, `YYYY-MM-DD`.
            end: The last day, `YYYY-MM-DD`.
            by: `user`, `group` or `day`.
            groups: Account ID to group name, from the groups store (row A10).
            routed: Tokens that are not in the store, by day and user id
                (`RoutingLog.tokens`); those of an id that is no live user are left out.

        Returns:
            list[dict[str, Any]]: One row per user, group or day, sorted by that key.

        Raises:
            AccountsError: When a date, the period or the grouping is malformed.
        """
        self._check_day(start)
        self._check_day(end)
        if start > end:
            raise AccountsError(TEXT["bad_period"])
        if by not in GROUPINGS:
            raise AccountsError(TEXT["bad_by"])
        daily = self._with_routed(self._daily(start, end), routed or {})
        if by == BY_DAY:
            return self._sum_by(daily, "day", lambda row: row["day"])
        per_user = self._peak_by_user(daily)
        if by == BY_USER:
            return [{key: row[key] for key in (BY_USER, *COUNTERS)} for row in per_user]
        mapping = groups or {}
        return self._sum_by(per_user, "group", lambda row: mapping.get(row[USER_ID], NO_GROUP))

    @classmethod
    def to_csv(cls, rows: list[dict[str, Any]], by: str = "user") -> str:
        """The report rows as CSV: the key column, then the four counters.

        Args:
            rows: Rows from `report`.
            by: The grouping the rows were made with.

        Returns:
            str: The CSV text, with a header line.

        Raises:
            AccountsError: When the grouping is malformed.
        """
        if by not in GROUPINGS:
            raise AccountsError(TEXT["bad_by"])
        out = io.StringIO()
        writer = csv.writer(out, lineterminator="\n")
        writer.writerow([TEXT[f"column_{by}"]] + [TEXT[f"column_{c}"] for c in COUNTERS])
        for row in rows:
            key = str(row[by])
            if key.startswith(CSV_FORMULA_START):
                key = "'" + key
            writer.writerow([key] + [int(row[c]) for c in COUNTERS])
        return out.getvalue()

    def _daily(self, start: str, end: str) -> list[dict[str, Any]]:
        """Each live user's four counters for each day of the period that has any."""
        rows = self.store.db.execute(
            "SELECT u.user_id AS user_id, u.username AS user, d.day AS day,"
            " COALESCE(c.devices, 0) AS devices, COALESCE(c.sessions, 0) AS sessions,"
            " COALESCE(c.api_keys, 0) AS api_keys,"
            " COALESCE((SELECT SUM(s.input_tokens + s.output_tokens) FROM usage s"
            "  WHERE s.user_id = d.user_id AND s.day = d.day), 0) AS tokens"
            " FROM (SELECT day, user_id FROM usage_counters WHERE day BETWEEN ? AND ?"
            "  UNION SELECT day, user_id FROM usage WHERE day BETWEEN ? AND ?) d"
            " JOIN users u ON u.user_id = d.user_id"
            " LEFT JOIN usage_counters c ON c.user_id = d.user_id AND c.day = d.day"
            " WHERE u.removed IS NULL AND u.service = 0 ORDER BY d.day, u.username_lower",
            (start, end, start, end),
        ).fetchall()
        return [dict(r) for r in rows]

    def _with_routed(
        self, daily: list[dict[str, Any]], routed: Mapping[tuple[str, str], int]
    ) -> list[dict[str, Any]]:
        """`_daily`'s rows with the tokens of `routed` added, and rows for users who had none."""
        if not routed:
            return daily
        names = dict(
            self.store.db.execute(
                "SELECT user_id, username FROM users WHERE removed IS NULL AND service = 0"
            ).fetchall()
        )
        rows = {(row["day"], row[USER_ID]): row for row in daily}
        for (day, user_id), tokens in routed.items():
            if (name := names.get(user_id)) is not None:
                empty = {USER_ID: user_id, "user": name, "day": day} | dict.fromkeys(COUNTERS, 0)
                rows.setdefault((day, user_id), empty)["tokens"] += tokens
        return list(rows.values())

    @classmethod
    def _peak_by_user(cls, daily: list[dict[str, Any]]) -> list[dict[str, Any]]:
        """Folds daily rows into one row per user: peaks, and the sum of tokens."""
        users: dict[str, dict[str, Any]] = {}
        for row in daily:
            person = {USER_ID: row[USER_ID], "user": row["user"]} | dict.fromkeys(COUNTERS, 0)
            acc = users.setdefault(row[USER_ID], person)
            acc["tokens"] += row["tokens"]
            for name in ("devices", "sessions", "api_keys"):
                acc[name] = max(acc[name], row[name])
        return sorted(users.values(), key=lambda row: row["user"].lower())

    @classmethod
    def _sum_by(
        cls, rows: list[dict[str, Any]], key: str, key_of: Callable[[dict[str, Any]], str]
    ) -> list[dict[str, Any]]:
        """Sums the four counters of `rows` under `key_of(row)`."""
        totals: dict[str, dict[str, Any]] = {}
        for row in rows:
            name = key_of(row)
            acc = totals.setdefault(name, {key: name} | dict.fromkeys(COUNTERS, 0))
            for counter in COUNTERS:
                acc[counter] += row[counter]
        return [totals[name] for name in sorted(totals)]

    def _upsert(self, day: str, user_id: str, **counts: int) -> None:
        """Raises the named counters of one user and day to the given values if higher."""
        columns = ", ".join(counts)
        marks = ", ".join("?" for _ in counts)
        updates = ", ".join(f"{c} = MAX({c}, excluded.{c})" for c in counts)
        raised = " OR ".join(f"excluded.{c} > {c}" for c in counts)
        self.store.db.execute(
            f"INSERT INTO usage_counters (day, user_id, {columns}) VALUES (?, ?, {marks})"
            f" ON CONFLICT(day, user_id) DO UPDATE SET {updates} WHERE {raised}",
            (day, user_id, *counts.values()),
        )

    def _user_id(self, username: str) -> str:
        """The live user's id; `AccountsError` when there is none."""
        row = self.store.db.execute(
            "SELECT user_id FROM users WHERE username_lower = ? AND removed IS NULL",
            (username.lower(),),
        ).fetchone()
        if row is None:
            raise AccountsError(TEXT["bad_snapshot"])
        return row["user_id"]

    @classmethod
    def _check_day(cls, day: object) -> None:
        """Refuses anything but a `YYYY-MM-DD` string."""
        if not isinstance(day, str) or not DAY_FORMAT.match(day):
            raise AccountsError(TEXT["bad_day"])

    @classmethod
    def _check_count(cls, value: object) -> None:
        """Refuses anything but a whole number from 0 to `MAX_COUNT`."""
        if not isinstance(value, int) or isinstance(value, bool) or not 0 <= value <= MAX_COUNT:
            raise AccountsError(TEXT["bad_snapshot"])
