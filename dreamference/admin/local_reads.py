"""Target-local read and resource-family adapters for `ragon-admin admin-exec`.

Completes the local runner handlers for Admin REST v1 resource families and reads that previously
lacked structured local adapters (`audit.search`, `audit.export`, `logs`, `node.user.usage`,
`node.list`, `model.list`, `storage.usage`, `storage.clean`, `alerts.list`, `placement.show`) plus
live picker choice resolution (`op: "choices"`).
"""

from __future__ import annotations

import contextlib
import json
import os
import re
import shutil
import sqlite3
import subprocess
from collections.abc import Callable, Iterable, Mapping
from datetime import date
from pathlib import Path
from typing import Any, Final

from dreamference.admin.accounts import AdminAccounts
from dreamference.admin.backups import AdminBackups
from dreamference.admin.unread_list_error import UnreadListError
from dreamference.audit.admin_audit import AdminAudit, AdminAuditError
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.config.labs_registry import SWITCHES
from dreamference.vllm_server.model_gate_settings import GateSettings

Handler = Callable[[Mapping[str, Any]], dict[str, Any]]

AUDIT_SEARCH: Final[str] = "audit.search"
AUDIT_EXPORT: Final[str] = "audit.export"
LOGS_ACTION: Final[str] = "logs"
NODE_USER_USAGE: Final[str] = "node.user.usage"
NODE_LIST: Final[str] = "node.list"
MODEL_LIST: Final[str] = "model.list"
# Below the home: Ragon's own models and the download cache.
MODEL_FOLDERS: Final[tuple[str, ...]] = (
    ".local/share/dreamference/models",
    ".cache/huggingface/hub",
)
STORAGE_USAGE: Final[str] = "storage.usage"
STORAGE_CLEAN: Final[str] = "storage.clean"
ALERTS_LIST: Final[str] = "alerts.list"
ALERTS_SET: Final[str] = "alerts.set"
PLACEMENT_SHOW: Final[str] = "placement.show"
PLACEMENT_SET: Final[str] = "placement.set"

SWE_BENCH_LISTS: Final[tuple[str, ...]] = (
    "swe-bench.runs",
    "swe-bench.lists",
    "swe-bench.files",
    "swe-bench.images",
)
ACCOUNT_LISTS: Final[tuple[str, ...]] = (
    "node.user.list",
    "node.user.removed",
    "node.user.invites",
    "node.user.devices",
    "node.user.sessions",
    "node.user.channels",
    "node.user.keys",
    "node.group.list",
)

WHICH_MCP: Final[str] = "mcp"
WHICH_SERVER: Final[str] = "server"
DEFAULT_LOG_LINES: Final[int] = 100
MAX_LOG_LINES: Final[int] = 5000
MAX_WALK_ENTRIES: Final[int] = 10_000

BY_USER: Final[str] = "user"
BY_GROUP: Final[str] = "group"
BY_DAY: Final[str] = "day"
UNGROUPED_LABEL: Final[str] = "(ungrouped)"

CLEAN_CACHES: Final[str] = "caches"
CLEAN_ROTATED_LOGS: Final[str] = "rotatedLogs"
CLEAN_UNUSED_IMAGES: Final[str] = "unusedImages"

VIA_PAGE: Final[str] = "page"
VIA_KEY: Final[str] = "key"
VIA_API_KEY: Final[str] = "apiKey"
VIA_PHONE: Final[str] = "phone"
ALLOWED_VIAS: Final[frozenset[str]] = frozenset({VIA_PAGE, VIA_KEY, VIA_PHONE, "cli"})
ALLOWED_RESULTS: Final[frozenset[str]] = frozenset({"ok", "failed", "refused", "cancelled"})

ALERT_FIELD_TO_KIND: Final[dict[str, str]] = {
    "nodeDown": "node-down",
    "diskFull": "disk-full",
    "memoryPressure": "memory-pressure",
    "backupFailed": "backup-failed",
    "updateFailed": "update-failed",
}
PROBLEM_FIX_ACTIONS: Final[dict[str, str]] = {
    "disk-full": STORAGE_CLEAN,
    "backup-failed": "backup.now",
    "update-failed": "update.run",
}
# Two readings of one Mac disk closer than this are one: the page shows 0.1 GB.
MAC_SAME_READING_BYTES: Final[int] = 100_000_000
MACOS_PLATFORM: Final[str] = "darwin"
ROTATED_LOG_RE: Final[re.Pattern[str]] = re.compile(r".*\.log(?:\.\d+|\.gz)$")
MCP_SCAN_LIMIT: Final[int] = 8000
MCP_SERVER_MARKER: Final[str] = "server_name="
MCP_LIFECYCLE_MARKERS: Final[tuple[str, ...]] = (
    "Service initialized as client",
    "task cancelled",
    "serve finished",
    "error",
)
MCP_SERVER_NAME_RE: Final[re.Pattern[str]] = re.compile(r"^([A-Za-z0-9_.-]{1,64})")
CREDENTIAL_REDACT_RE: Final[re.Pattern[str]] = re.compile(
    r"(?i)\b(?:authorization\s*:\s*\S+(?:\s+\S+)?|bearer\s+[A-Za-z0-9._~+/=-]+|sk-[A-Za-z0-9_-]{8,}|ragon_[A-Za-z0-9_-]{8,})"
)

