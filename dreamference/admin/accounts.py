"""Primary-authoritative Accounts actions for Admin mode (ADMIN_UI §7.4, §7.16, §12.4, A32/A53).

Every Accounts action and picker executes only on an existing authoritative primary store on behalf
of an authenticated live admin account. Uninitialized or secondary stores fail closed without
creating or migrating database files, and responses expose only minimized metadata with one-time
secrets routed exclusively through ``AdminRunner.emit_once``.
"""

from __future__ import annotations

import json
import re
import sqlite3
import time
from collections.abc import Callable, Mapping
from contextlib import closing, suppress
from pathlib import Path
from typing import Any, ClassVar, Final

from dreamference.accounts.accounts_bindings import AccountsBindings
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import (
    KEY_SECRET_IN_LABEL,
    KEY_STORE_UNAVAILABLE,
    KEY_UNAVAILABLE,
    PASSWORD_EMPTY,
    PASSWORD_NONE,
    ROLE_ADMIN,
    ROLE_USER,
    AccountsStore,
)
from dreamference.accounts.accounts_unlocks import AccountsUnlocks
from dreamference.accounts.groups import GROUPS_FILE, LIMIT_LABELS, MEMBERS, AccountsGroups
from dreamference.accounts.groups import TEXT as GROUPS_TEXT
from dreamference.accounts.invites import KIND_INVITE, AccountsInvites, Sender
from dreamference.accounts.lifecycle import AccountLifecycle
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server.model_gate_key_usage import ModelGateKeyUsage

ACCOUNTS_PREFIXES: Final[tuple[str, str]] = ("node.user.", "node.group.")
ACCOUNTS_ACTIONS: Final[frozenset[str]] = frozenset(
    {
        "node.user.list",
        "node.user.usage",
        "node.user.invite",
        "node.user.invites",
        "node.user.invite-revoke",
        "node.user.reset",
        "node.user.channels",
        "node.user.remove",
        "node.user.restore",
        "node.user.purge",
        "node.user.stop",
        "node.user.limits",
        "node.group.list",
        "node.group.set",
        "node.group.remove",
        "node.user.promote",
        "node.user.demote",
        "node.user.key",
    }
)
DANGER_ACTIONS: Final[frozenset[str]] = frozenset(
    {
        "node.user.reset",
        "node.user.remove",
        "node.user.purge",
        "node.user.promote",
        "node.user.demote",
    }
)
ACT_INVITE: Final[str] = "node.user.invite"
ACT_KEY: Final[str] = "node.user.key"
ACT_DEMOTE: Final[str] = "node.user.demote"
ERASURE_PENDING: Final[str] = "erasurePending"
SESSIONS_FIELD: Final[str] = "sessions"
TOKENS_FIELD: Final[str] = "tokensPerDay"
# The account that the page's picker showed: a name alone can belong to someone else by now.
USER_ID_FIELD: Final[str] = "userId"
MEMBER_IDS_FIELD: Final[str] = "memberIds"
SET_ASIDE_FIELD: Final[str] = "setAside"
GIVE: Final[str] = "give"
OWNER_ACTOR_ID: Final[str] = "owner"
KEY_STATUS_ACTIVE: Final[str] = "active"
KEY_STATUS_REVOKED: Final[str] = "revoked"
_PICK_SAFE: Final[re.Pattern[str]] = re.compile(r"^[^\x00-\x1f\x7f-\x9f/\\]{1,256}$")
_DURATION: Final[re.Pattern[str]] = re.compile(r"^([1-9][0-9]{0,5})([smhd])$")
_KEY_SELECTOR: Final[re.Pattern[str]] = re.compile(r"^([0-9a-f]{32}):([0-9a-f]{32})$")
_HEX_32: Final[re.Pattern[str]] = re.compile(r"^[0-9a-f]{32}$")
_KEY_LABEL_UNSAFE: Final[re.Pattern[str]] = re.compile(
    r"Bearer\s+\S+|-----BEGIN[^\n]*|[\\/]|[\x00-\x1f\x7f-\x9f]"
)
_UNIT_SECONDS: Final[dict[str, int]] = {"s": 1, "m": 60, "h": 3600, "d": 86400}

