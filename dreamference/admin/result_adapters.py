"""Typed result adapters projecting local `ragon-admin` envelopes into Admin REST v1 schemas.

The runner (`ragon-admin admin-exec`) produces one uniform envelope (`{"ok", "summary", "fields",
"log", "once"}`). The official Admin REST API (specs/DREAMFERENCE_RAGON_ADMIN_REST_API.md) returns
typed resource objects (`Server`, `Card`, `Accounts`, `BackupStatus`, `Capabilities`, `Outcome`,
`Report`, etc.) matching `docs/reference/admin-rest-v1.openapi.json`. Keeping the projection in one
deterministic table lets both the local runner and the web server adapt results without duplicating
command execution.
"""

from __future__ import annotations

from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from typing import Any, Final

from dreamference.admin.availability import AdminAvailability

DEFAULT_PAGE_SIZE: Final[int] = 50
MIN_PAGE_SIZE: Final[int] = 1
MAX_PAGE_SIZE: Final[int] = 200
CURSOR_PREFIX: Final[str] = "offset:"
MAX_OFFSET_DIGITS: Final[int] = 9

HEALTH_OK: Final[str] = "ok"
HEALTH_DEGRADED: Final[str] = "degraded"
HEALTH_DOWN: Final[str] = "down"
HEALTH_UNKNOWN: Final[str] = "unknown"
SERVER_HEALTHS: Final[frozenset[str]] = frozenset(
    {HEALTH_OK, HEALTH_DEGRADED, HEALTH_DOWN, HEALTH_UNKNOWN}
)
ROLE_PRIMARY: Final[str] = "primary"
ROLE_MEMBER: Final[str] = "member"
STATE_ONLINE: Final[str] = "online"
STATE_OFFLINE: Final[str] = "offline"
STATE_UNKNOWN: Final[str] = "unknown"
NODE_STATES: Final[frozenset[str]] = frozenset({STATE_ONLINE, STATE_OFFLINE, STATE_UNKNOWN})
KEY_REVOKED: Final[str] = "revoked"
ATTR_KEY_FIELD: Final[str] = "key"
TIMEZONE_UTC: Final[str] = "UTC"
STATE_FAILED: Final[str] = "failed"
SCHEMA_CERTIFICATES: Final[str] = "Certificates"
SCHEMA_KEYS: Final[str] = "Keys"
FIELD_VERIFIED: Final[str] = "verified"
FIELD_WORKS: Final[str] = "works"
HTTP_BAD_REQUEST: Final[int] = 400
HTTP_FORBIDDEN: Final[int] = 403
HTTP_NOT_FOUND: Final[int] = 404
HTTP_CONFLICT: Final[int] = 409
HTTP_UNAVAILABLE: Final[int] = 503

STATUS_503_CODES: Final[frozenset[str]] = frozenset(
    {
        "unavailable",
        "cert_lifecycle_unavailable",
        "certificates_unavailable",
        "keys_unavailable",
        "not_ready",
        "planned",
        "not_wired",
        "no_runner",
    }
)
STATUS_403_CODES: Final[frozenset[str]] = frozenset(
    {
        "airgap",
        "airgapped",
        "no_source",
        "ownership",
        "read_only_worker",
        "secret_output",
        "manual",
        "ticket",
        "lifecycle",
        "platform",
        "unowned_job",
    }
)
STATUS_409_CODES: Final[frozenset[str]] = frozenset({"busy", "busy_now", "conflict"})
STATUS_404_CODES: Final[frozenset[str]] = frozenset({"no_job"})

PEER_INFO_FIELDS: Final[tuple[str, ...]] = (
    "node",
    "name",
    "user",
    "version",
    "linger",
    "model_port",
    "model_probe_leaf",
    "mem_available",
    "mem_total",
    "runner",
    "follows",
)

PEER_JOB_FIELDS: Final[tuple[str, ...]] = (
    "id",
    "status",
    "command",
    "branch",
    "submitted",
    "finished",
    "exit_code",
    "note",
    "fetched",
    "out_files",
    "prune_after",
)

REQUIRED_SCHEMA_FIELDS: Final[dict[str, tuple[str, ...]]] = {
    "Server": ("health", "port", "sessions"),
    "PeerInfo": ("version",),
    "PeerNightStatus": ("status",),
    "PeerJobs": ("items",),
    "Log": ("items", "events", "lines"),
    "Nodes": ("nodes", "items"),
    "Accounts": ("users", "items"),
    "RemovedAccounts": ("removed", "items"),
    "Limits": ("fleetLimits", "fleet", "sessions", "tokensPerDay"),
    "Invites": ("invites", "items"),
    "Groups": ("groups", "items"),
    "Keys": ("keys", "regularKeys", "items"),
    "Certificates": ("certificates", "items"),
    "BackupStatus": ("destination", "schedule", "backups", "archives", "last"),
    "Backups": ("backups", "archives", "items"),
    "Choices": ("items", "choices"),
    "HostCheck": ("checks", "items"),
    "RootHelper": ("installed", "works", "working", "verbs"),
    "ManualStep": ("command", "reason"),
    "Forge": ("role", "enabled", "running"),
    "Storage": ("usage", "items", "budgetGb", "budgetBytes", "usedBytes"),
    "AirGap": ("level", "configured"),
    "Sidecar": ("state", "enabled", "id"),
    "Card": ("nodeId", "up", "version", "platform"),
    "Metrics": ("series", "items"),
    "Alerts": ("alerts", "items"),
    "AuditEvents": ("events", "items", "lines"),
    "Switches": ("switches", "items"),
    "Energy": ("series", "samples", "energy_per_day", "dailyWh", "quiet_hours", "quietFrom"),
    "Capabilities": ("actions",),
}


