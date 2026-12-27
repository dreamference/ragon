"""Named groups and per-user limits for Admin mode (specs/DREAMFERENCE_RAGON_ADMIN_UI.md §12.4, RQ-29.1, RQ-60.1).

A group is a name, a list of members and two optional limits (sessions at once, tokens per day).
A user belongs to at most one group; a group carries no permissions and has no admins. The limit
that counts for a user is the first set of: the user's own limit, their group's limit, the fleet
default; none set anywhere means no limit. A limit of 0 is a limit (nothing allowed), never
"unset": unset is `None`.

The store is one JSON file, written atomically with mode 0600, in the shape the web crate reads in
`ragon-rs/web/src/limits.rs` (which refuses a file it cannot read, so every limit fails closed):

    {"version": 1, "fleet": {"sessions": N|null, "tokensPerDay": N|null},
     "groups": {"name": {"members": [...], "sessions": N|null, "tokensPerDay": N|null}},
     "users": {"name": {"sessions": N|null, "tokensPerDay": N|null}}}

Only names and numbers are stored. `user_groups()` is the user-to-group map that
`UsageCounters.report(by="group")` takes, so the usage totals per group need nothing else.
"""

import json
import os
import re
import tempfile
from collections.abc import Mapping
from pathlib import Path
from typing import Any, Final

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_remote_io import exclusive

GROUPS_FILE: Final[str] = "groups.json"

NAME_RULE: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9._-]{1,32}$")
MAX_SESSIONS: Final[int] = 64
MAX_TOKENS_PER_DAY: Final[int] = 100_000_000
MAX_GROUPS: Final[int] = 200
MAX_MEMBERS: Final[int] = 500
VERSION: Final[int] = 1
LIMIT_KEYS: Final[tuple[str, str]] = ("sessions", "tokensPerDay")

# The words the user and the admin read; the web crate's refusals are in limits.rs.
TEXT: Final[dict[str, str]] = {
    "bad_name": "A name is 1 to 32 letters, digits, dots, dashes or underscores.",
    "bad_limit": "A limit is a whole number in range, or empty for the default.",
    "no_group": "There is no such group.",
    "membership_changed": "Group membership changed. Reload and try again.",
    "taken": "That user is already in another group; remove them from it first.",
    "too_many": "There are too many groups or members.",
    "bad_store": "The groups file is damaged; fix or remove it.",
    "kept": (
        " The group and limits of {name} could not be cleared from the groups file (groups.json),"
        " which is damaged or cannot be written. Fix or remove it: otherwise a later account"
        " called {name} gets them."
    ),
    "limit_sessions": "sessions at once",
    "limit_tokens": "tokens per day",
}