TEXT: Final[dict[str, str]] = {
    "no_routing_log": "The FrontDoor's routing log cannot be read, so the usage is not known.",
    "unavailable": "The primary accounts store is unavailable.",
    "step_up": "This action needs the admin's password (step-up).",
    "no_password": "Set a password for your account first.",
    "bad_user": "No such live user account.",
    "invite_created": "Invite created ({role}). Copy it before closing.",
    "invite_revoked": "Invite {invite} revoked.",
    "invite_missing": "That invite is no longer open.",
    "reset_sent": "Reset link {sent}. It is never shown here.",
    "key_revoked": "API key {name} of {user} revoked.",
    "key_created": "API key {name} created for {user}. Other tools use it at {address}/v1.",
    "key_created_no_address": "API key {name} created for {user}. Do not use it yet: "
    "{problem}. `ragon-admin node door` shows when the name is ready.",
    "limits_saved": "Limits updated for {name}.{undo}",
    "aside": (
        "An older release kept these groups and limits by username. Nobody has them now: nothing"
        " proves whose they were. Give or drop each one at the limits of the account."
    ),
    "aside_given": " {name} has now what the older release kept under that name.",
    "aside_left": " Still set aside, because the account has its own or the group is gone: {rest}.",
    "aside_dropped": " What the older release kept under the name {name} is dropped.",
    "group_saved": "Group {group} saved.",
    "group_removed": "Group {group} removed.",
    "role_set": "{name} is now {role}. To undo, run {undo_action} for {name}.",
}


