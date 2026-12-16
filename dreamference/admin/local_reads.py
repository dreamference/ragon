"""Target-local read and resource-family adapters for `ragon-admin admin-exec`.

Completes the local runner handlers for Admin REST v1 resource families and reads that previously
lacked structured local adapters (`audit.search`, `audit.export`, `logs`, `node.user.usage`,
`node.list`, `model.list`, `storage.usage`, `storage.clean`, `alerts.list`, `alerts.set`,
`placement.show`, `placement.set`) plus live picker choice resolution (`op: "choices"`).
"""

from __future__ import annotations

import contextlib
import json
import os
import re
import shutil
import sqlite3
import subprocess
from collections.abc import Callable, Mapping
from datetime import date
from pathlib import Path
from typing import Any, Final

from dreamference.admin.accounts import AdminAccounts
from dreamference.admin.backups import AdminBackups
from dreamference.audit.admin_audit import AdminAudit, AdminAuditError
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.config.labs_registry import SWITCHES

Handler = Callable[[Mapping[str, Any]], dict[str, Any]]

AUDIT_SEARCH: Final[str] = "audit.search"
AUDIT_EXPORT: Final[str] = "audit.export"
LOGS_ACTION: Final[str] = "logs"
NODE_USER_USAGE: Final[str] = "node.user.usage"
NODE_LIST: Final[str] = "node.list"
MODEL_LIST: Final[str] = "model.list"
STORAGE_USAGE: Final[str] = "storage.usage"
STORAGE_CLEAN: Final[str] = "storage.clean"
ALERTS_LIST: Final[str] = "alerts.list"
ALERTS_SET: Final[str] = "alerts.set"
PLACEMENT_SHOW: Final[str] = "placement.show"
PLACEMENT_SET: Final[str] = "placement.set"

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
ALERT_CHANNELS: Final[frozenset[str]] = frozenset({"dashboard", "dashboardAndPhone"})
PROBLEM_FIX_ACTIONS: Final[dict[str, str]] = {
    "disk-full": STORAGE_CLEAN,
    "backup-failed": "backup.now",
    "update-failed": "update.run",
}
TIME_RE: Final[re.Pattern[str]] = re.compile(r"^(?:[01]\d|2[0-3]):[0-5]\d$")
ROTATED_LOG_RE: Final[re.Pattern[str]] = re.compile(r".*\.log(?:\.\d+|\.gz)$")

ALERTS_STATE_FILE: Final[str] = "admin-alerts.json"
PLACEMENT_STATE_FILE: Final[str] = "admin-placement.json"
ADVERTISE_FILE: Final[str] = "node-advertise.json"
AUTH_PRIMARY: Final[str] = "primary"
ROLE_PRIMARY: Final[str] = "primary"
ROLE_MEMBER: Final[str] = "member"
STATE_ONLINE: Final[str] = "online"
STATE_UNKNOWN: Final[str] = "unknown"
RESERVATION_KIND_GROUP: Final[str] = "group"
RESERVATION_KIND_USER: Final[str] = "user"
LOGS_TABLE: Final[str] = "logs"
LIST_LABS_SWITCHES: Final[str] = "labs.switches"
LIST_CERT: Final[str] = "cert.list"


def _state_dir() -> Path:
    return Path.home() / ".local" / "state" / "dreamference"


def _config_dir() -> Path:
    return Path.home() / ".config" / "dreamference"


def _codex_home() -> Path:
    raw = os.environ.get("CODEX_HOME")
    return Path(raw) if raw else (Path.home() / ".ragon")


