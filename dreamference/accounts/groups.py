"""Named groups and per-user limits for Admin mode (specs/DREAMFERENCE_RAGON_ADMIN_UI.md §12.4, RQ-29.1, RQ-60.1).

A group is a name, a list of members and two optional limits (sessions at once, tokens per day).
A user belongs to at most one group; a group carries no permissions and has no admins. The limit
that counts for a user is the first set of: the user's own limit, their group's limit, the fleet
default; none set anywhere means no limit. A limit of 0 is a limit (nothing allowed), never
"unset": unset is `None`.

The store is one JSON file, written atomically with mode 0600. A person is named by the account's ID
and never by the username, which another person can have later:

    {"version": 2, "fleet": {"sessions": N|null, "tokensPerDay": N|null},
     "groups": {"name": {"members": [ID, ...], "sessions": N|null, "tokensPerDay": N|null}},
     "users": {ID: {"sessions": N|null, "tokensPerDay": N|null}},
     "setAside": {"username": {"group": "name"|null, "sessions": N|null, "tokensPerDay": N|null}}}

Release 0.9.12 and older wrote version 1, with usernames in the places of the IDs. Nothing in such
a file proves which person of that name an entry was for, so it counts for nobody: `converted` keeps
the groups and the fleet default and puts each person's entry under `setAside`, where an admin gives
it to an account or drops it (`settle`). Only the file's own bytes decide, so reading an old file
before and after the change, or after a change that was lost with the power, gives one answer.
The web crate reads the same shape in `ragon-rs/web/src/limits.rs`.
"""

import json
import os
import re
import tempfile
from collections.abc import Callable, Mapping
from pathlib import Path
from typing import Any, Final

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_remote_io import exclusive
from dreamference.accounts.groups_held_error import GroupsHeldError

GROUPS_FILE: Final[str] = "groups.json"

NAME_RULE: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9._-]{1,32}")
ID_RULE: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{32}")
MAX_SESSIONS: Final[int] = 64
MAX_TOKENS_PER_DAY: Final[int] = 100_000_000
MAX_GROUPS: Final[int] = 200
MAX_MEMBERS: Final[int] = 500
VERSION: Final[int] = 2
NAMES_VERSION: Final[int] = 1  # release 0.9.12 and older: people by username
SET_ASIDE: Final[str] = "setAside"
MEMBERS: Final[str] = "members"
WINDOWS: Final[str] = "nt"
LIMIT_KEYS: Final[tuple[str, str]] = ("sessions", "tokensPerDay")

# The words the user and the admin read; the web crate's refusals are in limits.rs.
TEXT: Final[dict[str, str]] = {
    "bad_name": "A name is 1 to 32 letters, digits, dots, dashes or underscores.",
    "bad_limit": "A limit is a whole number in range, or empty for the default.",
    "no_group": "There is no such group.",
    "membership_changed": "Group membership changed. Reload and try again.",
    "taken": "That user is already in another group; remove them from it first.",
    "too_many": "There are too many groups or members.",
    "bad_store": "The groups file is damaged; repair it or put a good copy back.",
    "bad_person": "That is no account ID.",
    "person_changed": (
        "The account is not the one you chose any more: its name belongs to someone else, or it was"
        " removed. Reload and try again."
    ),
    "no_set_aside": "No group or limits are set aside under the name {name}.",
    "unreadable": "The groups file ({path}) cannot be read: {cause}",
    "erase_blocked": (
        "Their group and limits could not be taken out of the groups file ({path}): {cause}."
        " The erasure is tried again every hour. Repair that file or its disk; do not delete the"
        " file, it also holds everyone else's groups and limits."
    ),
}
LIMIT_LABELS: Final[dict[str, str]] = {
    "sessions": "sessions at once",
    "tokensPerDay": "tokens per day",
}