PLACEMENT_RUNTIME_FILE: Final[str] = "placement.json"
ADVERTISE_FILE: Final[str] = "node-advertise.json"
AUTH_PRIMARY: Final[str] = "primary"
ROLE_PRIMARY: Final[str] = "primary"
ROLE_MEMBER: Final[str] = "member"
STATE_ONLINE: Final[str] = "online"
STATE_UNKNOWN: Final[str] = "unknown"
LOGS_TABLE: Final[str] = "logs"
LIST_LABS_SWITCHES: Final[str] = "labs.switches"
LIST_CERT: Final[str] = "cert.list"


def _state_dir() -> Path:
    return Path.home() / ".local" / "state" / "dreamference"


def _config_dir() -> Path:
    return Path.home() / ".config" / "dreamference"


def _rows(
    read: Callable[[Mapping[str, Any]], Mapping[str, Any]], key: str, *names: str
) -> Callable[[], Iterable[object]]:
    """The first filled one of the named fields, for each row of a read's answer."""

    def values() -> Iterable[object]:
        answer = read({})
        if answer.get("ok") is False:
            raise UnreadListError(str(answer.get("summary") or "The list was not read."))
        found = (answer.get("fields") or {}).get(key) or []
        named = (
            next((row[name] for name in names if row.get(name)), None)
            for row in found
            if isinstance(row, Mapping)
        )
        return [value for value in named if value is not None]

    return values


def _codex_home() -> Path:
    raw = os.environ.get("CODEX_HOME")
    return Path(raw) if raw else (Path.home() / ".ragon")


def _read_json_dict(path: Path) -> dict[str, Any]:
    if not path.is_file():
        return {}
    try:
        parsed = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}
    return parsed if isinstance(parsed, dict) else {}


def _stat_entry(entry: os.DirEntry[str], stack: list[Path]) -> int:
    with contextlib.suppress(OSError):
        if entry.is_symlink():
            return 0
        if entry.is_dir(follow_symlinks=False):
            stack.append(Path(entry.path))
            return 0
        if entry.is_file(follow_symlinks=False):
            return entry.stat(follow_symlinks=False).st_size
    return 0


def _bounded_dir_bytes(folder: Path) -> int:
    if not folder.is_dir():
        return 0
    total = 0
    seen = 0
    stack = [folder]
    while stack and seen < MAX_WALK_ENTRIES:
        current = stack.pop()
        try:
            entries = list(os.scandir(current))
        except OSError:
            continue
        for entry in entries:
            seen += 1
            if seen > MAX_WALK_ENTRIES:
                break
            total += _stat_entry(entry, stack)
    return total