def _atomic_write_json(path: Path, data: Mapping[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(f".tmp.{os.getpid()}")
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as handle:
        json.dump(data, handle, ensure_ascii=False, indent=2)
        handle.write("\n")
    Path(tmp).replace(path)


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
            ALERTS_SET: cls.alerts_set,
            PLACEMENT_SHOW: cls.placement_show,
            PLACEMENT_SET: cls.placement_set,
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
        return {
            "summary": f"{len(items)} audit line(s)",
            "fields": {"items": items, "events": items, "lines": items},
        }

    @classmethod
    def audit_export(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`audit.export`: exports bounded scrubbed NDJSON lines for a date range."""
        try:
            rows = AdminAudit().search(start=inputs.get("from"), end=inputs.get("to"))
        except AdminAuditError as error:
            return cls._refused(str(error))
        items = [cls._project_audit_row(row, idx) for idx, row in enumerate(rows)]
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
            "fields": {"items": items, "lines": items, "ndjson": ndjson},
        }

    @staticmethod
    def _read_mcp_log_lines(limit: int, secrets: list[str]) -> list[dict[str, Any]]:
        from dreamference.admin.runner import AdminRunner

        db_path = _codex_home() / "logs_2.sqlite"
        if not db_path.is_file():
            return []
        out: list[dict[str, Any]] = []
        try:
            uri = f"file:{db_path}?mode=ro"
            with sqlite3.connect(uri, uri=True, timeout=2.0) as conn:
                tables = {
                    str(r[0])
                    for r in conn.execute(
                        "SELECT name FROM sqlite_master WHERE type='table'"
                    ).fetchall()
                }
                table = LOGS_TABLE if LOGS_TABLE in tables else next(iter(sorted(tables)), "")
                if not table:
                    return []
                rows = conn.execute(
                    f"SELECT * FROM {table} ORDER BY rowid DESC LIMIT ?",
                    (limit,),
                ).fetchall()
        except sqlite3.Error:
            return []
        for idx, row in enumerate(reversed(rows)):
            joined = " ".join(str(col) for col in row if col is not None)
            out.append(
                {
                    "sequence": idx,
                    "time": "",
                    "text": AdminRunner._scrub(joined, secrets),
                }
            )
        return out

    @staticmethod
    def _read_server_log_lines(port: int, limit: int, secrets: list[str]) -> list[dict[str, Any]]:
        from dreamference.admin.runner import AdminRunner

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
            {"sequence": idx, "time": "", "text": AdminRunner._scrub(line, secrets)}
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
    def _scan_model_folder(folder: Path, found: dict[str, dict[str, Any]]) -> None:
        if not folder.is_dir():
            return
        with contextlib.suppress(OSError):
            for entry in sorted(folder.iterdir()):
                if entry.is_dir() and not entry.name.startswith("."):
                    mid = entry.name.removeprefix("models--").replace("--", "/")
                    found[mid] = {"id": mid, "name": mid, "path": entry.name}

    @classmethod
    def model_list(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`model.list`: structured local model inventory."""
        del inputs
        found: dict[str, dict[str, Any]] = {}
        user_cfg = _read_json_dict(ConfigPathResolver.user_path())
        cls._scan_model_folder(Path.home() / ".local" / "share" / "dreamference" / "models", found)
        cls._scan_model_folder(Path.home() / ".cache" / "huggingface" / "hub", found)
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
        return {
            "summary": f"{round(disk.free / 1e9, 1)} GB free",
            "fields": {
                "node": checked,
                "kinds": kinds,
                "usage": kinds,
                "usedBytes": used,
                "freeBytes": disk.free,
                "totalBytes": disk.total,
            },
        }

    @staticmethod
    def _clean_rotated_logs(log_dir: Path) -> int:
        if not log_dir.is_dir():
            return 0
        freed = 0
        with contextlib.suppress(OSError):
            for entry in log_dir.iterdir():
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
        elif kind == CLEAN_ROTATED_LOGS:
            freed = cls._clean_rotated_logs(_state_dir() / "logs")
        elif kind == CLEAN_UNUSED_IMAGES:
            with contextlib.suppress(OSError, subprocess.SubprocessError):
                subprocess.run(
                    ["docker", "image", "prune", "-f"],
                    capture_output=True,
                    text=True,
                    check=False,
                    timeout=60,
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
        """`alerts.list`: active alerts projected from node health plus stored alert settings."""
        del inputs
        from dreamference.admin.runner import AdminRunner
        from dreamference.node.node_identity import NodeIdentity

        node_id = NodeIdentity.read() or ""
        settings = _read_json_dict(_state_dir() / ALERTS_STATE_FILE)
        channels = {
            kind: str(settings.get(kind) or "dashboard") for kind in ALERT_FIELD_TO_KIND.values()
        }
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
                "quietFrom": settings.get("quietFrom"),
                "quietTo": settings.get("quietTo"),
            },
        }

    @classmethod
    def alerts_set(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`alerts.set`: updates stored alert routing channels and quiet-hours window."""
        q_from = inputs.get("quietFrom")
        q_to = inputs.get("quietTo")
        if (q_from is None) != (q_to is None):
            return cls._refused("quietFrom and quietTo must be provided together.")
        if q_from is not None and (
            not isinstance(q_from, str)
            or not isinstance(q_to, str)
            or not TIME_RE.fullmatch(q_from)
            or not TIME_RE.fullmatch(q_to)
        ):
            return cls._refused("Quiet hours must use HH:MM 24-hour time.")
        path = _state_dir() / ALERTS_STATE_FILE
        stored = _read_json_dict(path)
        for field, kind in ALERT_FIELD_TO_KIND.items():
            if field in inputs and inputs[field] is not None:
                val = str(inputs[field])
                if val not in ALERT_CHANNELS:
                    return cls._refused(f"Unsupported channel for {field}.")
                stored[kind] = val
        if q_from is not None and q_to is not None:
            stored["quietFrom"] = q_from
            stored["quietTo"] = q_to
        _atomic_write_json(path, stored)
        return {
            "summary": "Alert settings updated.",
            "fields": {"changed": True, **stored},
        }

    @classmethod
    def placement_show(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`placement.show`: per-node session acceptance and reservation rules."""
        del inputs
        if not AdminAccounts().owns_primary():
            return cls._refused("Placement rules live on the primary node only.", code="ownership")
        stored = _read_json_dict(_state_dir() / PLACEMENT_STATE_FILE)
        rules_map = stored.get("nodes") if isinstance(stored.get("nodes"), Mapping) else {}
        nodes_out: list[dict[str, Any]] = []
        for nid in cls.known_node_ids():
            raw = rules_map.get(nid) if isinstance(rules_map, Mapping) else None
            rule = raw if isinstance(raw, Mapping) else {}
            r_for = rule.get("reservedFor")
            r_user = (
                str(r_for["name"])
                if isinstance(r_for, Mapping)
                and r_for.get("kind") == RESERVATION_KIND_USER
                and r_for.get("name")
                else None
            )
            r_group = (
                str(r_for["name"])
                if isinstance(r_for, Mapping)
                and r_for.get("kind") == RESERVATION_KIND_GROUP
                and r_for.get("name")
                else None
            )
            nodes_out.append(
                {
                    "id": nid,
                    "node": nid,
                    "accepts": bool(rule.get("accepts", True)),
                    "reservedFor": r_for,
                    "reservedUser": r_user,
                    "reservedGroup": r_group,
                    "drained": bool(rule.get("drained", False)),
                }
            )
        return {
            "summary": f"{len(nodes_out)} placement rule(s)",
            "fields": {"nodes": nodes_out, "recent": [], "items": nodes_out},
        }

    @classmethod
    def placement_set(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`placement.set`: updates one node's session acceptance and user/group reservation."""
        if not AdminAccounts().owns_primary():
            return cls._refused("Placement rules live on the primary node only.", code="ownership")
        node_id = str(inputs.get("node") or "")
        accepts = inputs.get("accepts")
        if not node_id or not isinstance(accepts, bool):
            return cls._refused("node and boolean accepts are required.")
        if node_id not in cls.known_node_ids():
            return cls._refused(f"Unknown fleet node: {node_id}.", code="inputs")
        r_group = inputs.get("reservedGroup")
        r_user = inputs.get("reservedUser")
        if r_group and r_user:
            return cls._refused("Specify at most one of reservedGroup or reservedUser.")
        reserved: dict[str, str] | None = None
        clean_group: str | None = None
        clean_user: str | None = None
        if isinstance(r_group, str) and r_group:
            clean_group = r_group
            reserved = {"kind": RESERVATION_KIND_GROUP, "name": r_group}
        elif isinstance(r_user, str) and r_user:
            clean_user = r_user
            reserved = {"kind": RESERVATION_KIND_USER, "name": r_user}
        path = _state_dir() / PLACEMENT_STATE_FILE
        stored = _read_json_dict(path)
        raw_nodes = stored.get("nodes")
        nodes_map = dict(raw_nodes) if isinstance(raw_nodes, Mapping) else {}
        prev = nodes_map.get(node_id)
        drained = bool(prev.get("drained", False)) if isinstance(prev, Mapping) else False
        nodes_map[node_id] = {
            "accepts": accepts,
            "reservedFor": reserved,
            "reservedUser": clean_user,
            "reservedGroup": clean_group,
            "drained": drained,
        }
        stored["nodes"] = nodes_map
        _atomic_write_json(path, stored)
        return {
            "summary": f"Updated placement rule for {node_id}.",
            "fields": {
                "changed": True,
                "node": node_id,
                "accepts": accepts,
                "reservedFor": reserved,
                "reservedUser": clean_user,
                "reservedGroup": clean_group,
            },
        }

    @classmethod
    def choices(cls, list_name: str) -> list[str]:
        """Resolves live picker values on this node for `{"op": "choices", "list": ...}`."""
        from dreamference.admin.runner import AdminRunner

        direct: dict[str, Callable[[], list[str]]] = {
            NODE_LIST: cls.known_node_ids,
            MODEL_LIST: lambda: [
                str(m) for m in (cls.model_list({})["fields"].get("models") or [])
            ],
            LIST_LABS_SWITCHES: lambda: [s.name for s in SWITCHES],
            LIST_CERT: lambda: [
                str(c.get("service"))
                for c in (AdminRunner.cert_list({})["fields"].get("certificates") or [])
                if isinstance(c, Mapping) and c.get("service")
            ],
        }
        if list_name in direct:
            return direct[list_name]()
        if list_name.startswith("swe-bench."):
            return AdminRunner._swe_bench_lists().get(list_name, [])
        if list_name in ("backup.list", "backup.destinations"):
            return [str(x) for x in AdminBackups().lists().get(list_name, [])]
        raw = AdminAccounts().lists().get(list_name)
        return [str(x) for x in raw] if isinstance(raw, list) else []