class AccountsGroups:
    """The groups, the per-user limits and the fleet default, in one file."""

    def __init__(self, path: Path) -> None:
        """Binds the store to its file; the file is created on the first change.

        Args:
            path: The JSON file.
        """
        self._path = Path(path)

    def read(self) -> dict[str, Any]:
        """One reading of the whole file, for an answer that needs several parts of it.

        Returns:
            dict[str, Any]: `fleet`, `groups`, `users` and `setAside` (see the module text).

        Raises:
            AccountsError: When the file is damaged or cannot be read.
        """
        return self._load()

    def list_groups(self) -> dict[str, dict[str, Any]]:
        """Returns every group: its members (account IDs) and its limits.

        Returns:
            dict[str, dict[str, Any]]: Group name to `members`, `sessions`, `tokensPerDay`.
        """
        return self._load()["groups"]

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
            members: The account IDs in it.
            sessions: Sessions at once, 0 to 64, or None for the fleet default.
            tokens_per_day: Tokens per UTC day, or None for the fleet default.

        Raises:
            AccountsError: On a bad name or limit, or a member already in another group.
        """
        self.edit_group(
            name, {"members": members, "sessions": sessions, "tokensPerDay": tokens_per_day}
        )

    def edit_group(
        self,
        name: str,
        changes: Mapping[str, Any],
        *,
        expected_members: str | None = None,
        live: Callable[[], Mapping[str, str]] | None = None,
    ) -> dict[str, Any]:
        """Creates a group or changes only the named fields of the saved one.

        Args:
            name: The group name.
            changes: Any of `members`, `sessions` and `tokensPerDay`. A field that is not here
                stays as it is; an empty member list or a None limit clears it.
            expected_members: Compact JSON of the sorted names of the live members that the
                replacement was prepared from.
            live: Reads the live accounts, ID to username, while the file is locked. With it a
                member must be one of them, and a saved member who is not (a removed account that
                can still be restored) stays in the group.

        Returns:
            dict[str, Any]: The group as saved.

        Raises:
            AccountsError: On a bad name or limit, or a member already in another group.
        """
        self._check_name(name)
        with exclusive(self._path):
            data = self._load()
            current = data["groups"].get(name, {"members": []})
            people = None if live is None else live()
            if expected_members is not None:
                shown = current["members"]
                if people is not None:
                    shown = [people[member] for member in shown if member in people]
                if json.dumps(sorted(shown), separators=(",", ":")) != expected_members:
                    raise AccountsError(TEXT["membership_changed"])
            group = {**self._limits(None, None), **current, **changes}
            members = self._members(group["members"])
            if people is not None and MEMBERS in changes:
                if not members <= people.keys():
                    raise AccountsError(TEXT["person_changed"])
                members |= {member for member in current["members"] if member not in people}
            if name not in data["groups"] and len(data["groups"]) >= MAX_GROUPS:
                raise AccountsError(TEXT["too_many"])
            # A group that is over the limit already may get smaller, not larger.
            if len(members) > max(MAX_MEMBERS, len(current["members"])):
                raise AccountsError(TEXT["too_many"])
            for other, entry in data["groups"].items():
                if other != name and members.intersection(entry["members"]):
                    raise AccountsError(TEXT["taken"])
            saved = {
                "members": sorted(members),
                **self._limits(group["sessions"], group["tokensPerDay"]),
            }
            data["groups"][name] = saved
            self._save(data)
        return dict(saved)

    def add_member(self, name: str, user_id: str) -> bool:
        """Adds an account that is in no group to an existing group.

        Args:
            name: The group name.
            user_id: The account's ID.

        Returns:
            bool: False, with nothing changed, when the group is gone or full or the account is
            in another one.
        """
        self._check_id(user_id)
        with exclusive(self._path):
            data = self._load()
            group = data["groups"].get(name)
            if group is None or len(group["members"]) >= MAX_MEMBERS:
                return False
            if any(user_id in o["members"] for n, o in data["groups"].items() if n != name):
                return False
            group["members"] = sorted({*group["members"], user_id})
            self._save(data)
        return True

    @classmethod
    def _members(cls, members: object) -> set[str]:
        """The account IDs of a member list."""
        if not isinstance(members, (list, tuple, set, frozenset)):
            raise AccountsError(TEXT["bad_person"])
        for member in members:
            cls._check_id(member)
        return set(members)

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

    def group_of(self, user_id: str) -> str | None:
        """Returns the name of the account's group, or None."""
        return self.user_groups().get(user_id)

    def user_groups(self) -> dict[str, str]:
        """Returns the map for `UsageCounters.report(groups=...)`: account ID to group name."""
        return self.membership(self._load())

    @staticmethod
    def membership(data: Mapping[str, Any]) -> dict[str, str]:
        """Account ID to group name in a `read`; accounts in no group are absent."""
        return {
            member: name for name, group in data["groups"].items() for member in group["members"]
        }

    @classmethod
    def own_limits(cls, data: Mapping[str, Any], user_id: str) -> dict[str, int | None]:
        """The limits that are set for this account itself in a `read`."""
        return dict(data["users"].get(user_id) or cls._limits(None, None))

    @classmethod
    def effective(cls, data: Mapping[str, Any], user_id: str) -> dict[str, int | None]:
        """The limits that count in a `read`: own, else group, else fleet, else None."""
        group = data["groups"].get(cls.membership(data).get(user_id, ""), {})
        layers = [data["users"].get(user_id, {}), group, data["fleet"]]
        return {
            key: next((v[key] for v in layers if v.get(key) is not None), None)
            for key in LIMIT_KEYS
        }

    def effective_limits(self, user_id: str) -> dict[str, int | None]:
        """`effective` of the file as it is now."""
        return self.effective(self._load(), user_id)

    def set_user_limits(
        self, user_id: str, sessions: int | None = None, tokens_per_day: int | None = None
    ) -> dict[str, dict[str, int | None]]:
        """Sets a user's own limits; both None removes them (the group or fleet default).

        Args:
            user_id: The account's ID.
            sessions: Sessions at once, 0 to 64, or None.
            tokens_per_day: Tokens per UTC day, or None.

        Returns:
            dict[str, dict[str, int | None]]: `old` and `new` limits, for the audit line.

        Raises:
            AccountsError: On a bad ID or limit, or an account that is not live any more.
        """
        return self.edit_user_limits(
            user_id, {"sessions": sessions, "tokensPerDay": tokens_per_day}
        )

    def edit_user_limits(
        self,
        user_id: str,
        changes: Mapping[str, Any],
        *,
        live: Callable[[], Mapping[str, str]] | None = None,
    ) -> dict[str, dict[str, int | None]]:
        """Changes only the named limits of a user.

        Args:
            user_id: The account's ID.
            changes: Any of `sessions` and `tokensPerDay`. A limit that is not here stays as it
                is; None clears it (the group or fleet default).
            live: Reads the live accounts, ID to username, while the file is locked; the account
                must be one of them.

        Returns:
            dict[str, dict[str, int | None]]: `old` and `new` limits, for the audit line.

        Raises:
            AccountsError: On a bad ID or limit, or an account that is not live any more.
        """
        self._check_id(user_id)
        with exclusive(self._path):
            data = self._load()
            if live is not None and user_id not in live():
                raise AccountsError(TEXT["person_changed"])
            old = self.own_limits(data, user_id)
            merged = {**old, **changes}
            new = self._limits(merged["sessions"], merged["tokensPerDay"])
            self._put_limits(data, user_id, new)
            self._save(data)
        return {"old": old, "new": new}

    @classmethod
    def _put_limits(cls, data: dict[str, Any], user_id: str, new: dict[str, int | None]) -> None:
        """An account with no limit of its own has no entry."""
        if new == cls._limits(None, None):
            data["users"].pop(user_id, None)
        else:
            data["users"][user_id] = new

    def settle(
        self,
        name: str,
        user_id: str,
        *,
        give: bool,
        live: Callable[[], Mapping[str, str]] | None = None,
    ) -> dict[str, Any] | None:
        """The admin's choice about what an old file held under a username.

        Args:
            name: The username the entry is set aside under.
            user_id: The account that gets it.
            give: Give the account each part that it has nothing of yet, or drop the entry.
            live: As for `edit_user_limits`.

        Returns:
            dict[str, Any] | None: The parts that stay set aside (the account has its own, or the
                group is gone or full); None when nothing does.

        Raises:
            AccountsError: When nothing is set aside under that name, or the account is not live.
        """
        self._check_id(user_id)
        with exclusive(self._path):
            data = self._load()
            if live is not None and user_id not in live():
                raise AccountsError(TEXT["person_changed"])
            entry = data[SET_ASIDE].pop(name, None)
            if entry is None:
                raise AccountsError(TEXT["no_set_aside"].format(name=name))
            if give:
                self._give(data, entry, user_id)
            if give and any(value is not None for value in entry.values()):
                data[SET_ASIDE][name] = entry
            self._save(data)
        return data[SET_ASIDE].get(name)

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

    @classmethod
    def _give(cls, data: dict[str, Any], entry: dict[str, Any], user_id: str) -> None:
        """Moves each part of a set-aside entry to an account that has nothing in its place."""
        own = cls.own_limits(data, user_id)
        for key in LIMIT_KEYS:
            if entry[key] is not None and own[key] in (None, entry[key]):
                own[key], entry[key] = entry[key], None
        cls._put_limits(data, user_id, own)
        now = cls.membership(data).get(user_id)
        group = data["groups"].get(entry["group"])
        if now is None and group is not None and len(group[MEMBERS]) < MAX_MEMBERS:
            group[MEMBERS] = sorted([*group[MEMBERS], user_id])
            entry["group"] = None
        elif now == entry["group"]:
            entry["group"] = None

    def erase(self, user_id: str, name: str | None = None) -> None:
        """Takes an erased person out of the file, for good: the disk has the change on return.

        A file without the person is written to the disk all the same. An earlier attempt may have
        put it there and failed before the disk kept it; a power cut would bring the entry back.

        Args:
            user_id: The erased account's ID.
            name: Its username when no other account, live or kept, has that name: what is set aside
                under it goes too.

        Raises:
            GroupsHeldError: When the file is damaged, cannot be read or cannot be written.
        """
        try:
            with exclusive(self._path):
                data = self._load()
                data["users"].pop(user_id, None)
                for group in data["groups"].values():
                    group["members"] = [m for m in group["members"] if m != user_id]
                if name is not None:
                    data[SET_ASIDE].pop(name, None)
                if self._path.exists():
                    self._save(data)
                self.sync(self._path)
        except (OSError, AccountsError) as error:
            raise GroupsHeldError(self._erase_blocked(error)) from error

    def _erase_blocked(self, error: Exception) -> str:
        """The sentence for the admin: what kept an erased person in the file."""
        reason = error if isinstance(error, OSError) else error.__cause__
        cause = reason.strerror if isinstance(reason, OSError) and reason.strerror else str(error)
        return TEXT["erase_blocked"].format(path=self._path, cause=cause.rstrip("."))

    def blocked(self, user_id: str) -> str:
        """Why an erasure still waits for this file: its damage, its disk, or the entry in it.

        Returns:
            str: The sentence for the admin; empty when the file is not what it waits for.
        """
        try:
            data = self._load()
            self.sync(self._path)
        except (OSError, AccountsError) as error:
            return self._erase_blocked(error)
        if user_id in data["users"] or user_id in self.membership(data):
            return self._erase_blocked(OSError(0, "the last attempt could not write it"))
        return ""

    def convert(self) -> None:
        """Writes an old file, with people by username, in today's form; any other stays as it is.

        Raises:
            AccountsError: When the file is damaged.
            OSError: When it cannot be written.
        """
        if not self._by_name():
            return
        with exclusive(self._path):
            if self._by_name():
                self._save(self._load())
                self.sync(self._path)

    def _by_name(self) -> bool:
        """Whether the file is there and has the form of release 0.9.12."""
        try:
            return json.loads(self._path.read_bytes()).get("version") == NAMES_VERSION
        except (OSError, ValueError, AttributeError, RecursionError):
            return False

    @staticmethod
    def sync(path: Path) -> None:
        """Makes the last replacement of `path`, or its absence, last through a power cut."""
        if os.name == WINDOWS:
            # Windows opens no folder; flushing the replaced file writes its folder entry with it.
            if path.exists():
                with path.open("r+b") as handle:
                    os.fsync(handle.fileno())
            return
        folder = os.open(path.parent, os.O_RDONLY)
        try:
            os.fsync(folder)
        finally:
            os.close(folder)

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
        if not isinstance(name, str) or not NAME_RULE.fullmatch(name):
            raise AccountsError(TEXT["bad_name"])

    @classmethod
    def _check_id(cls, user_id: object) -> None:
        """Refuses what is no account ID."""
        if not isinstance(user_id, str) or not ID_RULE.fullmatch(user_id):
            raise AccountsError(TEXT["bad_person"])

    def _load(self) -> dict[str, Any]:
        """Reads the file; a missing file is empty, a damaged one is an error (never "no limits")."""
        try:
            raw = self._path.read_bytes()
        except FileNotFoundError:
            return {
                "version": VERSION,
                "fleet": self._limits(None, None),
                "groups": {},
                "users": {},
                SET_ASIDE: {},
            }
        except OSError as error:
            raise AccountsError(
                TEXT["unreadable"].format(path=self._path, cause=error.strerror)
            ) from error
        try:
            data = json.loads(raw)
            old = data.get("version") == NAMES_VERSION
            parts = {"version", "fleet", "groups", "users"} | (set() if old else {SET_ASIDE})
            if data["version"] not in (NAMES_VERSION, VERSION) or set(data) != parts:
                raise ValueError("shape")
            check = self._check_name if old else self._check_id
            self._limits(*(data["fleet"][k] for k in LIMIT_KEYS))
            for name, group in data["groups"].items():
                self._check_name(name)
                self._limits(*(group[k] for k in LIMIT_KEYS))
                for member in group["members"]:
                    check(member)
            for person, limits in data["users"].items():
                check(person)
                self._limits(*(limits[k] for k in LIMIT_KEYS))
            for name, entry in data.get(SET_ASIDE, {}).items():
                self._check_name(name)
                self._limits(*(entry[k] for k in LIMIT_KEYS))
                if entry["group"] is not None:
                    self._check_name(entry["group"])
        except (
            ValueError,
            KeyError,
            TypeError,
            AttributeError,
            AccountsError,
            RecursionError,
        ) as exc:
            raise AccountsError(TEXT["bad_store"]) from exc
        return self.converted(data) if old else data

    @classmethod
    def converted(cls, old: Mapping[str, Any]) -> dict[str, Any]:
        """What a file of release 0.9.12 says today: its groups, and nobody in them (module text)."""
        aside = {
            name: {"group": None, **{key: limits[key] for key in LIMIT_KEYS}}
            for name, limits in old["users"].items()
        }
        for group, entry in old["groups"].items():
            for member in entry["members"]:
                aside.setdefault(member, {"group": None, **cls._limits(None, None)})
                aside[member]["group"] = group
        return {
            "version": VERSION,
            "fleet": old["fleet"],
            "groups": {name: {**entry, "members": []} for name, entry in old["groups"].items()},
            "users": {},
            SET_ASIDE: aside,
        }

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