class AccountsGroups:
    """The groups, the per-user limits and the fleet default, in one file."""

    def __init__(self, path: Path) -> None:
        """Binds the store to its file; the file is created on the first change.

        Args:
            path: The JSON file.
        """
        self._path = Path(path)

    def list_groups(self) -> dict[str, dict[str, Any]]:
        """Returns every group: its members and its limits.

        Returns:
            dict[str, dict[str, Any]]: Group name to `members`, `sessions`, `tokensPerDay`.
        """
        return {name: dict(group) for name, group in self._load()["groups"].items()}

    def set_group(
        self,
        name: str,
        members: list[str],
        sessions: int | None = None,
        tokens_per_day: int | None = None,
    ) -> None:
        """Creates a group or replaces it whole.

        Args:
            name: The group name.
            members: The user names in it.
            sessions: Sessions at once, 0 to 64, or None for the fleet default.
            tokens_per_day: Tokens per UTC day, or None for the fleet default.

        Raises:
            AccountsError: On a bad name or limit, or a member already in another group.
        """
        self.edit_group(
            name, {"members": members, "sessions": sessions, "tokensPerDay": tokens_per_day}
        )

    def edit_group(
        self, name: str, changes: Mapping[str, Any], *, expected_members: str | None = None
    ) -> dict[str, Any]:
        """Creates a group or changes only the named fields of the saved one.

        Args:
            name: The group name.
            changes: Any of `members`, `sessions` and `tokensPerDay`. A field that is not here
                stays as it is; an empty member list or a None limit clears it.
            expected_members: Compact JSON of the sorted membership used to prepare a replacement.

        Returns:
            dict[str, Any]: The group as saved.

        Raises:
            AccountsError: On a bad name or limit, or a member already in another group.
        """
        self._check_name(name)
        with exclusive(self._path):
            data = self._load()
            current = data["groups"].get(name, {})
            if expected_members is not None:
                actual = json.dumps(sorted(current.get("members", [])), separators=(",", ":"))
                if actual != expected_members:
                    raise AccountsError(TEXT["membership_changed"])
            group = {
                "members": [],
                **self._limits(None, None),
                **current,
                **changes,
            }
            members = group["members"]
            if not isinstance(members, (list, tuple, set, frozenset)):
                raise AccountsError(TEXT["bad_name"])
            for member in members:
                self._check_name(member)
            names = sorted(set(members))
            if name not in data["groups"] and len(data["groups"]) >= MAX_GROUPS:
                raise AccountsError(TEXT["too_many"])
            if len(names) > MAX_MEMBERS:
                raise AccountsError(TEXT["too_many"])
            for other, entry in data["groups"].items():
                if other != name and set(entry["members"]) & set(names):
                    raise AccountsError(TEXT["taken"])
            saved = {"members": names, **self._limits(group["sessions"], group["tokensPerDay"])}
            data["groups"][name] = saved
            self._save(data)
        return dict(saved)

    def add_member(self, name: str, username: str) -> bool:
        """Adds a user who is in no group to an existing group.

        Args:
            name: The group name.
            username: The user name.

        Returns:
            bool: False, with nothing changed, when the group is gone or full or the user is in
            another one.
        """
        self._check_name(username)
        with exclusive(self._path):
            data = self._load()
            group = data["groups"].get(name)
            if group is None or len(group["members"]) >= MAX_MEMBERS:
                return False
            if any(username in o["members"] for n, o in data["groups"].items() if n != name):
                return False
            group["members"] = sorted({*group["members"], username})
            self._save(data)
        return True

    def remove_group(self, name: str) -> None:
        """Removes a group; its members fall back to the fleet default.

        Args:
            name: The group name.

        Raises:
            AccountsError: When there is no such group.
        """
        with exclusive(self._path):
            data = self._load()
            if name not in data["groups"]:
                raise AccountsError(TEXT["no_group"])
            del data["groups"][name]
            self._save(data)

    def group_of(self, username: str) -> str | None:
        """Returns the user's group, or None.

        Args:
            username: The user name.

        Returns:
            str | None: The group name.
        """
        return self.user_groups().get(username)

    def user_groups(self) -> dict[str, str]:
        """Returns the user-to-group map for `UsageCounters.report(groups=...)`.

        Returns:
            dict[str, str]: User name to group name; users in no group are absent.
        """
        return {
            member: name
            for name, group in self._load()["groups"].items()
            for member in group["members"]
        }

    def set_user_limits(
        self, username: str, sessions: int | None = None, tokens_per_day: int | None = None
    ) -> dict[str, dict[str, int | None]]:
        """Sets a user's own limits; both None removes them (the group or fleet default).

        Args:
            username: The user name.
            sessions: Sessions at once, 0 to 64, or None.
            tokens_per_day: Tokens per UTC day, or None.

        Returns:
            dict[str, dict[str, int | None]]: `old` and `new` limits, for the audit line.

        Raises:
            AccountsError: On a bad name or limit.
        """
        return self.edit_user_limits(
            username, {"sessions": sessions, "tokensPerDay": tokens_per_day}
        )

    def edit_user_limits(
        self, username: str, changes: Mapping[str, Any]
    ) -> dict[str, dict[str, int | None]]:
        """Changes only the named limits of a user.

        Args:
            username: The user name.
            changes: Any of `sessions` and `tokensPerDay`. A limit that is not here stays as it
                is; None clears it (the group or fleet default).

        Returns:
            dict[str, dict[str, int | None]]: `old` and `new` limits, for the audit line.

        Raises:
            AccountsError: On a bad name or limit.
        """
        self._check_name(username)
        with exclusive(self._path):
            data = self._load()
            old = data["users"].get(username, self._limits(None, None))
            merged = {**old, **changes}
            new = self._limits(merged["sessions"], merged["tokensPerDay"])
            if new == self._limits(None, None):
                data["users"].pop(username, None)
            else:
                data["users"][username] = new
            self._save(data)
        return {"old": dict(old), "new": new}

    def set_fleet_default(
        self, sessions: int | None = None, tokens_per_day: int | None = None
    ) -> None:
        """Sets the fleet default limits; None means no limit.

        Args:
            sessions: Sessions at once, 0 to 64, or None.
            tokens_per_day: Tokens per UTC day, or None.
        """
        with exclusive(self._path):
            data = self._load()
            data["fleet"] = self._limits(sessions, tokens_per_day)
            self._save(data)

    def forget_user(self, username: str) -> None:
        """Drops a deleted user from their group and their own limits.

        Args:
            username: The user name.
        """
        with exclusive(self._path):
            data = self._load()
            data["users"].pop(username, None)
            for group in data["groups"].values():
                group["members"] = [m for m in group["members"] if m != username]
            self._save(data)

    def forget_removed(self, username: str) -> str:
        """`forget_user` for an account that is already removed: a failure must not undo the answer.

        Args:
            username: The user name.

        Returns:
            str: Empty (also without a groups file), or the sentence to add to the removal's message
                when nothing was cleared.
        """
        try:
            try:
                self._path.stat()  # not exists(): from Python 3.14 on it hides a refused lookup
            except FileNotFoundError:
                return ""
            self.forget_user(username)
        except (OSError, AccountsError):
            return TEXT["kept"].format(name=username)
        return ""

    def effective_limits(self, username: str) -> dict[str, int | None]:
        """Returns the limits that count for a user: own, else group, else fleet, else None.

        Args:
            username: The user name.

        Returns:
            dict[str, int | None]: `sessions` and `tokensPerDay`; None is no limit.
        """
        data = self._load()
        group = data["groups"].get(self.group_of(username) or "", {})
        layers = [data["users"].get(username, {}), group, data["fleet"]]
        return {
            key: next((v[key] for v in layers if v.get(key) is not None), None)
            for key in LIMIT_KEYS
        }

    @classmethod
    def _limits(cls, sessions: object, tokens: object) -> dict[str, int | None]:
        """Validates the two limits."""
        out: dict[str, int | None] = {}
        for key, value, top in (
            ("sessions", sessions, MAX_SESSIONS),
            ("tokensPerDay", tokens, MAX_TOKENS_PER_DAY),
        ):
            if value is not None and (
                isinstance(value, bool) or not isinstance(value, int) or not 0 <= value <= top
            ):
                raise AccountsError(TEXT["bad_limit"])
            out[key] = value
        return out

    @classmethod
    def _check_name(cls, name: object) -> None:
        """Refuses a name that breaks the account name rule."""
        if not isinstance(name, str) or not NAME_RULE.match(name):
            raise AccountsError(TEXT["bad_name"])

    def _load(self) -> dict[str, Any]:
        """Reads the file; a missing file is empty, a damaged one is an error (never "no limits")."""
        empty: dict[str, Any] = {
            "version": VERSION,
            "fleet": self._limits(None, None),
            "groups": {},
            "users": {},
        }
        if not self._path.exists():
            return empty
        try:
            data = json.loads(self._path.read_text(encoding="utf-8"))
            if data.get("version") != VERSION or set(data) != set(empty):
                raise ValueError("shape")
            self._limits(*(data["fleet"][k] for k in LIMIT_KEYS))
            for name, group in data["groups"].items():
                self._check_name(name)
                self._limits(*(group[k] for k in LIMIT_KEYS))
                for member in group["members"]:
                    self._check_name(member)
            for name, limits in data["users"].items():
                self._check_name(name)
                self._limits(*(limits[k] for k in LIMIT_KEYS))
        except (
            OSError,
            ValueError,
            KeyError,
            TypeError,
            AttributeError,
            AccountsError,
            RecursionError,
        ) as exc:
            raise AccountsError(TEXT["bad_store"]) from exc
        return data

    def _save(self, data: dict[str, Any]) -> None:
        """Writes the file atomically with mode 0600."""
        self._path.parent.mkdir(parents=True, exist_ok=True)
        fd, tmp = tempfile.mkstemp(dir=self._path.parent, prefix=".groups-")
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as handle:
                json.dump(data, handle, sort_keys=True, indent=1)
                handle.flush()
                os.fsync(handle.fileno())
            Path(tmp).chmod(0o600)
            Path(tmp).replace(self._path)
        except BaseException:
            Path(tmp).unlink(missing_ok=True)
            raise