class AdminLocalReads:
    """Structured local handlers for Admin REST v1 reads and local resource state."""

    @classmethod
    def runner_handlers(cls) -> dict[str, Handler]:
        """Mapping of catalogue action IDs to local handler functions."""
        return {
            AUDIT_SEARCH: cls.audit_search,
            AUDIT_EXPORT: cls.audit_export,
            LOGS_ACTION: cls.logs_read,
            NODE_USER_USAGE: cls.node_user_usage,
            NODE_LIST: cls.node_list,
            MODEL_LIST: cls.model_list,
            STORAGE_USAGE: cls.storage_usage,
            STORAGE_CLEAN: cls.storage_clean,
            ALERTS_LIST: cls.alerts_list,
            PLACEMENT_SHOW: cls.placement_show,
        }

    @staticmethod
    def _refused(message: str, code: str = "inputs") -> dict[str, Any]:
        from dreamference.admin.runner import AdminRunner

        return AdminRunner._refused(message, refused=code)

    @staticmethod
    def known_node_ids() -> list[str]:
        """Local node ID plus any paired member node IDs known on disk."""
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.node.node_pairing import NodePairing

        seen: list[str] = []
        local_id = NodeIdentity.read()
        if local_id:
            seen.append(local_id)
        with contextlib.suppress(OSError, ValueError):
            for rec in NodePairing.paired():
                nid = rec.get("node")
                if isinstance(nid, str) and nid and nid not in seen:
                    seen.append(nid)
        return seen

    @staticmethod
    def _node_services_choices() -> list[str]:
        from dreamference.admin.update_power_actions import AdminUpdatePowerActions

        return AdminUpdatePowerActions.node_services()

    @staticmethod
    def _project_audit_row(raw: Mapping[str, Any], index: int) -> dict[str, Any]:
        raw_res = str(raw.get("result") or "ok").split(":", maxsplit=1)[0].strip()
        result = raw_res if raw_res in ALLOWED_RESULTS else "failed"
        raw_via = str(raw.get("via") or raw.get("origin") or VIA_PAGE).strip()
        via = (
            VIA_KEY
            if raw_via == VIA_API_KEY
            else (raw_via if raw_via in ALLOWED_VIAS else VIA_PAGE)
        )
        key_name = raw.get("key")
        who = (
            str(key_name)
            if via == VIA_KEY and isinstance(key_name, str) and key_name
            else str(raw.get("user") or raw.get("userId") or "")
        )
        act = str(raw.get("action") or "")
        return {
            "id": str(raw.get("id") or f"audit-{index}"),
            "when": str(raw.get("time") or raw.get("when") or ""),
            "who": who,
            "action": act,
            "what": act,
            "node": str(raw.get("node") or ""),
            "result": result,
            "via": via,
        }

    @staticmethod
    def _public_audit_row(item: Mapping[str, Any]) -> dict[str, str]:
        return {
            "when": str(item["when"]),
            "what": str(item["what"]),
            "who": str(item["who"]),
            "node": str(item["node"]),
            "result": str(item["result"]),
            "via": str(item["via"]),
        }

    @classmethod
    def audit_search(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`audit.search`: queries this node's scrubbed Admin audit log (including key name)."""
        who_filter = inputs.get("who")
        try:
            rows = AdminAudit().search(
                who=None,
                action=inputs.get("action"),
                node=inputs.get("node"),
                start=inputs.get("from"),
                end=inputs.get("to"),
                result=str(inputs.get("result") or "any"),
            )
        except AdminAuditError as error:
            return cls._refused(str(error))
        if isinstance(who_filter, str) and who_filter:
            rows = [r for r in rows if who_filter in (r.get("user"), r.get("userId"), r.get("key"))]
        items = [cls._project_audit_row(row, idx) for idx, row in enumerate(rows)]
        public_rows = [cls._public_audit_row(item) for item in items]
        return {
            "summary": f"{len(items)} audit line(s)",
            "fields": {"rows": public_rows, "items": items, "events": items, "lines": items},
        }

    @classmethod
    def audit_export(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`audit.export`: exports bounded scrubbed NDJSON lines for a date range."""
        try:
            rows = AdminAudit().search(start=inputs.get("from"), end=inputs.get("to"))
        except AdminAuditError as error:
            return cls._refused(str(error))
        items = [cls._project_audit_row(row, idx) for idx, row in enumerate(rows)]
        public_rows = [cls._public_audit_row(item) for item in items]
        export_rows = [
            {
                "when": item["when"],
                "who": item["who"],
                "what": item["what"],
                "action": item["action"],
                "node": item["node"],
                "result": item["result"],
                "via": item["via"],
            }
            for item in items
        ]
        ndjson = (
            "".join(
                json.dumps(row, ensure_ascii=False, separators=(",", ":")) + "\n"
                for row in export_rows
            )
            if export_rows
            else ""
        )
        return {
            "summary": f"{len(items)} audit line(s)",
            "fields": {"rows": public_rows, "items": items, "lines": items, "ndjson": ndjson},
        }

    @staticmethod
    def _scrub_log_text(text: str, secrets: list[str]) -> str:
        from dreamference.admin.runner import AdminRunner

        scrubbed = AdminRunner._scrub(text, secrets)
        return CREDENTIAL_REDACT_RE.sub("<redacted>", scrubbed)

    @classmethod
    def _read_mcp_log_lines(cls, limit: int, secrets: list[str]) -> list[dict[str, Any]]:
        db_path = _codex_home() / "logs_2.sqlite"
        if not db_path.is_file():
            return []
        try:
            uri = f"{db_path.resolve().as_uri()}?mode=ro"
            with sqlite3.connect(uri, uri=True, timeout=2.0) as conn:
                tables = {
                    str(r[0])
                    for r in conn.execute(
                        "SELECT name FROM sqlite_master WHERE type='table'"
                    ).fetchall()
                }
                if LOGS_TABLE not in tables:
                    return []
                rows = conn.execute(
                    f"SELECT * FROM {LOGS_TABLE} ORDER BY rowid DESC LIMIT ?",
                    (MCP_SCAN_LIMIT,),
                ).fetchall()
        except sqlite3.Error:
            return []
        lifecycle: list[tuple[str, str]] = []
        for row in rows:
            joined = " ".join(str(col) for col in row if col is not None)
            pos = joined.find(MCP_SERVER_MARKER)
            if pos < 0:
                continue
            marker = next((m for m in MCP_LIFECYCLE_MARKERS if m in joined), None)
            if marker is None:
                continue
            tail = joined[pos + len(MCP_SERVER_MARKER) :].split("}", maxsplit=1)[0]
            match = MCP_SERVER_NAME_RE.match(tail)
            if match is None:
                continue
            entry = (match.group(1), marker)
            if entry not in lifecycle:
                lifecycle.append(entry)
                if len(lifecycle) >= limit:
                    break
        return [
            {
                "sequence": idx,
                "time": "",
                "text": cls._scrub_log_text(f"{name}: {marker}", secrets),
            }
            for idx, (name, marker) in enumerate(reversed(lifecycle))
        ]

    @classmethod
    def _read_server_log_lines(
        cls, port: int, limit: int, secrets: list[str]
    ) -> list[dict[str, Any]]:
        candidates = (
            _state_dir() / f"vllm-{port}.log",
            _state_dir() / f"server-{port}.log",
            _state_dir() / "logs" / f"vllm-{port}.log",
        )
        raw_lines: list[str] = []
        for candidate in candidates:
            if candidate.is_file() and not candidate.is_symlink():
                with contextlib.suppress(OSError):
                    text = candidate.read_text(encoding="utf-8", errors="replace")
                    raw_lines = text.splitlines()[-limit:]
                break
        if not raw_lines:
            with contextlib.suppress(OSError, subprocess.SubprocessError):
                proc = subprocess.run(
                    ["docker", "logs", "--tail", str(limit), f"dreamference-vllm-{port}"],
                    capture_output=True,
                    text=True,
                    check=False,
                    timeout=5,
                )
                combined = (proc.stdout or "") + (proc.stderr or "")
                raw_lines = combined.splitlines()[-limit:]
        return [
            {"sequence": idx, "time": "", "text": cls._scrub_log_text(line, secrets)}
            for idx, line in enumerate(raw_lines)
        ]

    @classmethod
    def logs_read(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`logs`: bounded read of local `server` or `mcp` log lines."""
        from dreamference.admin.runner import AdminRunner
        from dreamference.node.node_advertiser import NodeAdvertiser

        which = str(inputs.get("which") or WHICH_SERVER)
        raw_lines = inputs.get("lines")
        limit = (
            max(1, min(raw_lines, MAX_LOG_LINES))
            if isinstance(raw_lines, int) and not isinstance(raw_lines, bool)
            else DEFAULT_LOG_LINES
        )
        secrets = [*AdminRunner._read_sidecar_secrets(), *AdminRunner._read_forge_secrets()]
        if which == WHICH_MCP:
            items = cls._read_mcp_log_lines(limit, secrets)
        else:
            raw_port = inputs.get("port")
            port = (
                raw_port
                if isinstance(raw_port, int) and not isinstance(raw_port, bool)
                else NodeAdvertiser.model_port()
            )
            items = cls._read_server_log_lines(port, limit, secrets)
        return {
            "summary": f"{len(items)} log line(s)",
            "fields": {"which": which, "items": items},
        }

    @staticmethod
    def _read_group_membership(groups_path: Path) -> dict[str, str]:
        from dreamference.accounts.groups import AccountsGroups

        if not groups_path.is_file():
            return {}
        raw_groups = AccountsGroups(groups_path).list_groups()
        return {
            str(member): str(gname)
            for gname, gdata in raw_groups.items()
            for member in gdata.get("members", ())
        }

    @classmethod
    def _aggregate_usage(
        cls,
        accounts: AdminAccounts,
        start_day: str,
        end_day: str,
        by: str,
    ) -> list[dict[str, Any]]:
        from dreamference.accounts.accounts_store import AccountsStore

        membership = cls._read_group_membership(accounts.groups_path)
        store = AccountsStore(accounts.store_path)
        try:
            usage_rows = store.db.execute(
                "SELECT u.user_id, u.username, s.day, s.input_tokens, s.output_tokens"
                " FROM usage s JOIN users u ON u.user_id = s.user_id"
                " WHERE u.removed IS NULL AND s.day >= ? AND s.day <= ?",
                (start_day, end_day),
            ).fetchall()
            token_rows = store.db.execute(
                "SELECT u.username, t.machine FROM tokens t"
                " JOIN users u ON u.user_id = t.user_id"
                " WHERE u.removed IS NULL AND t.revoked IS NULL",
            ).fetchall()
            key_rows = store.db.execute(
                "SELECT u.username, COUNT(*) AS cnt FROM keys k"
                " JOIN users u ON u.user_id = k.user_id"
                " WHERE u.removed IS NULL AND k.revoked IS NULL"
                " GROUP BY u.username",
            ).fetchall()
        finally:
            store.db.close()

        user_devices: dict[str, set[str]] = {}
        user_sessions: dict[str, int] = {}
        for row in token_rows:
            uname = str(row["username"])
            user_sessions[uname] = user_sessions.get(uname, 0) + 1
            machine = str(row["machine"] or "")
            if machine:
                user_devices.setdefault(uname, set()).add(machine)
        user_keys = {str(r["username"]): int(r["cnt"]) for r in key_rows}

        buckets: dict[str, dict[str, Any]] = {}
        for row in usage_rows:
            uname = str(row["username"])
            if by == BY_DAY:
                label = str(row["day"])
            elif by == BY_GROUP:
                label = membership.get(uname, UNGROUPED_LABEL)
            else:
                label = uname
            bucket = buckets.setdefault(label, {"tokens": 0, "users": set()})
            bucket["tokens"] += int(row["input_tokens"] or 0) + int(row["output_tokens"] or 0)
            bucket["users"].add(uname)

        out: list[dict[str, Any]] = []
        for label in sorted(buckets):
            users: set[str] = buckets[label]["users"]
            devices = len({m for u in users for m in user_devices.get(u, set())})
            sessions = sum(user_sessions.get(u, 0) for u in users)
            keys = sum(user_keys.get(u, 0) for u in users)
            out.append(
                {
                    "key": label,
                    "devices": devices,
                    "sessions": sessions,
                    "tokens": int(buckets[label]["tokens"]),
                    "keys": keys,
                }
            )
        return out

    @classmethod
    def node_user_usage(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`node.user.usage`: account token/session/device/key usage grouped by user, group or day."""
        start_day = str(inputs.get("from") or "")
        end_day = str(inputs.get("to") or "")
        by = str(inputs.get("by") or BY_USER)
        try:
            d_from = date.fromisoformat(start_day)
            d_to = date.fromisoformat(end_day)
        except ValueError:
            return cls._refused("Invalid ISO date range.")
        if d_to < d_from or by not in (BY_USER, BY_GROUP, BY_DAY):
            return cls._refused("Invalid usage period or grouping.")
        accounts = AdminAccounts()
        if accounts._verified_actor() is None:
            return cls._refused("Primary account store unavailable.", code="ownership")
        rows = cls._aggregate_usage(accounts, start_day, end_day, by)
        return {
            "summary": json.dumps({"rows": rows}, separators=(",", ":")),
            "fields": {"rows": rows, "items": rows},
        }

    @classmethod
    def node_list(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`node.list`: structured inventory of this node and paired fleet members."""
        del inputs
        from dreamference.admin.runner import AdminRunner
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.node.node_pairing import NodePairing

        local_id = NodeIdentity.read() or ""
        adv = _read_json_dict(_config_dir() / ADVERTISE_FILE)
        local_role = ROLE_PRIMARY if adv.get("auth") == AUTH_PRIMARY else ROLE_MEMBER
        has_src = AdminRunner.source_capabilities()["hasSource"]
        nodes: list[dict[str, Any]] = []
        if local_id:
            nodes.append(
                {
                    "id": local_id,
                    "name": str(adv.get("name") or local_id),
                    "state": STATE_ONLINE,
                    "role": local_role,
                    "hasSource": has_src,
                }
            )
        with contextlib.suppress(OSError, ValueError):
            for rec in NodePairing.paired():
                nid = str(rec.get("node") or "")
                if nid and nid != local_id:
                    nodes.append(
                        {
                            "id": nid,
                            "name": str(rec.get("name") or nid),
                            "state": STATE_UNKNOWN,
                            "role": ROLE_MEMBER,
                            "hasSource": None,
                        }
                    )
        return {
            "summary": f"{len(nodes)} node(s)",
            "fields": {"nodes": nodes, "items": nodes},
        }

    @staticmethod
    def _scan_model_folder(folder: str, found: dict[str, dict[str, Any]]) -> None:
        """Adds the models of a folder below the home; a folder that is not there has none."""
        path = Path.home() / folder
        try:
            try:
                entries = sorted(path.iterdir())
            except FileNotFoundError:
                # A dangling link is present but cannot supply an inventory.
                try:
                    path.lstat()
                except FileNotFoundError:
                    return
                raise
            for entry in entries:
                if entry.is_dir() and not entry.name.startswith("."):
                    mid = entry.name.removeprefix("models--").replace("--", "/")
                    found[mid] = {"id": mid, "name": mid, "path": entry.name}
        except OSError as error:
            raise UnreadListError(
                f"Could not read the model folder ~/{folder}: {error.strerror or 'read error'}."
            ) from error

    @classmethod
    def model_list(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`model.list`: structured local model inventory."""
        del inputs
        found: dict[str, dict[str, Any]] = {}
        user_cfg = _read_json_dict(ConfigPathResolver.user_path())
        try:
            for folder in MODEL_FOLDERS:
                cls._scan_model_folder(folder, found)
        except UnreadListError as error:
            return {"ok": False, "summary": str(error), "fields": {}}
        cfg_model = user_cfg.get("model")
        if isinstance(cfg_model, str) and cfg_model and cfg_model not in found:
            found[cfg_model] = {"id": cfg_model, "name": cfg_model}
        items = list(found.values())
        return {
            "summary": f"{len(items)} model(s)",
            "fields": {"items": items, "models": list(found)},
        }

    @classmethod
    def _check_target_node(cls, inputs: Mapping[str, Any]) -> str | dict[str, Any]:
        from dreamference.admin.runner import AdminRunner
        from dreamference.node.node_identity import NodeIdentity

        local_id = NodeIdentity.read() or ""
        wanted = str(inputs.get("node") or "")
        if not local_id or wanted != local_id:
            return AdminRunner._refused(AdminRunner._text("wrong_node"), refused="wrong_node")
        return local_id

    @classmethod
    def storage_usage(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`storage.usage`: disk space and per-category byte breakdown for this node."""
        checked = cls._check_target_node(inputs)
        if isinstance(checked, dict):
            return checked
        home = Path.home()
        disk = shutil.disk_usage(home)
        kinds = {
            "models": _bounded_dir_bytes(home / ".local" / "share" / "dreamference" / "models")
            + _bounded_dir_bytes(home / ".cache" / "huggingface"),
            "caches": _bounded_dir_bytes(home / ".cache" / "dreamference"),
            "logs": _bounded_dir_bytes(_state_dir() / "logs"),
            "indexes": _bounded_dir_bytes(home / ".local" / "share" / "dreamference" / "index"),
            "sessions": _bounded_dir_bytes(_codex_home() / "sessions"),
        }
        used = sum(kinds.values())
        fields = {
            "node": checked,
            "kinds": kinds,
            "usage": kinds,
            "usedBytes": used,
            "freeBytes": disk.free,
            "totalBytes": disk.total,
        }
        # The Overview's low-disk warning measures "/": report it too when home is on another volume.
        fields.update(cls._system_volume_fields(home))
        return {"summary": f"{round(disk.free / 1e9, 1)} GB free", "fields": fields}

    @staticmethod
    def _system_volume_fields(home: Path) -> dict[str, int]:
        """The disk use of "/" when home is on another filesystem.

        Returns:
            dict[str, int]: The two fields; none when home is on that filesystem, when "/"
            cannot be read, or when a Mac reports one reading for both volumes of its disk.
        """
        try:
            if home.stat().st_dev == Path("/").stat().st_dev:
                return {}
            system = shutil.disk_usage("/")
        except OSError:
            return {}
        from dreamference.admin.runner import AdminRunner

        platform = AdminRunner.current_platform() or AdminRunner.platform_name()
        if platform == MACOS_PLATFORM and AdminLocalReads._is_one_mac_disk(
            home, system.total, system.free
        ):
            return {}
        return {"systemFreeBytes": system.free, "systemTotalBytes": system.total}

    @staticmethod
    def _is_one_mac_disk(home: Path, total: int, free: int) -> bool:
        """Tells whether macOS keeps home beside "/" and reports one reading for the two."""
        # macOS keeps "/" and home on two volumes of one disk, which mostly share their free space.
        try:
            if home.stat().st_dev != Path("/System/Volumes/Data").stat().st_dev:
                return False
            beside = shutil.disk_usage(home)  # read beside "/"
        except OSError:
            return False
        return beside.total == total and abs(beside.free - free) < MAC_SAME_READING_BYTES

    @staticmethod
    def _clean_rotated_logs(log_dir: Path) -> int:
        if not log_dir.is_dir():
            return 0
        freed = 0
        try:
            entries = list(log_dir.iterdir())
        except OSError:
            return 0
        for entry in entries:
            # One file that is in use (Windows) or already gone must not keep the others.
            with contextlib.suppress(OSError):
                if (
                    entry.is_file()
                    and not entry.is_symlink()
                    and ROTATED_LOG_RE.fullmatch(entry.name)
                ):
                    size = entry.stat().st_size
                    entry.unlink()
                    freed += size
        return freed

    @classmethod
    def storage_clean(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`storage.clean`: removes only non-user-data caches, rotated logs or unused images."""
        checked = cls._check_target_node(inputs)
        if isinstance(checked, dict):
            return checked
        kind = str(inputs.get("kind") or "")
        freed = 0
        if kind == CLEAN_CACHES:
            cache_tmp = Path.home() / ".cache" / "dreamference" / "tmp"
            freed = _bounded_dir_bytes(cache_tmp)
            if cache_tmp.is_dir() and not cache_tmp.is_symlink():
                shutil.rmtree(cache_tmp, ignore_errors=True)
                # The removal ignores its errors: count only what is really gone.
                freed = max(0, freed - _bounded_dir_bytes(cache_tmp))
        elif kind == CLEAN_ROTATED_LOGS:
            freed = cls._clean_rotated_logs(_state_dir() / "logs")
        elif kind == CLEAN_UNUSED_IMAGES:
            try:
                proc = subprocess.run(
                    ["docker", "image", "prune", "-f"],
                    capture_output=True,
                    text=True,
                    check=False,
                    timeout=60,
                )
            except OSError:
                return cls._refused(
                    "Container runtime is unavailable on this node.",
                    code="unavailable",
                )
            except subprocess.SubprocessError:
                return cls._refused(
                    "Could not prune unused container images.",
                    code="command_failed",
                )
            if proc.returncode != 0:
                return cls._refused(
                    "Could not prune unused container images.",
                    code="command_failed",
                )
        else:
            return cls._refused("Unsupported clean-up kind.")
        return {
            "summary": f"Cleaned {kind} ({freed} bytes freed).",
            "fields": {
                "node": checked,
                "kind": kind,
                "freedBytes": freed,
                "changed": True,
            },
        }

    @classmethod
    def alerts_list(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`alerts.list`: active alerts projected from live node health problems."""
        del inputs
        from dreamference.admin.runner import AdminRunner
        from dreamference.node.node_identity import NodeIdentity

        node_id = NodeIdentity.read() or ""
        stored_alerts = _read_json_dict(_state_dir() / "admin-alerts.json")
        channels = dict.fromkeys(ALERT_FIELD_TO_KIND.values(), "dashboard")
        raw_channels = stored_alerts.get("channels")
        if isinstance(raw_channels, Mapping):
            for kind in channels:
                val = raw_channels.get(kind)
                if val in ("dashboard", "dashboardAndPhone"):
                    channels[kind] = str(val)
        quiet_from = (
            str(stored_alerts["quietFrom"])
            if isinstance(stored_alerts.get("quietFrom"), str) and stored_alerts["quietFrom"]
            else None
        )
        quiet_to = (
            str(stored_alerts["quietTo"])
            if isinstance(stored_alerts.get("quietTo"), str) and stored_alerts["quietTo"]
            else None
        )
        problems: list[dict[str, Any]] = []
        with contextlib.suppress(OSError, ValueError):
            summary = AdminRunner.dashboard_summary({})
            raw_probs = summary.get("fields", {}).get("problems", [])
            if isinstance(raw_probs, list):
                problems = [p for p in raw_probs if isinstance(p, dict)]
        alerts = [
            {
                "id": f"{node_id or 'local'}:{p.get('kind', idx)}",
                "kind": str(p.get("kind") or ""),
                "node": node_id,
                "message": str(p.get("detail") or p.get("kind") or ""),
                "detail": str(p.get("detail") or ""),
                "fixAction": PROBLEM_FIX_ACTIONS.get(str(p.get("kind") or "")),
            }
            for idx, p in enumerate(problems)
        ]
        return {
            "summary": f"{len(alerts)} active alert(s)",
            "fields": {
                "alerts": alerts,
                "items": alerts,
                "channels": channels,
                "quietFrom": quiet_from,
                "quietTo": quiet_to,
            },
        }

    @staticmethod
    def _index_dirs_choices() -> list[str]:
        from dreamference.admin.cluster_index_actions import AdminClusterIndexActions

        return AdminClusterIndexActions.index_dirs()

    @staticmethod
    def _placement_capacities(stored: Mapping[str, Any]) -> dict[str, int | None]:
        capacities: dict[str, int | None] = {}
        entries: list[Mapping[str, Any]] = [stored]
        raw_peers = stored.get("peers")
        if isinstance(raw_peers, list):
            entries.extend(p for p in raw_peers if isinstance(p, Mapping))
        for entry in entries:
            nid = entry.get("node_id")
            if isinstance(nid, str) and nid:
                cap = entry.get("capacity")
                capacities[nid] = (
                    cap if isinstance(cap, int) and not isinstance(cap, bool) else None
                )
        return capacities

    @classmethod
    def placement_show(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`placement.show`: live gate placement configuration (`placement.json`) on primary."""
        del inputs
        if not AdminAccounts().owns_primary():
            return cls._refused("Placement rules live on the primary node only.", code="ownership")
        settings = GateSettings()
        settings.set_aside_legacy()
        stored_doc = _read_json_dict(settings.gate_dir / PLACEMENT_RUNTIME_FILE)
        capacities = cls._placement_capacities(stored_doc)
        try:
            rules: Mapping[str, Any] = settings.applied_rules()
            saved = settings.read()["nodes"]
        except ValueError as err:
            return cls._refused(str(err), code="inputs")
        node_ids = list(cls.known_node_ids())
        for pid in (*capacities, *rules):
            if isinstance(pid, str) and pid and pid not in node_ids:
                node_ids.append(pid)
        nodes_out = []
        for nid in node_ids:
            rule_obj = rules.get(nid)
            rule = rule_obj if isinstance(rule_obj, Mapping) else {}
            res_user = (
                str(rule["reservedUser"])
                if isinstance(rule.get("reservedUser"), str) and rule["reservedUser"]
                else None
            )
            res_group = (
                str(rule["reservedGroup"])
                if isinstance(rule.get("reservedGroup"), str) and rule["reservedGroup"]
                else None
            )
            reserved_for: dict[str, str] | None = (
                {"kind": "user", "name": res_user}
                if res_user
                else {"kind": "group", "name": res_group}
                if res_group
                else None
            )
            nodes_out.append(
                {
                    "id": nid,
                    "node": nid,
                    "accepts": capacities.get(nid) != 0 and rule.get("accepts") is not False,
                    "reservedFor": reserved_for,
                    "reservedUser": res_user,
                    "reservedGroup": res_group,
                    "drained": bool(saved.get(nid, {}).get("drain")),
                }
            )
        summary = f"{len(nodes_out)} placement rule(s)"
        fields: dict[str, Any] = {"nodes": nodes_out, "recent": [], "items": nodes_out}
        note = settings.set_aside_note(PLACEMENT_RUNTIME_FILE)
        if note:
            summary, fields["setAside"] = f"{summary}. {note}", note
        return {"summary": summary, "fields": fields}

    @classmethod
    def choices(cls, list_name: str) -> list[str]:
        """Resolves live picker values on this node for `{"op": "choices", "list": ...}`.

        Raises:
            UnreadListError: The list could not be read, which is not the same as an empty one.
        """
        return cls.offered(list_name) or []

    @classmethod
    def offered(cls, list_name: str) -> list[str] | None:
        """The values this node offers for a picker, or None when it has no such list.

        The page is given this list and the runner checks the picked value against it, so that no
        action can offer a value that the node then refuses for want of a list.
        """
        from dreamference.admin.chat_actions import AdminChatActions
        from dreamference.admin.signal_server_actions import AdminSignalServerActions

        for owner in (AdminSignalServerActions, AdminChatActions):
            found = owner.choices(list_name)
            if found is not None:
                return found
        source = cls._list_sources().get(list_name)
        return None if source is None else [str(value) for value in source()]

    @staticmethod
    def _forge_repositories() -> list[object]:
        from dreamference.admin.runner import AdminRunner
        from dreamference.forge.forge_settings import ForgeSettings

        found, readable = AdminRunner._forge_repositories(True)
        # Before the first setup there is no Forge here, and so nothing that was not read.
        if not readable and ForgeSettings.state_path().exists():
            raise UnreadListError("The Forge on this node did not list its repositories.")
        return [row["name"] for row in found]

    @staticmethod
    def _certificates(inputs: Mapping[str, Any]) -> Mapping[str, Any]:
        """`cert.list` as a read that fails when the certificates could not be read."""
        from dreamference.admin.runner import AdminRunner

        answer = AdminRunner.cert_list(inputs)
        return {**answer, "ok": not answer["fields"]["certificatesUnavailable"]}

    @staticmethod
    def _monitor_items() -> Iterable[object]:
        from dreamference.admin.runner import AdminRunner
        from dreamference.cli.monitor_command import MonitorCommand

        if MonitorCommand.executable() is None:
            return []  # not built here, so it checks nothing
        return _rows(AdminRunner.monitor_status_report, "items", "id")()

    @classmethod
    def _list_sources(cls) -> dict[str, Callable[[], Iterable[object]]]:
        """Every list of the catalogue's pickers that this module answers, by its name."""
        from dreamference.admin.runner import AdminRunner
        from dreamference.hardware.adapter_catalog import AdapterCatalog
        from dreamference.hardware.adapter_store import AdapterStore
        from dreamference.hardware.adapter_train_run import AdapterTrainRun
        from dreamference.node.node_job_sender import NodeJobSender

        def one_of(
            read: Callable[[], Mapping[str, Iterable[object]]], name: str
        ) -> Callable[[], Iterable[object]]:
            """One list of a read that answers several of them."""
            return lambda: read().get(name, [])

        def labs() -> list[str]:
            return [switch.name for switch in SWITCHES]

        sources: dict[str, Callable[[], Iterable[object]]] = {
            NODE_LIST: cls.known_node_ids,
            MODEL_LIST: _rows(cls.model_list, "items", "id"),
            LIST_LABS_SWITCHES: labs,
            "labs.list": labs,
            "index.dirs": cls._index_dirs_choices,
            LIST_CERT: _rows(cls._certificates, "certificates", "service"),
            "node.services": cls._node_services_choices,
            "node.jobs": NodeJobSender.sent_ids,
            "night.every.list": _rows(AdminRunner.night_every_list_report, "items", "id"),
            "monitor.items": cls._monitor_items,
            # `remote revoke` finds a peer by its overlay name or its name, never by its id.
            "remote.peers": _rows(AdminRunner.remote_peers_report, "items", "dnsLabel", "name"),
            "adapter.list": lambda: sorted(AdapterStore.entries()),
            "adapter.available": lambda: [entry["name"] for entry in AdapterCatalog.available()],
            "adapter.trainers": AdapterTrainRun.trainers,
            "forge.repos": cls._forge_repositories,
            "forge.local-repos": cls._forge_repositories,
            # The web server holds the admin keys and revokes them itself: a node knows of none.
            "admin.keys": list,
        }
        for name in SWE_BENCH_LISTS:
            sources[name] = one_of(AdminRunner._swe_bench_lists, name)
        for name in ("backup.list", "backup.destinations"):
            sources[name] = one_of(AdminBackups().lists, name)
        for name in ACCOUNT_LISTS:
            sources[name] = one_of(AdminAccounts().lists, name)
        return sources