def _status_for_code(code: str, *, greyed: bool = False) -> int:
    if greyed or code in STATUS_503_CODES:
        return HTTP_UNAVAILABLE
    if code in STATUS_403_CODES:
        return HTTP_FORBIDDEN
    if code in STATUS_409_CODES:
        return HTTP_CONFLICT
    if code in STATUS_404_CODES:
        return HTTP_NOT_FOUND
    return HTTP_BAD_REQUEST


def _first_present(mapping: Mapping[str, object], *keys: str, default: object = None) -> object:
    for key in keys:
        if key in mapping and mapping[key] is not None:
            return mapping[key]
    return default


def _str_or_none(value: object) -> str | None:
    if isinstance(value, str) and value:
        return value
    return None


def _int_or_none(value: object) -> int | None:
    if isinstance(value, bool):
        return None
    if isinstance(value, int):
        return value
    if isinstance(value, float):
        return int(value)
    return None


def _num_or_none(value: object) -> int | float | None:
    if isinstance(value, bool):
        return None
    if isinstance(value, int | float):
        return value
    return None


def _scalar_value(value: object) -> str | int | float | bool | None:
    if value is None or isinstance(value, str | int | float | bool):
        return value
    return str(value)


def _attr(key: str, value: object, unit: str | None = None) -> dict[str, Any]:
    out: dict[str, Any] = {"key": key, "value": _scalar_value(value)}
    if unit is not None:
        out["unit"] = unit
    return out


def _dict_attrs(mapping: Mapping[str, Any]) -> list[dict[str, Any]]:
    return [_attr(str(k), v) for k, v in mapping.items()]


def _entry(entry_id: str, mapping: Mapping[str, Any]) -> dict[str, Any]:
    return {"id": entry_id, "attributes": _dict_attrs(mapping)}