class AdminAccounts:
    """Authoritative primary adapter for Admin Accounts and A53 regular-key actions."""

    CHAT_SENDER: ClassVar[Sender | None] = None

    def __init__(self, home: Path | None = None) -> None:
        """Binds an adapter to ``home`` (defaults to ``Path.home()`` at call time).

        Args:
            home: Optional home directory override for tests.
        """
        self.home = Path(home) if home is not None else Path.home()

    @property
    def store_path(self) -> Path:
        """Path to the primary's existing ``accounts.db`` file."""
        return self.home / ".local" / "share" / "dreamference" / "accounts" / "accounts.db"

    def shared_throttle_enabled(self) -> bool:
        """Whether the primary operator enabled the shared password throttle."""
        return AccountsService.shared_throttle_enabled(ConfigPathResolver.user_path(self.home))

    @property
    def groups_path(self) -> Path:
        """Path to the primary's ``groups.json`` file beside ``accounts.db``."""
        return self.store_path.parent / GROUPS_FILE

    @classmethod
    def handles(cls, action: str) -> bool:
        """Returns whether ``action`` belongs to the wired Accounts adapter."""
        return action in ACCOUNTS_ACTIONS

    @classmethod
    def runner_handlers(cls) -> dict[str, Callable[[Mapping[str, Any]], dict[str, Any]]]:
        """Returns ``AdminRunner`` handlers bound to ``Path.home()`` at invocation time."""

        def make(action: str) -> Callable[[Mapping[str, Any]], dict[str, Any]]:
            return lambda inputs: cls().dispatch(action, inputs)

        return {action: make(action) for action in ACCOUNTS_ACTIONS}

    def owns_primary(self) -> bool:
        """Checks that this host owns the authoritative primary role and is not a secondary."""
        adv_path = self.home / ".config" / "dreamference" / "node-advertise.json"
        if NodeSettings.pinned_primary() is not None or adv_path.is_symlink():
            return False
        if not adv_path.exists():
            return True
        try:
            data = json.loads(adv_path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return False
        return (
            isinstance(data, dict)
            and data.get("primary") is None
            and data.get("auth") in (None, "primary")
        )

    def _verified_actor(self) -> dict[str, str] | None:
        """Verifies the active runner caller against the existing primary store read-only."""
        from dreamference.admin.runner import AdminRunner

        path = self.store_path
        actor = AdminRunner.current_admin() if self.owns_primary() else None
        if not actor or path.is_symlink() or not path.is_file():
            return None
        admin_id = actor.get("id", "").strip()
        admin_name = actor.get("username", "").strip()
        if not admin_id or not admin_name or admin_id == OWNER_ACTOR_ID:
            return None
        try:
            active = AccountsStore.read_active_user(path, admin_id)
        except (OSError, sqlite3.Error):
            return None
        valid = (
            active is not None
            and not active.get("service")
            and active.get("role") == ROLE_ADMIN
            and active.get("username") == admin_name
        )
        return {"id": admin_id, "username": admin_name} if valid else None

    def lists(self) -> dict[str, list[str]]:
        """Builds live authoritative picker lists when primary ownership and actor checks pass."""
        if self._verified_actor() is None:
            return {}
        try:
            store = AccountsStore(self.store_path)
        except (OSError, sqlite3.Error, AccountsError):
            return {}
        try:
            users = [row for row in store.list_users() if not row["service"]]
            out: dict[str, list[str]] = {
                "node.user.list": [
                    row["username"] for row in users if self._valid_pick(row["username"])
                ],
                "node.user.removed": self._removed_pick_items(store.db),
                "node.user.invites": [
                    row["id"] for row in self._read_invites(store.db) if self._valid_pick(row["id"])
                ],
                "node.user.devices": self._device_picks(store, users),
                "node.user.sessions": self._session_picks(store, users),
                "node.user.channels": self._channel_picks(store.db, users),
            }
            with suppress(OSError, AccountsError):
                out["node.group.list"] = self._group_names()
            try:
                keys = store.regular_key_inventory()
                out["node.user.keys"] = [f"{row['user_id']}:{row['key_ref']}" for row in keys]
            except AccountsError:
                pass
            return out
        except (OSError, sqlite3.Error, AccountsError):
            return {}
        finally:
            store.db.close()

    def dispatch(self, action: str, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """Executes one vetted Accounts action on the authoritative primary.

        Args:
            action: Catalogue action identifier.
            inputs: Vetted action inputs.

        Returns:
            Runner result mapping.
        """
        from dreamference.admin.runner import AdminRunner

        actor = self._verified_actor()
        if actor is None:
            return {"ok": False, "summary": TEXT["unavailable"], "refused": "ownership"}
        needs_step_up = self._needs_step_up(action, inputs)
        stepped = AdminRunner.current_step_up()
        if needs_step_up and not stepped:
            return {"ok": False, "summary": TEXT["step_up"], "refused": "step_up"}
        try:
            store = AccountsStore(self.store_path)
        except (OSError, sqlite3.Error, AccountsError):
            return {"ok": False, "summary": TEXT["unavailable"], "refused": "ownership"}
        try:
            if needs_step_up and store.password_state(actor["username"], "") in (
                PASSWORD_EMPTY,
                PASSWORD_NONE,
            ):
                return {"ok": False, "summary": TEXT["no_password"], "refused": "step_up"}
            return self._run_action(store, actor["username"], action, inputs, stepped=stepped)
        except AccountsError as error:
            return {"ok": False, "summary": str(error), "fields": {}}
        finally:
            store.db.close()

    @staticmethod
    def _needs_step_up(action: str, inputs: Mapping[str, Any]) -> bool:
        if action in DANGER_ACTIONS:
            return True
        if action == ACT_INVITE and inputs.get("role") == ROLE_ADMIN:
            return True
        return action == ACT_KEY and bool(inputs.get("keyName"))

    @classmethod
    def _valid_pick(cls, value: object) -> bool:
        return (
            isinstance(value, str)
            and value not in (".", "..")
            and _PICK_SAFE.fullmatch(value) is not None
        )

    @staticmethod
    def _table_exists(db: sqlite3.Connection, table: str) -> bool:
        row = db.execute(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?", (table,)
        ).fetchone()
        return row is not None

    def _run_action(
        self,
        store: AccountsStore,
        admin: str,
        action: str,
        inputs: Mapping[str, Any],
        *,
        stepped: bool,
    ) -> dict[str, Any]:
        routes: dict[str, Callable[[], dict[str, Any]]] = {
            "node.user.list": lambda: self._user_list(store, bool(inputs.get("sessions", False))),
            "node.user.invites": lambda: self._invites_list(store.db),
            "node.user.usage": lambda: self._usage(store, inputs),
            "node.user.invite": lambda: self._user_invite(store, admin, inputs, stepped=stepped),
            "node.user.invite-revoke": lambda: self._user_invite_revoke(
                store, admin, str(inputs["invite"])
            ),
            "node.user.channels": lambda: self._channels_for(store, str(inputs["name"])),
            "node.user.reset": lambda: self._user_reset(store, admin, inputs, stepped=stepped),
            "node.user.remove": lambda: self._user_remove(store, admin, str(inputs["name"])),
            "node.user.restore": lambda: self._user_restore(store, admin, str(inputs["name"])),
            "node.user.purge": lambda: self._user_purge(store, admin, str(inputs["name"])),
            "node.user.stop": lambda: self._user_stop(store, admin, inputs),
            "node.user.key": lambda: self._user_key(store, admin, inputs),
            "node.user.limits": lambda: self._user_limits(store, admin, inputs),
            "node.group.list": lambda: self._group_list(store),
            "node.group.set": lambda: self._group_set(store, admin, inputs),
            "node.group.remove": lambda: self._group_remove(store, admin, str(inputs["group"])),
            "node.user.promote": lambda: self._user_role(
                store, admin, str(inputs["name"]), ROLE_ADMIN
            ),
            "node.user.demote": lambda: self._user_role(
                store, admin, str(inputs["name"]), ROLE_USER
            ),
        }
        route = routes.get(action)
        if route is None:
            raise AccountsError(TEXT["unavailable"])
        return route()

    def _usage(self, store: AccountsStore, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """Return primary-held counts for the selected period and grouping.

        The tokens come from the FrontDoor's routing log and the gate's own beside it: nothing else
        on the primary counts them, and the store's `usage` table has none of them. Each log
        drops its oldest lines: when the period starts before what is left, `since` is the time
        from which its tokens are counted.
        """
        from dreamference.accounts.usage import BY_GROUP, BY_USER, UsageCounters
        from dreamference.node.group_endpoint.routing_log import RoutingLog
        from dreamference.vllm_server.model_gate_settings import GATE_DIR_REL

        by = str(inputs.get("by") or BY_USER)
        start, end = str(inputs.get("from") or ""), str(inputs.get("to") or "")
        try:
            routed = RoutingLog.tokens(self.home / GATE_DIR_REL, start, end)
            since = RoutingLog.since(self.home / GATE_DIR_REL)
        except OSError as error:
            raise AccountsError(TEXT["no_routing_log"]) from error
        groups = AccountsGroups(self.groups_path).user_groups() if by == BY_GROUP else {}
        rows = [
            {
                "key": row[by],
                "devices": row["devices"],
                "sessions": row["sessions"],
                "tokens": row["tokens"],
                "keys": row["api_keys"],
            }
            for row in UsageCounters(store).report(
                start,
                end,
                by,
                groups,
                routed,
            )
        ]
        fields: dict[str, Any] = {"rows": rows}
        if since is not None and f"{start}T00:00:00Z" < since:
            fields["since"] = since
        return {"summary": json.dumps(fields, separators=(",", ":")), "fields": fields}

    def _invites_list(self, db: sqlite3.Connection) -> dict[str, Any]:
        invites = self._read_invites(db)
        return {"summary": f"{len(invites)} open invite(s)", "fields": {"invites": invites}}

    def _channels_for(self, store: AccountsStore, name: str) -> dict[str, Any]:
        user = self._active_person(store, name)
        channels = self._user_channels(store.db, user["user_id"])
        return {"summary": f"{len(channels)} bound chat(s)", "fields": {"channels": channels}}

    @staticmethod
    def _user_restore(store: AccountsStore, admin: str, name: str) -> dict[str, Any]:
        out = AccountLifecycle(store).restore(name, admin)
        return {"summary": out["message"], "fields": {"name": out["name"]}}

    @staticmethod
    def _active_person(store: AccountsStore, name: str) -> dict[str, Any]:
        user = store.user_by_name(name)
        if user.get("service") or user.get("username") != name:
            raise AccountsError(TEXT["bad_user"])
        return user

    @classmethod
    def _picked_person(cls, store: AccountsStore, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """The live account of the picker's name, and of its ID when the page sent that too."""
        user = cls._active_person(store, str(inputs["name"]))
        if inputs.get(USER_ID_FIELD) not in (None, user["user_id"]):
            raise AccountsError(GROUPS_TEXT["person_changed"])
        return user

    def _group_names(self) -> list[str]:
        groups = AccountsGroups(self.groups_path)
        return sorted(name for name in groups.list_groups() if self._valid_pick(name))

    def _user_list(self, store: AccountsStore, include_sessions: bool) -> dict[str, Any]:
        # One reading, before the accounts: an account made after it has an ID that is not in it.
        policy = AccountsGroups(self.groups_path).read()
        membership = AccountsGroups.membership(policy)
        raw_users = store.list_users(sessions=False)
        locked_for_user = (
            store.shared_password_lock
            if self.shared_throttle_enabled()
            else AccountsUnlocks(store).locked_for
        )
        users_out: list[dict[str, Any]] = []
        for row in raw_users:
            username = row["username"]
            uid = row["user_id"]
            entry: dict[str, Any] = {
                "username": username,
                "role": row["role"],
                "service": bool(row["service"]),
                "created": row["created"],
                "lastUse": row["last_use"],
                "group": membership.get(uid),
                "limits": AccountsGroups.own_limits(policy, uid),
                "effectiveLimits": AccountsGroups.effective(policy, uid),
            }
            if not row["service"]:
                entry["userId"] = str(uid)
                entry["hasPassword"] = row["has_password"]
                locked_for = locked_for_user(username)
                entry["locked"] = locked_for > 0
                entry["lockedFor"] = locked_for
            if include_sessions and not row["service"]:
                sessions = store.sessions(uid)
                entry["sessions"] = [
                    {
                        "id": str(item["id"]),
                        "client": item["client_id"],
                        "device": item["machine"],
                        "created": item["created"],
                        "lastUse": item["last_use"],
                    }
                    for item in sessions
                ]
                entry["devices"] = sorted(
                    {item["machine"] for item in sessions if self._valid_pick(item["machine"])}
                )
                entry["channels"] = self._user_channels(store.db, uid)
            users_out.append(entry)

        removed = self._read_removed(store.db)
        keys_out: list[dict[str, Any]] | None = None
        regular_keys_out: list[dict[str, Any]] | None = None
        keys_unavailable = False
        try:
            regular_keys_out = self._regular_keys_rows(store.db)
            keys_out = [row for row in regular_keys_out if row["status"] == KEY_STATUS_ACTIVE]
        except AccountsError:
            keys_unavailable = True

        fields: dict[str, Any] = {
            "users": users_out,
            "removed": removed,
            "keys": keys_out,
            "regularKeys": regular_keys_out,
            "keysUnavailable": keys_unavailable,
            "fleetLimits": policy["fleet"],
            "groupCount": len(policy["groups"]),
        }
        if keys_unavailable:
            fields["keysError"] = KEY_STORE_UNAVAILABLE
        active_count = sum(1 for item in users_out if not item["service"])
        summary = [f"{active_count} account(s)"]
        summary.extend(item[ERASURE_PENDING] for item in removed if ERASURE_PENDING in item)
        return {"summary": "\n".join(summary), "fields": fields}

    @staticmethod
    def _sanitize_key_name(raw: str) -> str:
        scrubbed = KEY_SECRET_IN_LABEL.sub("[redacted]", raw)
        scrubbed = _KEY_LABEL_UNSAFE.sub("[redacted]", scrubbed)
        return scrubbed[:128]

    def _regular_keys_rows(self, db: sqlite3.Connection) -> list[dict[str, Any]]:
        try:
            rows = db.execute(
                "SELECT u.user_id, u.username, u.service, r.key_ref, k.key_name AS name,"
                " k.created, k.last_use, k.revoked"
                " FROM keys k JOIN users u USING (user_id)"
                " LEFT JOIN key_references r USING (key_hash)"
                " WHERE u.removed IS NULL"
                " AND k.key_hash NOT IN (SELECT key_hash FROM admin_key_expiry)"
                " ORDER BY (k.revoked IS NOT NULL), u.username_lower, k.created, r.key_ref"
            ).fetchall()
        except sqlite3.Error:
            raise AccountsError(KEY_STORE_UNAVAILABLE) from None

        out: list[dict[str, Any]] = []
        counted = ModelGateKeyUsage.of_node()  # empty but on a node that counts (CL-47)
        revoked_seq = 0
        for row in rows:
            uid = row["user_id"]
            if not AccountsStore._selectable_account_id(uid):
                raise AccountsError(KEY_STORE_UNAVAILABLE)
            if row["service"]:
                continue
            username = str(row["username"])
            if not self._valid_pick(username):
                raise AccountsError(KEY_STORE_UNAVAILABLE)
            raw_ref = row["key_ref"]
            revoked_raw = row["revoked"]
            safe_name = self._sanitize_key_name(str(row["name"]))
            created = float(row["created"])
            last_use = float(row["last_use"]) if row["last_use"] is not None else None
            if revoked_raw is None:
                if not isinstance(raw_ref, str) or not _HEX_32.fullmatch(raw_ref):
                    raise AccountsError(KEY_STORE_UNAVAILABLE)
                out.append(
                    {
                        "selector": f"{uid}:{raw_ref}",
                        "accountId": str(uid),
                        "username": username,
                        "keyId": raw_ref,
                        "name": safe_name,
                        "created": created,
                        "lastUse": last_use,
                        "revokedAt": None,
                        "status": KEY_STATUS_ACTIVE,
                        "revocable": True,
                        **({"usage": counted[raw_ref]} if raw_ref in counted else {}),
                    }
                )
            else:
                revoked_seq += 1
                key_id = (
                    raw_ref
                    if isinstance(raw_ref, str) and _HEX_32.fullmatch(raw_ref)
                    else f"revoked-{revoked_seq}"
                )
                out.append(
                    {
                        "selector": None,
                        "accountId": str(uid),
                        "username": username,
                        "keyId": key_id,
                        "name": safe_name,
                        "created": created,
                        "lastUse": last_use,
                        "revokedAt": float(revoked_raw),
                        "status": KEY_STATUS_REVOKED,
                        "revocable": False,
                    }
                )
        return out

    def regular_keys_for_admin(self) -> tuple[list[dict[str, Any]] | None, bool]:
        """Reads all accounts' regular API key metadata read-only on the authoritative primary.

        Returns:
            Tuple of ``(rows, unavailable)`` without creating or mutating ``accounts.db``.
        """
        if self._verified_actor() is None:
            return None, True
        try:
            with closing(
                sqlite3.connect(f"{self.store_path.resolve().as_uri()}?mode=ro", uri=True)
            ) as db:
                db.row_factory = sqlite3.Row
                return self._regular_keys_rows(db), False
        except (OSError, sqlite3.Error, AccountsError):
            return None, True

    def _read_invites(self, db: sqlite3.Connection) -> list[dict[str, Any]]:
        if not self._table_exists(db, "invites"):
            return []
        now = time.time()
        rows = db.execute(
            "SELECT invite_id, role, group_name, note, issued_by, created, expires FROM invites"
            " WHERE kind = ? AND used IS NULL AND revoked IS NULL AND expires > ? ORDER BY created",
            (KIND_INVITE, now),
        ).fetchall()
        return [
            {
                "id": row["invite_id"],
                "role": row["role"],
                "group": row["group_name"],
                "note": row["note"],
                "issuedBy": row["issued_by"],
                "created": row["created"],
                "expires": row["expires"],
            }
            for row in rows
        ]

    def _read_removed(self, db: sqlite3.Connection) -> list[dict[str, Any]]:
        if not self._table_exists(db, "lifecycle_removed"):
            return []
        groups = AccountsGroups(self.groups_path)
        now = time.time()
        rows = db.execute(
            "SELECT user_id, username, removed, purge_after, bindings FROM lifecycle_removed"
            " ORDER BY removed",
        ).fetchall()
        counts: dict[str, int] = {}
        for row in rows:
            key = str(row["username"]).lower()
            counts[key] = counts.get(key, 0) + 1
        out: list[dict[str, Any]] = []
        for row in rows:
            username = str(row["username"])
            uid = str(row["user_id"])
            unambiguous = (
                counts[username.lower()] == 1
                and self._valid_pick(username)
                and not _HEX_32.fullmatch(username)
            )
            selector = username if unambiguous else uid
            if not self._valid_pick(selector):
                continue
            try:
                bound = bool(json.loads(row["bindings"]))
            except (TypeError, ValueError):
                bound = False
            out.append(
                {
                    "selector": selector,
                    "name": username,
                    "removed": row["removed"],
                    "keptUntil": row["purge_after"],
                    "hasChat": bound,
                    **(
                        {ERASURE_PENDING: AccountLifecycle.pending_message(uid, groups)}
                        if row["purge_after"] <= now
                        else {}
                    ),
                }
            )
        return out

    def _removed_pick_items(self, db: sqlite3.Connection) -> list[str]:
        entries = self._read_removed(db)
        seen: list[str] = []
        for item in entries:
            if ERASURE_PENDING not in item and item["selector"] not in seen:
                seen.append(item["selector"])
        return seen

    def _user_channels(self, db: sqlite3.Connection, user_id: str) -> list[dict[str, str]]:
        if not self._table_exists(db, "bindings"):
            return []
        rows = db.execute(
            "SELECT chat_kind, chat_identity FROM bindings WHERE user_id = ? ORDER BY created DESC",
            (user_id,),
        ).fetchall()
        out: list[dict[str, str]] = []
        for row in rows:
            bid = AccountsBindings.binding_id(row["chat_kind"], row["chat_identity"])
            if self._valid_pick(bid):
                out.append({"id": bid, "kind": str(row["chat_kind"])})
        return out

    def _device_picks(self, store: AccountsStore, users: list[dict[str, Any]]) -> list[str]:
        seen: list[str] = []
        for user in users:
            for item in store.sessions(user["user_id"]):
                machine = item["machine"]
                if self._valid_pick(machine) and machine not in seen:
                    seen.append(machine)
        return seen

    def _session_picks(self, store: AccountsStore, users: list[dict[str, Any]]) -> list[str]:
        seen: list[str] = []
        for user in users:
            for item in store.sessions(user["user_id"]):
                sid = str(item["id"])
                if self._valid_pick(sid) and sid not in seen:
                    seen.append(sid)
        return seen

    def _channel_picks(self, db: sqlite3.Connection, users: list[dict[str, Any]]) -> list[str]:
        seen: list[str] = []
        for user in users:
            for channel in self._user_channels(db, user["user_id"]):
                if channel["id"] not in seen:
                    seen.append(channel["id"])
        return seen

    @staticmethod
    def _duration_seconds(raw: object) -> int:
        if not isinstance(raw, str):
            raise AccountsError("An invite expires after 1 minute to 30 days.")
        match = _DURATION.fullmatch(raw)
        if match is None:
            raise AccountsError("An invite expires after 1 minute to 30 days.")
        return int(match[1]) * _UNIT_SECONDS[match[2]]

    def _user_invite(
        self, store: AccountsStore, admin: str, inputs: Mapping[str, Any], *, stepped: bool
    ) -> dict[str, Any]:
        from dreamference.admin.runner import AdminRunner

        role = str(inputs["role"])
        ttl = self._duration_seconds(inputs["expires"])
        group = str(inputs["group"]) if inputs.get("group") else None
        if group is not None and group not in self._group_names():
            raise AccountsError("There is no such group.")
        note = str(inputs["note"]) if inputs.get("note") else None
        made = AccountsInvites(store).issue(
            admin=admin, role=role, expires=ttl, group=group, note=note, step_up=stepped
        )
        AdminRunner.emit_once("link", made["link"])
        AdminRunner.emit_once("code", made["code"])
        return {
            "summary": TEXT["invite_created"].format(role=role),
            "fields": {
                "inviteId": made["invite_id"],
                "role": role,
                "expires": made["expires"],
                "group": group,
            },
        }

    @staticmethod
    def _user_invite_revoke(store: AccountsStore, admin: str, invite_id: str) -> dict[str, Any]:
        if not AccountsInvites(store).revoke(invite_id, admin):
            raise AccountsError(TEXT["invite_missing"])
        return {
            "summary": TEXT["invite_revoked"].format(invite=invite_id),
            "fields": {"invite": invite_id},
        }

    def _user_reset(
        self, store: AccountsStore, admin: str, inputs: Mapping[str, Any], *, stepped: bool
    ) -> dict[str, Any]:
        from dreamference.admin.runner import AdminRunner

        user = self._active_person(store, str(inputs["name"]))
        channel = str(inputs["channel"]) if inputs.get("channel") else None
        hand_over = inputs.get("handOver") is True
        sender: Sender | None = AdminAccounts.__dict__.get("CHAT_SENDER")
        answer = AccountsInvites(store, sender=sender).reset(
            admin=admin,
            name=user["username"],
            channel=channel,
            hand_over=hand_over,
            step_up=stepped,
        )
        if channel:
            sent = str(answer.get("sent", ""))
            return {
                "summary": TEXT["reset_sent"].format(sent=sent),
                "fields": {"sent": sent},
            }
        AdminRunner.emit_once("link", answer["once"])
        page_text = str(answer["page"])
        return {
            "summary": page_text,
            "fields": {"handOver": True, "page": page_text},
        }

    def _user_remove(self, store: AccountsStore, admin: str, name: str) -> dict[str, Any]:
        user = self._active_person(store, name)
        out = AccountLifecycle(store).remove(user["username"], admin)
        return {
            "summary": out["message"],
            "fields": {"name": out["name"], "keptUntil": out["keptUntil"]},
        }

    def _user_purge(self, store: AccountsStore, admin: str, name: str) -> dict[str, Any]:
        out = AccountLifecycle(store).purge_after_step_up(name, admin)
        return {"summary": out["message"], "fields": {"name": out["name"]}}

    def _user_stop(
        self, store: AccountsStore, admin: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        user = self._active_person(store, str(inputs["name"]))
        if inputs.get("key"):
            return self._stop_regular_key(store, user, str(inputs["key"]), admin)
        if inputs.get("device"):
            out = AccountLifecycle(store).stop(
                user["username"], admin, "device", str(inputs["device"])
            )
            return {"summary": out["message"], "fields": {"kind": "device"}}
        if inputs.get("session"):
            out = AccountLifecycle(store).stop(
                user["username"], admin, "session", str(inputs["session"])
            )
            return {"summary": out["message"], "fields": {"kind": "session"}}
        raise AccountsError(AccountLifecycle.text("lifecycle.stop_kind"))

    @staticmethod
    def _stop_regular_key(
        store: AccountsStore, user: dict[str, Any], selector: str, admin: str
    ) -> dict[str, Any]:
        match = _KEY_SELECTOR.fullmatch(selector)
        if match is None or match[1] != user["user_id"]:
            raise AccountsError(KEY_UNAVAILABLE)
        stopped = AccountLifecycle(store).stop_regular_key(match[1], match[2], admin)
        return {
            "summary": TEXT["key_revoked"].format(name=stopped["name"], user=user["username"]),
            "fields": {"name": stopped["name"], "last_use": stopped["last_use"]},
        }

    def _user_key(
        self, store: AccountsStore, admin: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        from dreamference.admin.runner import AdminRunner
        from dreamference.node.cluster_door_setup import ClusterDoorSetup

        user = self._active_person(store, str(inputs["name"]))
        if inputs.get("revoke"):
            return self._stop_regular_key(store, user, str(inputs["revoke"]), admin)
        key_name = str(inputs.get("keyName") or "")
        raw_key = store.mint_key(user["username"], key_name, client=f"admin:{admin}")
        AdminRunner.emit_once("key", raw_key)
        safe_label = KEY_SECRET_IN_LABEL.sub("[redacted]", key_name)
        address, problem = ClusterDoorSetup.client_address()
        return {
            "summary": TEXT["key_created" if address else "key_created_no_address"].format(
                name=safe_label,
                user=user["username"],
                address=address,
                problem=" ".join((problem or "").split()),
            ),
            "fields": {"name": safe_label},
        }

    def _user_limits(
        self, store: AccountsStore, admin: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        user = self._picked_person(store, inputs)
        groups = AccountsGroups(self.groups_path)
        uid = user["user_id"]
        settled = ""
        if inputs.get(SET_ASIDE_FIELD):
            settled = self._settle(store, admin, user, str(inputs[SET_ASIDE_FIELD]))
        # A limit that is not sent stays as it is; None clears it.
        sent = {field: inputs[field] for field in (SESSIONS_FIELD, TOKENS_FIELD) if field in inputs}
        changes = groups.edit_user_limits(uid, sent, live=store.live_people)
        new = changes["new"]
        store.audit(
            f"limits:sessions={new['sessions']}:tokens={new['tokensPerDay']}:by={admin}",
            user["username"],
            "admin",
            "ok",
        )
        old = changes["old"]
        if old["sessions"] is None and old["tokensPerDay"] is None:
            undo = " To undo, clear both limits for the group or fleet default."
        else:
            undo = (
                f" To undo, set sessions={old['sessions']} and tokensPerDay={old['tokensPerDay']}."
            )
        return {
            "summary": TEXT["limits_saved"].format(name=user["username"], undo=undo) + settled,
            "fields": {
                "name": user["username"],
                "old": old,
                "new": new,
                "effective": groups.effective_limits(uid),
            },
        }

    def _settle(self, store: AccountsStore, admin: str, user: dict[str, Any], choice: str) -> str:
        """Gives the account what an old groups file has under its name, or drops that."""
        name = user["username"]
        left = AccountsGroups(self.groups_path).settle(
            name, user["user_id"], give=choice == GIVE, live=store.live_people
        )
        store.audit(f"set-aside-{choice}:by={admin}", name, "admin", "ok")
        if choice != GIVE:
            return TEXT["aside_dropped"].format(name=name)
        given = TEXT["aside_given"].format(name=name)
        return given + (TEXT["aside_left"].format(rest=self._aside_text(left)) if left else "")

    @staticmethod
    def _aside_text(entry: Mapping[str, Any]) -> str:
        """An entry of an old groups file in words: its group and its limits."""
        parts = [f"group {entry['group']}"] if entry["group"] else []
        parts.extend(
            f"{entry[key]} {label}" for key, label in LIMIT_LABELS.items() if entry[key] is not None
        )
        return ", ".join(parts) or "nothing"

    def _group_list(self, store: AccountsStore) -> dict[str, Any]:
        policy = AccountsGroups(self.groups_path).read()
        people = store.live_people()
        items = []
        for name, entry in sorted(policy["groups"].items()):
            live = sorted((people[uid], uid) for uid in entry["members"] if uid in people)
            items.append(
                {
                    "name": name,
                    "members": [username for username, _uid in live],
                    "memberIds": [uid for _username, uid in live],
                    # Removed accounts that are still in it: a restored one is a member again.
                    "removedMembers": len(entry["members"]) - len(live),
                    "sessions": entry["sessions"],
                    "tokensPerDay": entry["tokensPerDay"],
                }
            )
        ids = {username: uid for uid, username in people.items()}
        aside = [
            {"name": name, "userId": ids.get(name), **entry}
            for name, entry in sorted(policy[SET_ASIDE_FIELD].items())
        ]
        summary = [f"{len(items)} group(s)"]
        if aside:
            summary.append(TEXT["aside"])
            summary.extend(f"{entry['name']}: {self._aside_text(entry)}" for entry in aside)
        return {
            "summary": "\n".join(summary),
            "fields": {"groups": items, "fleet": policy["fleet"], SET_ASIDE_FIELD: aside},
        }

    def _group_set(
        self, store: AccountsStore, admin: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        group_name = str(inputs["group"])
        # A field that is not sent stays as it is; an empty list or None clears it.
        changes = {
            field: inputs[field] for field in (SESSIONS_FIELD, TOKENS_FIELD) if field in inputs
        }
        if MEMBERS in inputs:
            picked = [
                str(self._active_person(store, str(member))["user_id"])
                for member in inputs["members"]
            ]
            if set(inputs.get(MEMBER_IDS_FIELD, picked)) != set(picked):
                raise AccountsError(GROUPS_TEXT["person_changed"])
            changes["members"] = picked
        elif MEMBER_IDS_FIELD in inputs:
            changes["members"] = list(inputs[MEMBER_IDS_FIELD])
        saved = AccountsGroups(self.groups_path).edit_group(
            group_name,
            changes,
            expected_members=inputs.get("expectedMembers"),
            live=store.live_people,
        )
        people = store.live_people()
        saved["members"] = sorted(people[uid] for uid in saved["members"] if uid in people)
        store.audit(f"group-set:group={group_name}:by={admin}", admin, "admin", "ok")
        return {
            "summary": TEXT["group_saved"].format(group=group_name),
            "fields": {
                "group": group_name,
                **saved,
            },
        }

    def _group_remove(self, store: AccountsStore, admin: str, group_name: str) -> dict[str, Any]:
        AccountsGroups(self.groups_path).remove_group(group_name)
        store.audit(f"group-remove:group={group_name}:by={admin}", admin, "admin", "ok")
        return {
            "summary": TEXT["group_removed"].format(group=group_name),
            "fields": {"group": group_name},
        }

    def _user_role(
        self, store: AccountsStore, admin: str, name: str, target_role: str
    ) -> dict[str, Any]:
        user = self._active_person(store, name)
        old_role = str(user["role"])
        store.set_role(user["username"], target_role)
        store.audit(f"role:{old_role}->{target_role}:by={admin}", user["username"], "admin", "ok")
        undo_action = "demote" if target_role == ROLE_ADMIN else "promote"
        return {
            "summary": TEXT["role_set"].format(
                name=user["username"], role=target_role, undo_action=undo_action
            ),
            "fields": {"name": user["username"], "oldRole": old_role, "role": target_role},
        }