class AdminResultAdapters:
    """Projects `AdminRunner.run` envelopes into OpenAPI v1 response payloads."""

    class Error(ValueError):
        """Raised when a runner envelope is failed, refused, greyed, unavailable or unwired."""

        def __init__(
            self,
            code: str,
            message: str,
            *,
            status: int = HTTP_BAD_REQUEST,
            greyed: bool = False,
        ) -> None:
            """Initializes an adapter error with its wire code, message and HTTP status."""
            super().__init__(message)
            self.code = code
            self.message = message
            self.status = status
            self.greyed = greyed

    @dataclass(frozen=True)
    class Context:
        """Call-site context for projecting a runner envelope into a REST schema."""

        action: str = ""
        node_id: str = ""
        node_name: str = ""
        role: str = ROLE_PRIMARY
        page_size: int = DEFAULT_PAGE_SIZE
        page_token: str | None = None

    @classmethod
    def paginate(
        cls,
        items: Sequence[dict[str, Any]],
        page_size: int = DEFAULT_PAGE_SIZE,
        page_token: str | None = None,
    ) -> dict[str, Any]:
        """Slices a list of items with a deterministic offset cursor.

        Args:
            items: Full ordered sequence of projected resource items.
            page_size: Requested page size (`1..200`).
            page_token: Optional `"offset:<n>"` cursor from a prior page.

        Returns:
            `{"items": [...], "nextPageToken": str | None}` (raises `ValueError` on bad cursor).
        """
        if page_size < MIN_PAGE_SIZE or page_size > MAX_PAGE_SIZE:
            raise ValueError("pageSize out of range")
        offset = 0
        if page_token is not None and page_token != "":
            if not page_token.startswith(CURSOR_PREFIX):
                raise ValueError("invalid pageToken")
            tail = page_token[len(CURSOR_PREFIX) :]
            if not (tail.isascii() and tail.isdigit() and len(tail) <= MAX_OFFSET_DIGITS):
                raise ValueError("invalid pageToken")
            offset = int(tail)
            if offset > len(items) and len(items) > 0:
                raise ValueError("invalid pageToken")
        window = list(items[offset : offset + page_size])
        next_offset = offset + page_size
        next_token = f"{CURSOR_PREFIX}{next_offset}" if next_offset < len(items) else None
        return {"items": window, "nextPageToken": next_token}

    @classmethod
    def adapt(
        cls,
        schema: str,
        envelope: Mapping[str, Any],
        context: AdaptContext | None = None,
    ) -> dict[str, Any]:
        """Projects one runner envelope into the requested OpenAPI schema name.

        Args:
            schema: OpenAPI component schema name (`"Server"`, `"Outcome"`, `"Report"`, etc.).
            envelope: Result dictionary from `AdminRunner.run`.
            context: Optional node and pagination metadata.

        Returns:
            JSON-serializable dictionary conforming to `schema`.
        """
        ctx = context or AdaptContext()
        cls._check_envelope(schema, envelope)
        adapters: dict[str, Callable[[Mapping[str, Any], AdaptContext], dict[str, Any]]] = {
            "Outcome": cls._outcome,
            "Report": cls._report,
            "Server": cls._server,
            "PeerInfo": cls._peer_info,
            "PeerNightStatus": cls._peer_night_status,
            "PeerJobs": cls._peer_jobs,
            "Log": cls._log,
            "Nodes": cls._nodes,
            "Accounts": cls._accounts,
            "RemovedAccounts": cls._removed_accounts,
            "Limits": cls._limits,
            "Invites": cls._invites,
            "Groups": cls._groups,
            "Keys": cls._keys,
            "Certificates": cls._certificates,
            "BackupStatus": cls._backup_status,
            "Backups": cls._backups,
            "Choices": cls._choices,
            "HostCheck": cls._host_check,
            "RootHelper": cls._root_helper,
            "ManualStep": cls._manual_step,
            "Forge": cls._forge,
            "Storage": cls._storage,
            "AirGap": cls._airgap,
            "Sidecar": cls._sidecar,
            "Card": cls._card,
            "Metrics": cls._metrics,
            "Alerts": cls._alerts,
            "AuditEvents": cls._audit_events,
            "Switches": cls._switches,
            "Energy": cls._energy,
            "Capabilities": cls._capabilities,
        }
        fn = adapters.get(schema, cls._report)
        return fn(envelope, ctx)

    @staticmethod
    def _fields(envelope: Mapping[str, Any]) -> Mapping[str, Any]:
        raw = envelope.get("fields")
        return raw if isinstance(raw, Mapping) else {}

    @classmethod
    def _check_envelope(cls, schema: str, envelope: Mapping[str, Any]) -> None:
        greyed = bool(envelope.get("greyed"))
        refused = _str_or_none(envelope.get("refused"))
        if envelope.get("ok") is False or greyed or refused is not None:
            code = refused or ("unavailable" if greyed else "command_failed")
            msg = str(
                envelope.get("summary")
                or envelope.get("reason")
                or envelope.get("error")
                or "Command refused."
            )
            raise AdminAdapterError(
                code,
                msg,
                status=_status_for_code(code, greyed=greyed),
                greyed=greyed,
            )
        fields = cls._fields(envelope)
        if schema == SCHEMA_CERTIFICATES and fields.get("certificatesUnavailable") is True:
            msg = str(
                fields.get("certificatesReason")
                or envelope.get("summary")
                or "Certificate inventory is unavailable for this node."
            )
            raise AdminAdapterError("certificates_unavailable", msg, status=HTTP_UNAVAILABLE)
        if schema == SCHEMA_KEYS and fields.get("regularKeysUnavailable") is True:
            msg = str(envelope.get("summary") or "API key inventory is unavailable for this node.")
            raise AdminAdapterError("keys_unavailable", msg, status=HTTP_UNAVAILABLE)
        required = REQUIRED_SCHEMA_FIELDS.get(schema)
        if required is not None and not any(k in fields for k in required):
            msg = str(
                envelope.get("summary")
                or f"This node's runner did not return structured {schema} fields."
            )
            raise AdminAdapterError("not_wired", msg, status=HTTP_UNAVAILABLE)

    @classmethod
    def _outcome(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        del ctx
        fields = cls._fields(envelope)
        changed = bool(fields.get("changed", envelope.get("ok") is True))
        out: dict[str, Any] = {
            "summary": str(envelope.get("summary") or ""),
            "changed": changed,
        }
        if isinstance(fields.get("restartRequired"), bool):
            out["restartRequired"] = fields["restartRequired"]
        once = envelope.get("once")
        if isinstance(once, Mapping) and once:
            out["once"] = {str(k): str(v) for k, v in once.items()}
        return out

    @classmethod
    def _report(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        fields = cls._fields(envelope)
        entries: list[dict[str, Any]] = []
        raw_items = fields.get("items") or fields.get("rows")
        if isinstance(raw_items, list):
            for idx, item in enumerate(raw_items):
                if isinstance(item, Mapping):
                    eid = str(item.get("id") or item.get("name") or f"row-{idx}")
                    entries.append(_entry(eid, item))
                else:
                    entries.append(_entry(f"row-{idx}", {"value": item}))
        elif fields:
            entries.append(_entry(ctx.action or "result", fields))
        else:
            log_lines = envelope.get("log")
            if isinstance(log_lines, list):
                entries.extend(
                    _entry(f"line-{idx}", {"text": str(line)}) for idx, line in enumerate(log_lines)
                )
        paged = cls.paginate(entries, ctx.page_size, ctx.page_token)
        return {
            "summary": str(envelope.get("summary") or ""),
            "items": paged["items"],
            "nextPageToken": paged["nextPageToken"],
        }

    @classmethod
    def _server(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        del ctx
        fields = cls._fields(envelope)
        raw_health = str(fields.get("health") or HEALTH_UNKNOWN)
        health = raw_health if raw_health in SERVER_HEALTHS else HEALTH_UNKNOWN
        errors = fields.get("recentErrors")
        holders = fields.get("holders")
        return {
            "online": health in (HEALTH_OK, HEALTH_DEGRADED),
            "port": _int_or_none(fields.get("port")),
            "sessions": _int_or_none(fields.get("sessions")),
            "tokensPerSecond": _num_or_none(
                fields.get("tokensPerSecond", fields.get("tokens_per_sec"))
            ),
            "memoryAvailableBytes": _int_or_none(
                fields.get("memoryAvailableBytes", fields.get("mem_available_bytes"))
            ),
            "freePages": _int_or_none(fields.get("freePages", fields.get("kv_pages_free"))),
            "totalPages": _int_or_none(fields.get("totalPages", fields.get("kv_pages_total"))),
            "queueDepth": _int_or_none(fields.get("queueDepth", fields.get("queue"))),
            "recentErrors": [str(e) for e in errors] if isinstance(errors, list) else [],
            "health": health,
            "holders": [str(h) for h in holders] if isinstance(holders, list) else [],
        }

    @classmethod
    def _log(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        fields = cls._fields(envelope)
        raw = _first_present(fields, "items", "events", "lines", default=[])
        lines: list[dict[str, Any]] = []
        if isinstance(raw, list):
            for idx, item in enumerate(raw):
                if isinstance(item, Mapping):
                    lines.append(
                        {
                            "sequence": int(item.get("sequence", idx)),
                            "time": str(item.get("time") or ""),
                            "text": str(item.get("text") or item.get("line") or ""),
                        }
                    )
                else:
                    lines.append({"sequence": idx, "time": "", "text": str(item)})
        return cls.paginate(lines, ctx.page_size, ctx.page_token)

    @classmethod
    def _nodes(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        fields = cls._fields(envelope)
        raw = fields.get("nodes") or fields.get("items") or []
        items: list[dict[str, Any]] = []
        if isinstance(raw, list):
            for item in raw:
                if isinstance(item, Mapping):
                    st = str(item.get("state") or STATE_UNKNOWN)
                    role = str(item.get("role") or ROLE_MEMBER)
                    src = item.get("hasSource")
                    items.append(
                        {
                            "id": str(item.get("id") or ""),
                            "name": str(item.get("name") or item.get("id") or ""),
                            "state": st if st in NODE_STATES else STATE_UNKNOWN,
                            "role": ROLE_PRIMARY if role == ROLE_PRIMARY else ROLE_MEMBER,
                            "hasSource": src if isinstance(src, bool) else None,
                        }
                    )
        return cls.paginate(items, ctx.page_size, ctx.page_token)

    @staticmethod
    def _limits_obj(raw: object) -> dict[str, int | None]:
        mapping = raw if isinstance(raw, Mapping) else {}
        return {
            "sessions": _int_or_none(mapping.get("sessions")),
            "tokensPerDay": _int_or_none(mapping.get("tokensPerDay")),
        }

    @classmethod
    def _project_account(cls, user: Mapping[str, Any]) -> dict[str, Any]:
        username = str(user.get("username") or "")
        group = user.get("group")
        groups = (
            [str(g) for g in user["groups"]]
            if isinstance(user.get("groups"), list)
            else ([str(group)] if isinstance(group, str) and group else [])
        )
        sessions = [
            _entry(str(s.get("id") or idx), s)
            for idx, s in enumerate(user.get("sessions") or [])
            if isinstance(s, Mapping)
        ]
        devices = [
            _entry(str(d), {"device": str(d)})
            if not isinstance(d, Mapping)
            else _entry(str(d.get("id") or idx), d)
            for idx, d in enumerate(user.get("devices") or [])
        ]
        channels = [
            _entry(str(c.get("id") or c.get("channel") or idx), c)
            if isinstance(c, Mapping)
            else _entry(str(c), {"channel": str(c)})
            for idx, c in enumerate(user.get("channels") or [])
        ]
        raw_limits = user.get("limits")
        limit_attrs = _dict_attrs(raw_limits) if isinstance(raw_limits, Mapping) else []
        return {
            "id": str(user.get("id") or username),
            "username": username,
            "role": str(user.get("role") or "user"),
            "enabled": not bool(user.get("disabled", False)),
            "groups": groups,
            "sessions": sessions,
            "devices": devices,
            "limits": limit_attrs,
            "createdAt": str(user.get("createdAt") or user.get("created") or ""),
            "lastUse": _str_or_none(user.get("lastUse")),
            "effectiveLimits": cls._limits_obj(user.get("effectiveLimits")),
            "channels": channels,
        }

    @classmethod
    def _accounts(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        fields = cls._fields(envelope)
        users = fields.get("users") or fields.get("items") or []
        items = [cls._project_account(u) for u in users if isinstance(u, Mapping)]
        return cls.paginate(items, ctx.page_size, ctx.page_token)

    @classmethod
    def _removed_accounts(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        fields = cls._fields(envelope)
        raw = fields.get("removed") or fields.get("items") or []
        items: list[dict[str, Any]] = []
        if isinstance(raw, list):
            for row in raw:
                if isinstance(row, Mapping):
                    name = str(row.get("name") or row.get("username") or "")
                    items.append(
                        {
                            "id": str(row.get("id") or name),
                            "name": name,
                            "removedAt": str(row.get("removedAt") or row.get("removed") or ""),
                            "keptUntil": str(row.get("keptUntil") or ""),
                            "hasChat": bool(row.get("hasChat", False)),
                        }
                    )
        return cls.paginate(items, ctx.page_size, ctx.page_token)

    @classmethod
    def _limits(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        del ctx
        fields = cls._fields(envelope)
        target = fields.get("fleetLimits") or fields.get("fleet") or fields
        return cls._limits_obj(target)

    @classmethod
    def _invites(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        fields = cls._fields(envelope)
        raw = fields.get("invites") or fields.get("items") or []
        items: list[dict[str, Any]] = []
        if isinstance(raw, list):
            for row in raw:
                if isinstance(row, Mapping):
                    items.append(
                        {
                            "id": str(row.get("id") or row.get("invite") or ""),
                            "role": str(row.get("role") or "user"),
                            "group": _str_or_none(row.get("group")),
                            "note": _str_or_none(row.get("note")),
                            "issuedBy": str(row.get("issuedBy") or row.get("createdBy") or ""),
                            "expiresAt": str(row.get("expiresAt") or row.get("expires") or ""),
                        }
                    )
        return cls.paginate(items, ctx.page_size, ctx.page_token)

    @classmethod
    def _groups(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        fields = cls._fields(envelope)
        raw = fields.get("groups") or fields.get("items") or []
        items: list[dict[str, Any]] = []
        if isinstance(raw, list):
            for row in raw:
                if isinstance(row, Mapping):
                    members = row.get("members")
                    items.append(
                        {
                            "name": str(row.get("name") or row.get("group") or ""),
                            "members": (
                                [str(m) for m in members] if isinstance(members, list) else []
                            ),
                            "limits": cls._limits_obj(row.get("limits") or row),
                        }
                    )
        return cls.paginate(items, ctx.page_size, ctx.page_token)

    @classmethod
    def _keys(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        fields = cls._fields(envelope)
        raw = fields.get("keys") or fields.get("regularKeys") or fields.get("items") or []
        items: list[dict[str, Any]] = []
        if isinstance(raw, list):
            for row in raw:
                if isinstance(row, Mapping):
                    actions = row.get("actions")
                    status = str(row.get("status") or "")
                    revocable = bool(row.get("revocable", status != KEY_REVOKED))
                    scope = _str_or_none(row.get("scope"))
                    items.append(
                        {
                            "id": str(row.get("id") or row.get("keyRef") or row.get("name") or ""),
                            "name": str(row.get("name") or ""),
                            "owner": str(row.get("owner") or row.get("username") or ""),
                            "kind": str(row.get("kind") or "regular"),
                            "actions": (
                                [str(a) for a in actions] if isinstance(actions, list) else []
                            ),
                            "lastUse": _str_or_none(row.get("lastUse") or row.get("last_use")),
                            "expiresAt": _str_or_none(row.get("expiresAt") or row.get("expires")),
                            "revocable": revocable,
                            "scope": scope,
                        }
                    )
        return cls.paginate(items, ctx.page_size, ctx.page_token)

    @classmethod
    def _certificates(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        fields = cls._fields(envelope)
        raw = fields.get("certificates") or fields.get("items") or []
        items: list[dict[str, Any]] = []
        if isinstance(raw, list):
            for row in raw:
                if isinstance(row, Mapping):
                    sans = row.get("subjectAltNames") or row.get("sans")
                    items.append(
                        {
                            "service": str(row.get("service") or ""),
                            "state": str(row.get("state") or row.get("status") or STATE_UNKNOWN),
                            "fingerprint": _str_or_none(row.get("fingerprint")),
                            "expiresAt": _str_or_none(row.get("expiresAt") or row.get("notAfter")),
                            "subjectAltNames": (
                                [str(s) for s in sans] if isinstance(sans, list) else []
                            ),
                            "evidence": str(row.get("evidence") or row.get("source") or ""),
                        }
                    )
        return cls.paginate(items, ctx.page_size, ctx.page_token)

    @staticmethod
    def _project_backup(row: Mapping[str, Any]) -> dict[str, Any]:
        raw_ok = row.get("ok")
        explicit_state = _str_or_none(row.get("state") or row.get("status"))
        if explicit_state is not None:
            state = explicit_state
        elif raw_ok is False:
            state = STATE_FAILED
        else:
            state = HEALTH_OK
        raw_verified = row.get("verified")
        if raw_ok is False or state == STATE_FAILED:
            verified = False
        elif isinstance(raw_verified, bool):
            verified = raw_verified
        else:
            verified = False
        raw_needs = row.get("needsPassphrase")
        needs_passphrase = raw_needs if isinstance(raw_needs, bool) else (not verified)
        return {
            "id": str(row.get("id") or row.get("file") or row.get("name") or ""),
            "createdAt": str(row.get("createdAt") or row.get("at") or ""),
            "state": state,
            "verified": verified,
            "needsPassphrase": needs_passphrase,
        }

    @classmethod
    def _backup_status(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        del ctx
        fields = cls._fields(envelope)
        raw_sched = fields.get("schedule")
        sched: Mapping[str, Any] = raw_sched if isinstance(raw_sched, Mapping) else {}
        raw_archives = _first_present(fields, "backups", "archives", default=[])
        archives = [
            cls._project_backup(b)
            for b in (raw_archives if isinstance(raw_archives, list) else [])
            if isinstance(b, Mapping)
        ]
        raw_last = fields.get("last")
        last_backup: dict[str, Any] | None = None
        if isinstance(raw_last, Mapping):
            last_backup = cls._project_backup(raw_last)
            if (
                raw_last.get("ok") is not False
                and FIELD_VERIFIED not in raw_last
                and last_backup["id"]
            ):
                matched = next((a for a in archives if a["id"] == last_backup["id"]), None)
                if matched is not None:
                    last_backup["verified"] = matched["verified"]
                    last_backup["needsPassphrase"] = matched["needsPassphrase"]
        last_outcome = (
            {
                "summary": str(raw_last.get("message") or envelope.get("summary") or ""),
                "changed": bool(raw_last.get("ok", True)),
            }
            if isinstance(raw_last, Mapping)
            else None
        )
        return {
            "destination": _str_or_none(fields.get("destination")),
            "every": _str_or_none(fields.get("every") or sched.get("every")),
            "at": _str_or_none(fields.get("at") or sched.get("at")),
            "last": last_backup,
            "nextRun": _str_or_none(fields.get("nextRun") or fields.get("next")),
            "archives": archives,
            "fingerprint": _str_or_none(fields.get("fingerprint")),
            "timezone": str(fields.get("timezone") or TIMEZONE_UTC),
            "lastOutcome": last_outcome,
        }

    @classmethod
    def _backups(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        fields = cls._fields(envelope)
        archives = [
            cls._project_backup(b)
            for b in (fields.get("backups") or fields.get("archives") or fields.get("items") or [])
            if isinstance(b, Mapping)
        ]
        return cls.paginate(archives, ctx.page_size, ctx.page_token)

    @classmethod
    def _choices(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        fields = cls._fields(envelope)
        raw = fields.get("items") or fields.get("choices") or []
        items: list[dict[str, Any]] = []
        if isinstance(raw, list):
            for entry in raw:
                if isinstance(entry, Mapping):
                    cid = str(entry.get("id") or entry.get("value") or entry.get("path") or "")
                    items.append({"id": cid, "label": str(entry.get("label") or cid)})
                else:
                    items.append({"id": str(entry), "label": str(entry)})
        return cls.paginate(items, ctx.page_size, ctx.page_token)

    @staticmethod
    def _manual_obj(raw: Mapping[str, Any], fallback_reason: str = "") -> dict[str, Any]:
        return {
            "reason": str(raw.get("reason") or fallback_reason),
            "command": str(raw.get("command") or ""),
            "requiresLocalOperator": bool(raw.get("requiresLocalOperator", True)),
        }

    @classmethod
    def _manual_step(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        del ctx
        return cls._manual_obj(cls._fields(envelope), str(envelope.get("summary") or ""))

    @classmethod
    def _helper_obj(cls, raw: Mapping[str, Any]) -> dict[str, Any]:
        verbs = raw.get("verbs")
        cmd = _str_or_none(raw.get("command"))
        manual = (
            cls._manual_obj(raw["manualStep"])
            if isinstance(raw.get("manualStep"), Mapping)
            else (cls._manual_obj({"command": cmd}, "Manual root command") if cmd else None)
        )
        working_raw = raw[FIELD_WORKS] if FIELD_WORKS in raw else raw.get("working", False)
        return {
            "installed": bool(raw.get("installed", False)),
            "working": bool(working_raw),
            "verbs": [str(v) for v in verbs] if isinstance(verbs, list) else [],
            "manualStep": manual,
        }

    @classmethod
    def _root_helper(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        del ctx
        return cls._helper_obj(cls._fields(envelope))

    @classmethod
    def _peer_info(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        del ctx
        fields = cls._fields(envelope)
        return {key: fields.get(key) for key in PEER_INFO_FIELDS}

    @classmethod
    def _peer_night_status(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        del ctx
        fields = cls._fields(envelope)
        return {key: fields.get(key) for key in ("status", "result", "attempts")}

    @classmethod
    def _peer_jobs(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        raw = cls._fields(envelope).get("items") or []
        items = [
            {key: row.get(key) for key in PEER_JOB_FIELDS}
            for row in raw
            if isinstance(row, Mapping)
        ]
        return cls.paginate(items, ctx.page_size, ctx.page_token)

    @classmethod
    def _host_check(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        del ctx
        fields = cls._fields(envelope)
        checks = fields.get("checks") or fields.get("items") or []
        findings: list[dict[str, Any]] = []
        if isinstance(checks, list):
            for idx, chk in enumerate(checks):
                if isinstance(chk, Mapping):
                    cmd = _str_or_none(chk.get("command"))
                    mstep = (
                        cls._manual_obj(chk["manualStep"])
                        if isinstance(chk.get("manualStep"), Mapping)
                        else (cls._manual_obj({"command": cmd}, "Manual step") if cmd else None)
                    )
                    findings.append(
                        {
                            "id": str(chk.get("id") or chk.get("name") or f"check-{idx}"),
                            "state": str(chk.get("state") or chk.get("status") or STATE_UNKNOWN),
                            "message": str(chk.get("message") or chk.get("summary") or ""),
                            "remedyAction": _str_or_none(
                                chk.get("remedyAction") or chk.get("fixAction")
                            ),
                            "manualStep": mstep,
                        }
                    )
        helper_raw = fields.get("rootHelper") or fields.get("helper") or {}
        helper = cls._helper_obj(helper_raw if isinstance(helper_raw, Mapping) else {})
        return {"items": findings, "helper": helper}

    @classmethod
    def _forge(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        del ctx
        fields = cls._fields(envelope)
        raw_mirror = fields.get("githubMirror") or fields.get("mirror")
        mirror = _entry("mirror", raw_mirror) if isinstance(raw_mirror, Mapping) else None
        raw_backup = fields.get("backup") or fields.get("lastBackup")
        last_backup = (
            cls._project_backup(raw_backup)
            if isinstance(raw_backup, Mapping) and raw_backup.get("last")
            else None
        )
        repos = [
            _entry(str(r.get("name") or r.get("id") or idx), r)
            for idx, r in enumerate(fields.get("repositories") or fields.get("repos") or [])
            if isinstance(r, Mapping)
        ]
        return {
            "role": str(fields.get("role") or "none"),
            "enabled": bool(fields.get("enabled", False)),
            "running": bool(fields.get("running", False)),
            "mirror": mirror,
            "lastBackup": last_backup,
            "repos": repos,
            "adminLink": _str_or_none(fields.get("adminLink") or fields.get("adminUrl")),
            "linkUnavailableReason": _str_or_none(
                fields.get("linkUnavailableReason") or fields.get("linkRefused")
            ),
        }

    @classmethod
    def _storage(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        del ctx
        fields = cls._fields(envelope)
        usage = fields.get("usage")
        attrs = _dict_attrs(usage) if isinstance(usage, Mapping) else []
        raw_items = fields.get("items")
        if not attrs and isinstance(raw_items, list):
            for item in raw_items:
                if isinstance(item, Mapping) and ATTR_KEY_FIELD in item:
                    attrs.append(_attr(str(item[ATTR_KEY_FIELD]), item.get("value")))
        budget_gb = _num_or_none(fields.get("budgetGb"))
        budget_bytes = _int_or_none(fields.get("budgetBytes"))
        if budget_bytes is None and budget_gb is not None:
            budget_bytes = int(float(budget_gb) * 1_000_000_000)
        return {
            "items": attrs,
            "budgetBytes": budget_bytes,
            "usedBytes": _int_or_none(fields.get("usedBytes")),
        }

    @staticmethod
    def _sidecar_obj(raw: Mapping[str, Any], default_id: str = "") -> dict[str, Any]:
        settings = raw.get("settings")
        if isinstance(settings, Mapping):
            attrs = _dict_attrs(settings)
        elif isinstance(settings, list):
            attrs = [
                _attr(str(s.get("key") or ""), s.get("value"))
                for s in settings
                if isinstance(s, Mapping)
            ]
        else:
            attrs = []
        enabled = raw.get("enabled")
        return {
            "id": str(raw.get("id") or default_id),
            "state": str(raw.get("state") or STATE_UNKNOWN),
            "enabled": enabled if isinstance(enabled, bool) else None,
            "memoryBytes": _int_or_none(raw.get("memoryBytes")),
            "settings": attrs,
        }

    @classmethod
    def _sidecar(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        default_id = ctx.action.split(".", maxsplit=1)[0] if ctx.action else ""
        return cls._sidecar_obj(cls._fields(envelope), default_id)

    @classmethod
    def _airgap(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        del ctx
        fields = cls._fields(envelope)
        raw_audit = fields.get("lastAudit")
        last_audit = _entry("lastAudit", raw_audit) if isinstance(raw_audit, Mapping) else None
        sidecars = [
            cls._sidecar_obj(item)
            for item in (fields.get("items") or [])
            if isinstance(item, Mapping)
        ]
        return {
            "level": str(fields.get("level") or "off"),
            "configured": str(fields.get("configured") or fields.get("level") or "off"),
            "tier": str(fields.get("tier") or "user"),
            "overrideTier": _str_or_none(fields.get("overrideTier") or fields.get("override")),
            # A node of an older release said `writable`.
            "writable": fields.get("configWritable", fields.get("writable")) is True,
            "lastAudit": last_audit,
            "items": sidecars,
        }

    @classmethod
    def _card(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        fields = cls._fields(envelope)
        nid = str(fields.get("nodeId") or ctx.node_id)
        up = bool(fields.get("up", True))
        has_src = fields.get("hasSource")
        node_obj = {
            "id": nid,
            "name": ctx.node_name or nid,
            "state": STATE_ONLINE if up else STATE_OFFLINE,
            "role": ROLE_PRIMARY if ctx.role == ROLE_PRIMARY else ROLE_MEMBER,
            "hasSource": has_src if isinstance(has_src, bool) else None,
        }
        mem = fields.get("memory")
        disk = fields.get("disk")
        bridges = fields.get("bridges")
        gpu = fields.get("gpu")
        metric_attrs: list[dict[str, Any]] = []
        for k in ("sessions", "temperatureC", "watts"):
            if fields.get(k) is not None:
                metric_attrs.append(_attr(k, fields[k]))
        raw_lb = fields.get("lastBackup")
        last_backup = (
            cls._project_backup(raw_lb)
            if isinstance(raw_lb, Mapping) and (raw_lb.get("id") or raw_lb.get("file"))
            else None
        )
        problems = [
            _entry(str(p.get("kind") or p.get("id") or idx), p)
            for idx, p in enumerate(fields.get("problems") or [])
            if isinstance(p, Mapping)
        ]
        tags = fields.get("tags")
        return {
            "node": node_obj,
            "model": _str_or_none(fields.get("model")),
            "health": HEALTH_OK if (up and not problems) else HEALTH_DEGRADED,
            "version": str(fields.get("version") or ""),
            "memory": _dict_attrs(mem) if isinstance(mem, Mapping) else [],
            "metrics": metric_attrs,
            "disk": _dict_attrs(disk) if isinstance(disk, Mapping) else [],
            "bridges": _dict_attrs(bridges) if isinstance(bridges, Mapping) else [],
            "lastBackup": last_backup,
            "tags": [str(t) for t in tags] if isinstance(tags, list) else [],
            "problems": problems,
            "paired": bool(fields.get("paired", True)),
            "airgapped": bool(fields.get("airgapped", False)),
            "platform": str(fields.get("platform") or "linux"),
            "gpu": _dict_attrs(gpu) if isinstance(gpu, Mapping) else [],
            "certDaysLeft": _int_or_none(fields.get("certDaysLeft")),
        }

    @staticmethod
    def _metric_point(pt: Mapping[str, Any]) -> dict[str, Any]:
        at = str(pt.get("at") or pt.get("t") or pt.get("day") or "")
        meas = pt.get("measurements")
        if isinstance(meas, list):
            attrs = [
                _attr(str(m.get("key") or ""), m.get("value"))
                for m in meas
                if isinstance(m, Mapping)
            ]
        else:
            rest = {str(k): v for k, v in pt.items() if k not in ("at", "t", "day", "measurements")}
            attrs = _dict_attrs(rest)
        return {"at": at, "measurements": attrs}

    @classmethod
    def _metric_samples(cls, raw: object) -> list[dict[str, Any]]:
        if isinstance(raw, list):
            return [cls._metric_point(pt) for pt in raw if isinstance(pt, Mapping)]
        if not isinstance(raw, Mapping):
            return []
        samples: list[dict[str, Any]] = []
        for kind, series in raw.items():
            if not isinstance(series, list):
                continue
            samples.extend(
                {
                    "at": str(pt.get("at") or pt.get("t") or ""),
                    "measurements": [_attr(str(kind), pt.get("v"))],
                }
                for pt in series
                if isinstance(pt, Mapping)
            )
        return samples

    @classmethod
    def _metrics(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        fields = cls._fields(envelope)
        samples = cls._metric_samples(fields.get("series") or fields.get("items") or [])
        return cls.paginate(samples, ctx.page_size, ctx.page_token)

    @classmethod
    def _alerts(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        fields = cls._fields(envelope)
        raw = fields.get("alerts") or fields.get("items") or []
        items: list[dict[str, Any]] = []
        if isinstance(raw, list):
            for idx, row in enumerate(raw):
                if isinstance(row, Mapping):
                    items.append(
                        {
                            "id": str(row.get("id") or f"alert-{idx}"),
                            "kind": str(row.get("kind") or ""),
                            "node": str(row.get("node") or ctx.node_id),
                            "message": str(row.get("message") or ""),
                            "detail": str(row.get("detail") or ""),
                            "fixAction": _str_or_none(row.get("fixAction")),
                        }
                    )
        return cls.paginate(items, ctx.page_size, ctx.page_token)

    @classmethod
    def _audit_events(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        fields = cls._fields(envelope)
        raw = fields.get("events") or fields.get("items") or fields.get("lines") or []
        items: list[dict[str, Any]] = []
        if isinstance(raw, list):
            for idx, row in enumerate(raw):
                if isinstance(row, Mapping):
                    when = str(row.get("when") or row.get("ts") or "")
                    items.append(
                        {
                            "id": str(row.get("id") or f"audit-{idx}"),
                            "when": when,
                            "who": str(row.get("who") or row.get("username") or ""),
                            "action": str(row.get("action") or ""),
                            "node": str(row.get("node") or ctx.node_id),
                            "result": str(row.get("result") or ""),
                            "via": str(row.get("via") or row.get("origin") or ""),
                        }
                    )
        return cls.paginate(items, ctx.page_size, ctx.page_token)

    @classmethod
    def _switches(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        fields = cls._fields(envelope)
        raw = fields.get("switches") or fields.get("items") or []
        items: list[dict[str, Any]] = []
        if isinstance(raw, list):
            for row in raw:
                if isinstance(row, Mapping):
                    items.append(
                        {
                            "name": str(row.get("name") or ""),
                            "on": bool(row.get("on", False)),
                            "effect": str(row.get("effect") or ""),
                            "rollback": str(row.get("rollback") or ""),
                        }
                    )
        return cls.paginate(items, ctx.page_size, ctx.page_token)

    @classmethod
    def _energy(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        del ctx
        fields = cls._fields(envelope)
        raw_qh = fields.get("quiet_hours")
        qh: Mapping[str, Any] = raw_qh if isinstance(raw_qh, Mapping) else {}
        return {
            "samples": cls._metric_samples(fields.get("series") or fields.get("samples") or []),
            "dailyWh": cls._metric_samples(
                fields.get("energy_per_day") or fields.get("dailyWh") or []
            ),
            "quietFrom": _str_or_none(fields.get("quietFrom") or qh.get("from")),
            "quietTo": _str_or_none(fields.get("quietTo") or qh.get("to")),
        }

    @classmethod
    def _capabilities(cls, envelope: Mapping[str, Any], ctx: AdaptContext) -> dict[str, Any]:
        fields = cls._fields(envelope)
        caps = AdminAvailability.to_capabilities(fields)
        paged = cls.paginate(caps["items"], ctx.page_size, ctx.page_token)
        return {
            "items": paged["items"],
            "nextPageToken": paged["nextPageToken"],
            "limits": caps["limits"],
        }


AdminAdapterError = AdminResultAdapters.Error
AdaptContext = AdminResultAdapters.Context
