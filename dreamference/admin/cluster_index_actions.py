"""Admin runner handlers for index controls, alerts, placement, maintenance and fleet operations."""

from __future__ import annotations

import base64
import contextlib
import http.client
import json
import logging
import os
import re
import secrets
import shutil
import ssl
import subprocess
import tempfile
import time
import urllib.parse
from collections.abc import Callable, Iterator, Mapping
from datetime import UTC, datetime
from hashlib import sha256
from pathlib import Path
from typing import Any, ClassVar, Final

from dreamference.admin.accounts import AdminAccounts
from dreamference.admin.fleet import Fleet
from dreamference.admin.fleet_file import ACCOUNTS, FleetFile
from dreamference.admin.fleet_nodes import (
    FLEET_CAP_SET,
    NODE_DRAIN,
    NODE_UNDRAIN,
    NODE_UPGRADE,
    FleetNodes,
)
from dreamference.admin.fleet_routes import FleetRoutes
from dreamference.admin.fleet_transport import FleetTransport
from dreamference.admin.update_power_actions import (
    OPERATION_DONE,
    OPERATION_FAILED,
    OPERATION_POLL_S,
    OPERATION_TIMEOUT_S,
)
from dreamference.config.admin_settings import SECTIONS, AdminSettings
from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.config.file_lock import FileLock
from dreamference.config.kept_copy import KeptCopy
from dreamference.node.key_accounts import UNCONFIRMED
from dreamference.node.node_api_route import NodeApiRoute
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.vllm_server.model_gate_placement import MAINTENANCE_FILE, PLACEMENT_FILE
from dreamference.vllm_server.model_gate_settings import SETTINGS_FILE, GateSettings

Handler = Callable[[Mapping[str, Any]], dict[str, Any]]

LOG = logging.getLogger(__name__)


INDEX_STATUS: Final[str] = "index.status"
INDEX_PAUSE: Final[str] = "index.pause"
INDEX_RESUME: Final[str] = "index.resume"
INDEX_BUDGET: Final[str] = "index.budget"
ALERTS_SET: Final[str] = "alerts.set"
FLEET_RUN: Final[str] = "fleet.run"
PLACEMENT_SET: Final[str] = "placement.set"
USER_CAP_KEY: Final[str] = "userCap"
MAINTENANCE_ON: Final[str] = "maintenance.on"
MAINTENANCE_OFF: Final[str] = "maintenance.off"
FLEET_EXPORT: Final[str] = "fleet.export"
FLEET_IMPORT: Final[str] = "fleet.import"

NODE_LIST_NAME: Final[str] = "node.list"
NODE_GROUP_LIST_NAME: Final[str] = "node.group.list"
INDEX_DIRS_LIST: Final[str] = "index.dirs"
STATE_REL: Final[str] = ".local/state/dreamference"
ALERTS_FILE: Final[str] = "admin-alerts.json"
PAUSE_MARKER_NAME: Final[str] = "index-paused"
CONTEXT_REGISTRY_DIR: Final[str] = "context-workspaces"
INDEX_SLICE_UNIT: Final[str] = "ragon-index.slice"
BUDGET_KEY: Final[str] = "code_index_memory_ceiling_mb"
MIN_MEMORY_MB: Final[int] = 256
MAX_MEMORY_MB: Final[int] = 65536
DEFAULT_MEMORY_MB: Final[int] = 40960
MAX_MAINTENANCE_SECONDS: Final[int] = 86400
PRIVATE_DIR_MODE: Final[int] = 0o700
PRIVATE_FILE_MODE: Final[int] = 0o600
FILE_TYPE_JSON: Final[str] = "json"
ENTERPRISE_KEY: Final[str] = "enterpriseKey"
COMPANY_CARRIED: Final[str] = "Company sign-in setup was carried over."
COMPANY_SETUP_AGAIN: Final[str] = "Set up company sign-in again. This file lacks the required key."
QUIET_FROM_KEY: Final[str] = "quietFrom"
QUIET_TO_KEY: Final[str] = "quietTo"
METHOD_GET: Final[str] = "GET"
ERROR_KEY: Final[str] = "error"

ALERT_FIELD_TO_KIND: Final[dict[str, str]] = {
    "nodeDown": "node-down",
    "diskFull": "disk-full",
    "memoryPressure": "memory-pressure",
    "backupFailed": "backup-failed",
    "updateFailed": "update-failed",
}
ALERT_CHANNELS: Final[frozenset[str]] = frozenset({"dashboard", "dashboardAndPhone"})
LEGACY_PHONE_ALERT_CHANNEL: Final[str] = "dashboard and phone"
TIME_RE: Final[re.Pattern[str]] = re.compile(r"^(?:[01][0-9]|2[0-3]):[0-5][0-9]$")
DURATION_RE: Final[re.Pattern[str]] = re.compile(r"^([1-9][0-9]{0,5})([smhd])$")
DURATION_MULTIPLIERS: Final[dict[str, int]] = {"s": 1, "m": 60, "h": 3600, "d": 86400}
DB_SUFFIXES: Final[tuple[str, ...]] = ("", "-journal", "-wal", "-shm")
NODE_IDENTITY_FIELDS: Final[tuple[str, ...]] = ("node", "name", "address")
NODE_ID_RE: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$")


def alert_channels(stored: Mapping[str, Any]) -> dict[str, str]:
    """Read channels with the same legacy precedence as the notice filter."""
    nested = stored.get("channels")
    channels = dict.fromkeys(ALERT_FIELD_TO_KIND.values(), "dashboard")
    for kind in channels:
        value = stored.get(kind, nested.get(kind) if isinstance(nested, Mapping) else None)
        if value == LEGACY_PHONE_ALERT_CHANNEL:
            value = "dashboardAndPhone"
        if isinstance(value, str) and value in ALERT_CHANNELS:
            channels[kind] = value
    return channels


class AdminClusterIndexActions:
    """Structured local handlers for index controls, alerts, placement, maintenance and fleet."""

    FLEET_TRANSPORT: ClassVar[FleetTransport | None] = None
    STOP_INDEX_SCOPES: ClassVar[Callable[[], None] | None] = None
    OPERATION_POLL_S: ClassVar[float] = OPERATION_POLL_S
    OPERATION_TIMEOUT_S: ClassVar[float] = OPERATION_TIMEOUT_S

    class _DefaultFleetTransport:
        """Primary-side `FleetTransport` dispatching locally or over `NodeApiRoute`."""

        @contextlib.contextmanager
        def lock(self, node: str, action: str) -> Iterator[None]:
            del action
            lock_dir = AdminClusterIndexActions._state_dir() / "fleet-locks"
            lock_dir.mkdir(parents=True, exist_ok=True, mode=PRIVATE_DIR_MODE)
            safe = re.sub(r"[^A-Za-z0-9._-]", "_", node)
            with (lock_dir / f"{safe}.lock").open("a+b") as handle:
                FileLock.lock(handle)
                yield

        def run(self, node: str, action: str, inputs: Mapping[str, Any]) -> Mapping[str, Any]:
            from dreamference.admin.runner import AdminRunner

            own = NodeIdentity.read()
            if own and node == own:
                with AdminRunner.fleet_own_step():
                    return AdminRunner.run({"action": action, "inputs": dict(inputs)})
            return AdminClusterIndexActions._remote_fleet_step(node, action, inputs)

    @classmethod
    def runner_handlers(cls) -> dict[str, Handler]:
        """Catalogue action IDs handled by this module."""
        return {
            INDEX_STATUS: cls.index_status,
            INDEX_PAUSE: cls.index_pause,
            INDEX_RESUME: cls.index_resume,
            INDEX_BUDGET: cls.index_budget,
            ALERTS_SET: cls.alerts_set,
            FLEET_RUN: cls.fleet_run,
            PLACEMENT_SET: cls.placement_set,
            MAINTENANCE_ON: cls.maintenance_on,
            MAINTENANCE_OFF: cls.maintenance_off,
            FLEET_EXPORT: cls.fleet_export,
            FLEET_IMPORT: cls.fleet_import,
            **FleetNodes.runner_handlers(),
        }

    @staticmethod
    def _refused(message: str, code: str = "inputs") -> dict[str, Any]:
        from dreamference.admin.runner import AdminRunner

        return AdminRunner._refused(message, refused=code)

    @staticmethod
    def _state_dir() -> Path:
        return Path.home() / STATE_REL

    @staticmethod
    def _config_dir() -> Path:
        return ConfigPathResolver.user_path().parent

    @staticmethod
    def _gate_settings() -> GateSettings:
        """The settings the gate reads, with an older release's files set aside first."""
        settings = GateSettings()
        settings.set_aside_legacy()
        return settings

    @staticmethod
    def _told(settings: GateSettings, name: str, reply: dict[str, Any]) -> dict[str, Any]:
        """The reply, saying once what an upgrade set aside for this file."""
        note = settings.set_aside_note(name)
        if note:
            reply["summary"] = f"{reply['summary']} {note}"
            reply["fields"]["setAside"] = note
            settings.acknowledge_set_aside(name)
        return reply

    @classmethod
    def _pause_marker(cls) -> Path:
        return cls._config_dir() / PAUSE_MARKER_NAME

    @staticmethod
    def _codex_home() -> Path:
        raw = os.environ.get("CODEX_HOME")
        return Path(raw.strip()) if raw and raw.strip() else Path.home() / ".ragon"

    @staticmethod
    def _read_json_dict(path: Path) -> dict[str, Any]:
        if not path.is_file():
            return {}
        try:
            parsed = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}
        return parsed if isinstance(parsed, dict) else {}

    @staticmethod
    def _write_private_json(path: Path, payload: Mapping[str, Any]) -> None:
        parent = path.parent
        parent.mkdir(parents=True, exist_ok=True, mode=PRIVATE_DIR_MODE)
        with contextlib.suppress(OSError):
            parent.chmod(PRIVATE_DIR_MODE)
        tmp = parent / f".{path.name}.{os.getpid()}.tmp"
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, PRIVATE_FILE_MODE)
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as handle:
                handle.write(json.dumps(dict(payload), indent=2) + "\n")
            with contextlib.suppress(OSError):
                tmp.chmod(PRIVATE_FILE_MODE)
            tmp.replace(path)
        except Exception:
            with contextlib.suppress(OSError):
                tmp.unlink()
            raise

    # ---- index controls ---------------------------------------------------------------------

    @staticmethod
    def _file_size(path: Path) -> int:
        with contextlib.suppress(OSError):
            if path.is_file() and not path.is_symlink():
                return path.stat().st_size
        return 0

    @classmethod
    def _sqlite_size(cls, db_path: Path) -> int:
        if not db_path.is_file() or db_path.is_symlink():
            return 0
        return sum(cls._file_size(db_path.with_name(db_path.name + sfx)) for sfx in DB_SUFFIXES)

    @staticmethod
    def _context_root(entry: Path) -> Path | None:
        """The workspace a registry entry names; None for an unreadable or stale entry."""
        with contextlib.suppress(OSError):
            if entry.is_file() and not entry.is_symlink():
                raw = entry.read_bytes().strip()
                candidate = Path(os.fsdecode(raw)) if raw else None
                if candidate is not None and candidate.is_dir():
                    return candidate
        return None

    @classmethod
    def _registered_context_roots(cls) -> list[Path]:
        reg = cls._config_dir() / CONTEXT_REGISTRY_DIR
        if not reg.is_dir():
            return []
        roots: list[Path] = []
        with contextlib.suppress(OSError):
            for entry in sorted(reg.iterdir()):
                candidate = cls._context_root(entry)
                if candidate is not None and candidate not in roots:
                    roots.append(candidate)
        return roots

    @classmethod
    def _code_index_dbs(cls) -> list[Path]:
        code_dir = cls._codex_home() / "code-index"
        if not code_dir.is_dir():
            return []
        with contextlib.suppress(OSError):
            return [p for p in sorted(code_dir.glob("*.db")) if p.is_file() and not p.is_symlink()]
        return []

    @classmethod
    def _doc_index_dbs(cls) -> list[Path]:
        docs_dir = cls._codex_home() / "docs"
        if not docs_dir.is_dir():
            return []
        with contextlib.suppress(OSError):
            return [p for p in sorted(docs_dir.glob("*.db")) if p.is_file() and not p.is_symlink()]
        return []

    @classmethod
    def index_dirs(cls) -> list[str]:
        """Opaque workspace IDs for `pick:index.dirs`."""
        return sorted(
            sha256(os.fsencode(root)).hexdigest() for root in cls._registered_context_roots()
        )

    @classmethod
    def index_folder(cls, picked: str) -> Path | None:
        """The folder behind an ID of `index_dirs`, or None when no registered folder has it."""
        for root in cls._registered_context_roots():
            if sha256(os.fsencode(root)).hexdigest() == picked:
                return root if root.is_dir() else None
        return None

    @classmethod
    def _memory_budget_mb(cls) -> int:
        cfg = ConfigPathResolver.user_path()
        raw = (
            ConfigFileStorageManager.load_config_dict(cfg).get(BUDGET_KEY)
            if cfg.is_file()
            else None
        )
        if isinstance(raw, int) and not isinstance(raw, bool) and raw >= MIN_MEMORY_MB:
            return raw
        return DEFAULT_MEMORY_MB

    @classmethod
    def index_status(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`index.status`: reports indexed stores, pause state and memory ceiling."""
        del inputs
        rows: list[dict[str, Any]] = []
        for db in cls._code_index_dbs():
            rows.append(
                {
                    "id": f"code:{db.stem}",
                    "kind": "code",
                    "name": f"Code: {db.stem}",
                    "sizeBytes": cls._sqlite_size(db),
                }
            )
        for root in cls._registered_context_roots():
            ws_id = sha256(os.fsencode(root)).hexdigest()
            state = root / ".dreamference"
            size = cls._file_size(state / "context_index.json") + cls._sqlite_size(
                state / "context.db"
            )
            rows.append(
                {
                    "id": ws_id,
                    "kind": "workspace",
                    "name": f"Workspace: {root.name}",
                    "sizeBytes": size,
                }
            )
        for db in cls._doc_index_dbs():
            rows.append(
                {
                    "id": f"docs:{db.stem}",
                    "kind": "docs",
                    "name": f"Documents: {db.stem}",
                    "sizeBytes": cls._sqlite_size(db),
                }
            )
        paused = cls._pause_marker().exists()
        memory_mb = cls._memory_budget_mb()
        state_word = "paused" if paused else "active"
        return {
            "ok": True,
            "summary": f"{len(rows)} index(es); indexing {state_word} ({memory_mb} MB budget).",
            "fields": {
                "indexes": rows,
                "items": rows,
                "dirs": cls.index_dirs(),
                "memoryMb": memory_mb,
                "paused": paused,
            },
        }

    @classmethod
    def _stop_live_index_slice(cls) -> None:
        if cls.STOP_INDEX_SCOPES is not None:
            cls.STOP_INDEX_SCOPES()
            return
        with contextlib.suppress(OSError, subprocess.SubprocessError):
            proc = subprocess.run(
                [
                    "systemctl",
                    "--user",
                    "show",
                    "--property=ActiveState",
                    "--value",
                    INDEX_SLICE_UNIT,
                ],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=5,
                check=False,
            )
            if proc.returncode == 0 and proc.stdout.strip() not in ("", "inactive", "failed"):
                subprocess.run(
                    ["systemctl", "--user", "stop", INDEX_SLICE_UNIT],
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    timeout=15,
                    check=False,
                )

    @classmethod
    def index_pause(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`index.pause`: writes the shared `index-paused` marker and stops running index scopes."""
        del inputs
        marker = cls._pause_marker()
        marker.parent.mkdir(parents=True, exist_ok=True)
        was_paused = marker.exists()
        marker.touch()
        cls._stop_live_index_slice()
        return {
            "ok": True,
            "summary": "Indexing paused.",
            "fields": {"paused": True, "changed": not was_paused},
        }

    @classmethod
    def index_resume(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`index.resume`: removes `index-paused` so indexers admit work again."""
        del inputs
        marker = cls._pause_marker()
        was_paused = marker.exists()
        marker.unlink(missing_ok=True)
        return {
            "ok": True,
            "summary": "Indexing resumed.",
            "fields": {"paused": False, "changed": was_paused},
        }

    @classmethod
    def index_budget(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`index.budget`: sets `code_index_memory_ceiling_mb` read by code and docs indexers."""
        memory = inputs.get("memory")
        if memory is None:
            current = cls._memory_budget_mb()
            return {
                "ok": True,
                "summary": f"Memory budget remains {current} MB.",
                "fields": {"memoryMb": current, "changed": False},
            }
        if (
            not isinstance(memory, int)
            or isinstance(memory, bool)
            or not (MIN_MEMORY_MB <= memory <= MAX_MEMORY_MB)
        ):
            return cls._refused("Memory budget must be an integer from 256 to 65536 MB.")
        cfg_path = ConfigPathResolver.user_path()
        cfg_path.parent.mkdir(parents=True, exist_ok=True)
        previous = cls._memory_budget_mb()
        with (cfg_path.parent / "index-control.lock").open("a+b") as lock_file:
            FileLock.lock(lock_file)
            ConfigFileStorageManager.save_config_dict(cfg_path, {BUDGET_KEY: memory})
        return {
            "ok": True,
            "summary": f"Memory budget set to {memory} MB.",
            "fields": {
                "previousMemoryMb": previous,
                "memoryMb": memory,
                "changed": previous != memory,
            },
        }

    # ---- alerts -----------------------------------------------------------------------------

    @classmethod
    def _validate_quiet_pair(
        cls, inputs: Mapping[str, Any], current_from: str | None, current_to: str | None
    ) -> tuple[str | None, str | None, str | None]:
        has_from = QUIET_FROM_KEY in inputs and inputs[QUIET_FROM_KEY] is not None
        has_to = QUIET_TO_KEY in inputs and inputs[QUIET_TO_KEY] is not None
        if not has_from and not has_to:
            return None, current_from, current_to
        if has_from != has_to:
            return (
                "Give both the start and the end of the phone quiet hours, or neither.",
                None,
                None,
            )
        qf = inputs[QUIET_FROM_KEY]
        qt = inputs[QUIET_TO_KEY]
        if not isinstance(qf, str) or not isinstance(qt, str):
            return "Phone quiet hours must be HH:MM times.", None, None
        if qf == "" and qt == "":
            return None, None, None
        if not TIME_RE.fullmatch(qf) or not TIME_RE.fullmatch(qt):
            return "Phone quiet hours must be HH:MM times like 22:00.", None, None
        return None, qf, qt

    @classmethod
    def alerts_set(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`alerts.set`: persists alert delivery channels and phone quiet hours for `/api/monitor/notices`."""
        alert_path = cls._state_dir() / ALERTS_FILE
        alert_path.parent.mkdir(parents=True, exist_ok=True, mode=PRIVATE_DIR_MODE)
        # Held from the read to the write; the native runner's `alerts.set` takes the same file.
        with FileLock.holding(alert_path.with_suffix(".lock")):
            stored = cls._read_json_dict(alert_path)
            channels = alert_channels(stored)
            cur_from = (
                str(stored["quietFrom"])
                if isinstance(stored.get("quietFrom"), str) and stored["quietFrom"]
                else None
            )
            cur_to = (
                str(stored["quietTo"])
                if isinstance(stored.get("quietTo"), str) and stored["quietTo"]
                else None
            )
            for key, value in inputs.items():
                if key in ("quietFrom", "quietTo") or value is None:
                    continue
                kind_id = ALERT_FIELD_TO_KIND.get(key)
                if kind_id is None:
                    return cls._refused(f"Unknown alert field '{key}'.")
                if not isinstance(value, str) or value not in ALERT_CHANNELS:
                    return cls._refused("Alert channel must be 'dashboard' or 'dashboardAndPhone'.")
                channels[kind_id] = value
            err, next_from, next_to = cls._validate_quiet_pair(inputs, cur_from, cur_to)
            if err is not None:
                return cls._refused(err)
            doc = {
                "channels": channels,
                "quietFrom": next_from or "",
                "quietTo": next_to or "",
            }
            cls._write_private_json(alert_path, doc)
            return {
                "ok": True,
                "summary": "Alert preferences saved.",
                "fields": {
                    "channels": channels,
                    "quietFrom": next_from,
                    "quietTo": next_to,
                    "changed": True,
                },
            }

    # ---- placement & maintenance ------------------------------------------------------------

    @classmethod
    def placement_set(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`placement.set`: updates per-node placement rules consumed by `GatePlacement`."""
        if not AdminAccounts().owns_primary():
            return cls._refused("Placement rules live on the primary node only.", code="ownership")
        from dreamference.admin.local_reads import AdminLocalReads

        target_node = str(inputs.get("node") or "").strip()
        known = AdminLocalReads.known_node_ids()
        if not target_node or (known and target_node not in known):
            return cls._refused("Unknown target node.")
        accepts = inputs.get("accepts")
        if not isinstance(accepts, bool):
            return cls._refused("Field 'accepts' must be a boolean.")
        res_user = (
            str(inputs["reservedUser"]).strip()
            if isinstance(inputs.get("reservedUser"), str) and str(inputs["reservedUser"]).strip()
            else None
        )
        res_group = (
            str(inputs["reservedGroup"]).strip()
            if isinstance(inputs.get("reservedGroup"), str) and str(inputs["reservedGroup"]).strip()
            else None
        )
        if res_user is not None and res_group is not None:
            return cls._refused("A node can be reserved for a user or a group, not both.")
        try:
            settings = cls._gate_settings()
            settings.set_rule(target_node, accepts, res_user, res_group, NodeIdentity.read())
            applied = settings.applied_rules().get(target_node, {})
        except (OSError, ValueError) as err:
            return cls._refused(str(err))
        # Clearing Admin's rule can leave one of `placement.json`: report what the gate applies.
        accepts = applied.get("accepts", accepts)
        res_user = applied.get("reservedUser", res_user)
        res_group = applied.get("reservedGroup", res_group)
        reserved_for = (
            {"kind": "user", "name": res_user}
            if res_user
            else {"kind": "group", "name": res_group}
            if res_group
            else None
        )
        return cls._told(
            settings,
            PLACEMENT_FILE,
            {
                "ok": True,
                "summary": f"Placement rule updated for {target_node}.",
                "fields": {
                    "node": target_node,
                    "accepts": accepts,
                    "reservedUser": res_user,
                    "reservedGroup": res_group,
                    "reservedFor": reserved_for,
                    "changed": True,
                },
            },
        )

    @staticmethod
    def _parse_duration_seconds(raw: object) -> int | None:
        if raw is None or raw == "":
            return 0
        if not isinstance(raw, str):
            return None
        match = DURATION_RE.fullmatch(raw.strip())
        if match is None:
            return None
        total = int(match.group(1)) * DURATION_MULTIPLIERS[match.group(2)]
        return total if total <= MAX_MAINTENANCE_SECONDS else None

    @classmethod
    def maintenance_on(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`maintenance.on`: enables maintenance admission refusal in `GatePlacement`."""
        message = str(inputs.get("message") or "").strip()
        if not message:
            return cls._refused("Maintenance message must not be empty.")
        countdown_raw = inputs.get("countdown")
        seconds = cls._parse_duration_seconds(countdown_raw)
        if seconds is None:
            return cls._refused("Countdown must be a valid duration up to 1d (e.g. 30m, 2h, 1d).")
        now = int(time.time())
        expires_at = now + seconds if seconds > 0 else None
        payload = {
            "active": True,
            "message": message,
            "startedAt": now,
            "expiresAt": expires_at,
        }
        try:
            settings = cls._gate_settings()
            settings.set_maintenance(payload)
        except OSError as err:
            return cls._refused(f"Maintenance mode was not saved: {err}")
        return cls._told(
            settings,
            MAINTENANCE_FILE,
            {
                "ok": True,
                "summary": f"Maintenance mode enabled: {message}",
                "fields": {
                    "active": True,
                    "message": message,
                    "countdownSeconds": seconds or None,
                    "expiresAt": expires_at,
                    "changed": True,
                },
            },
        )

    @classmethod
    def maintenance_off(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`maintenance.off`: clears maintenance mode so new sessions can attach again."""
        del inputs
        try:
            settings = cls._gate_settings()
            existed = settings.clear_maintenance()
        except OSError as err:
            return cls._refused(f"Maintenance mode was not turned off: {err}")
        return cls._told(
            settings,
            MAINTENANCE_FILE,
            {
                "ok": True,
                "summary": "Maintenance mode turned off.",
                "fields": {"active": False, "changed": existed},
            },
        )

    # ---- fleet.run --------------------------------------------------------------------------

    @staticmethod
    def _fleet_answer(status: int, raw: bytes) -> dict[str, Any]:
        """What a member's HTTP answer says about its step."""
        if status != http.client.OK:
            return {"ok": False, "summary": f"HTTP {status}"}
        try:
            parsed = json.loads(raw) if raw else {}
        except ValueError:
            return {"ok": False, "summary": "The node's answer is not readable."}
        said = parsed.get("summary") if isinstance(parsed, Mapping) else None
        return {"ok": True, "summary": str(said or "Done.")}

    @classmethod
    def _await_fleet_operation(
        cls, node_id: str, held: dict[str, str], raw: bytes
    ) -> dict[str, Any]:
        """Polls a member's accepted (202) operation to its end; only a success is `ok`."""
        unreadable = {"ok": False, "summary": "The node's answer is not readable."}
        try:
            current = json.loads(raw)
        except ValueError:
            return unreadable
        op_id = str(current.get("id") or "") if isinstance(current, Mapping) else ""
        if not op_id:
            return unreadable
        path = (
            f"/api/admin/v1/nodes/{urllib.parse.quote(node_id, safe='')}"
            f"/operations/{urllib.parse.quote(op_id, safe='')}"
        )
        deadline = time.monotonic() + cls.OPERATION_TIMEOUT_S
        while True:
            state = str(current.get("state") or "")
            if state in OPERATION_DONE or state in OPERATION_FAILED:
                break
            if time.monotonic() >= deadline:
                waited = int(cls.OPERATION_TIMEOUT_S)
                return {
                    "ok": False,
                    "summary": f"The operation is still running on the node after {waited} s.",
                }
            time.sleep(cls.OPERATION_POLL_S)
            answer, broken = cls._ask_operation(held, path)
            if broken:
                return {"ok": False, "summary": broken}
            current = current if answer is None else answer
        said = current.get("error") or current.get("result")
        said = said if isinstance(said, Mapping) else {}
        if state in OPERATION_DONE:
            return {"ok": True, "summary": str(said.get("summary") or "Done.")}
        why = said.get("message") or said.get("summary")
        return {"ok": False, "summary": str(why or f"The operation on the node ended {state}.")}

    @classmethod
    def _ask_operation(
        cls, held: dict[str, str], path: str
    ) -> tuple[Mapping[str, Any] | None, str]:
        """(the operation as a member tells it, or None to ask again; what ends the asking, or "").

        An update restarts the member's web server: a missed or 5xx answer is asked again.
        """
        try:
            status, raw = NodeApiRoute.send(held, METHOD_GET, path, None, {}, timeout=60.0)
        except ssl.SSLError:
            return None, "The node's certificate does not match the pinned one."
        except (OSError, http.client.HTTPException):
            return None, ""
        if status >= http.client.INTERNAL_SERVER_ERROR:
            return None, ""
        if status != http.client.OK:
            return None, f"HTTP {status}"
        try:
            parsed = json.loads(raw)
        except ValueError:
            parsed = None
        if not isinstance(parsed, Mapping):
            return None, "The node's answer is not readable."
        return parsed, ""

    @classmethod
    def _remote_fleet_step(
        cls, node_id: str, action: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        held = NodeApiRoute.credential(node_id)
        if held is None:
            return {"ok": False, "summary": "Node has no readable Admin API key."}
        route = FleetRoutes.find(action, node_id)
        if route is None:
            return {"ok": False, "summary": f"The Admin API has no route for `{action}`."}
        method, full_path = route
        headers: dict[str, str] = {}
        body = None
        if method != METHOD_GET:
            headers["Idempotency-Key"] = f"00000000-0000-4000-8000-{secrets.token_hex(6)}"
            body = json.dumps(dict(inputs)).encode("utf-8")
        try:
            status, raw = NodeApiRoute.send(held, method, full_path, body, headers, timeout=60.0)
        except ssl.SSLError:
            broken = "The node's certificate does not match the pinned one."
        except NodeApiRoute.NO_LISTENER:
            broken = "The node is not reachable."
        except (OSError, http.client.HTTPException) as error:
            away = getattr(error, "errno", None) in NodeApiRoute.NO_ROUTE
            broken = "The node is not reachable." if away else "The connection to the node broke."
        else:
            if status == http.client.ACCEPTED:
                return cls._await_fleet_operation(node_id, held, raw)
            return cls._fleet_answer(status, raw)
        return {"ok": False, "summary": broken}

    @classmethod
    def fleet_run(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`fleet.run`: runs a fleet-eligible catalogue action across selected or tagged nodes."""
        if not AdminAccounts().owns_primary():
            return cls._refused("Fleet runs execute from the primary node only.", code="ownership")
        from dreamference.admin.local_reads import AdminLocalReads

        known = list(AdminLocalReads.known_node_ids())
        for tagged_node in Fleet.tags():
            if tagged_node not in known:
                known.append(tagged_node)
        transport = cls.FLEET_TRANSPORT or cls._DefaultFleetTransport()
        # The runner keeps the log of a failed run but not its fields: each node's reason is there.
        res = Fleet.run(
            inputs,
            transport,
            lists={NODE_LIST_NAME: known},
            log=print,
        )
        nodes = list(res.get("nodes") or [])
        items = [
            {**row, "id": str(row.get("node") or "")} for row in nodes if isinstance(row, Mapping)
        ]
        return {
            "ok": bool(res.get("ok")),
            "summary": str(res.get("summary") or ""),
            "fields": {"nodes": items, "items": items},
        }

    # ---- fleet.export & fleet.import --------------------------------------------------------

    @classmethod
    def _collect_settings(cls) -> dict[str, dict[str, Any]]:
        path = ConfigPathResolver.user_path()
        out: dict[str, dict[str, Any]] = {}
        for section, definitions in SECTIONS.items():
            by_name = {field.name: field for field in definitions}
            fields = AdminSettings.get(section, path).get("fields", [])
            values = {
                f["name"]: (
                    f["value"]
                    if AdminSettings.why_not(by_name[f["name"]], f["value"]) is None
                    else f["default"]
                )
                for f in fields
            }
            # A setting that is not set and has no default stays out: the import would refuse it.
            out[section] = {name: value for name, value in values.items() if value is not None}
        return out

    @classmethod
    def _collect_nodes(cls) -> list[dict[str, Any]]:
        return [
            {name: record[name] for name in NODE_IDENTITY_FIELDS if name in record}
            for record in NodePairing.paired()
        ]

    @classmethod
    def _collect_placement(cls) -> dict[str, Any]:
        settings = cls._gate_settings()
        doc = settings.read()
        caps = {nid: e["cap"] for nid, e in doc["nodes"].items() if e.get("cap")}
        return {"rules": settings.rules(), "caps": caps, USER_CAP_KEY: doc["user_cap"]}

    @classmethod
    def _collect_accounts(cls) -> str | dict[str, str]:
        from dreamference.node.move_primary import MovePrimary

        answer = MovePrimary.node_accounts_export({})
        if not answer.get("ok"):
            raise ValueError(str(answer.get("summary") or "Could not export accounts."))
        accounts, key = str(answer["accounts"]), str(answer.get(ENTERPRISE_KEY) or "")
        # The database holds company credentials sealed with this key: they travel together.
        # Without one the section stays the bare database, which older releases also read.
        return {"accounts": accounts, ENTERPRISE_KEY: key} if accounts and key else accounts

    @classmethod
    def fleet_export(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`fleet.export`: seals settings, nodes, placement rules and optional accounts."""
        if not AdminAccounts().owns_primary():
            return cls._refused("Fleet export runs on the primary node only.", code="ownership")
        try:
            blob = FleetFile.export(
                str(inputs.get("passphrase") or ""),
                {
                    "settings": cls._collect_settings,
                    "nodes": cls._collect_nodes,
                    "placement": cls._collect_placement,
                    ACCOUNTS: cls._collect_accounts,
                },
                accounts=inputs.get("accounts") is True,
            )
        except ValueError as err:
            return cls._refused(str(err))
        stamp = datetime.now(UTC).strftime("%Y%m%d-%H%M%S")
        return {
            "ok": True,
            "summary": "The fleet file is ready; keep the passphrase, nothing opens it without it.",
            "fields": {
                "file": {
                    "name": f"ragon-fleet-{stamp}.json",
                    "type": FILE_TYPE_JSON,
                    "size": len(blob),
                    "data": base64.b64encode(blob).decode("ascii"),
                }
            },
        }

    @staticmethod
    def _decode_text_or_base64(text: str) -> bytes | None:
        cleaned = text.strip()
        if cleaned.startswith("{"):
            return cleaned.encode("utf-8")
        with contextlib.suppress(ValueError):
            return base64.b64decode(cleaned, validate=True)
        return None

    @classmethod
    def _extract_upload_bytes(cls, raw_file: object) -> bytes | None:
        if isinstance(raw_file, bytes):
            return raw_file
        if isinstance(raw_file, str):
            return cls._decode_text_or_base64(raw_file)
        if isinstance(raw_file, Mapping) and isinstance(raw_file.get("data"), str):
            return cls._decode_text_or_base64(str(raw_file["data"]))
        return None

    @classmethod
    def _apply_settings(cls, payload: object, path: Path | None = None) -> None:
        if not isinstance(payload, Mapping):
            raise ValueError("Invalid settings section in fleet file.")
        cfg_path = path or ConfigPathResolver.user_path()
        for section, values in payload.items():
            if section in SECTIONS and isinstance(values, dict) and values:
                res = AdminSettings.set(str(section), dict(values), cfg_path)
                if ERROR_KEY in res:
                    field = res.get("field")
                    detail = f" ({section}.{field})" if field is not None else ""
                    raise ValueError(f"{res[ERROR_KEY]}{detail}")

    @classmethod
    def _check_settings(cls, payload: object) -> None:
        """Applies the section to a copy of the settings file, so a refusal writes nothing."""
        with tempfile.TemporaryDirectory(prefix="ragon-fleet-") as work:
            copy = Path(work) / "config.toml"
            current = ConfigPathResolver.user_path()
            if current.is_file():
                shutil.copyfile(current, copy)
            cls._apply_settings(payload, copy)

    @classmethod
    def _check_nodes(cls, payload: object) -> None:
        if not isinstance(payload, list):
            raise ValueError("Invalid nodes section in fleet file.")

    @classmethod
    def _check_placement(cls, payload: object) -> None:
        """Applies the section to a copy of the gate's saved files, so a refusal writes nothing."""
        with tempfile.TemporaryDirectory(prefix="ragon-fleet-") as work:
            current = GateSettings().gate_dir
            if current.is_dir():
                for saved in current.glob("*.json"):
                    shutil.copyfile(saved, Path(work) / saved.name)
            cls._apply_placement(payload, GateSettings(Path(work)))

    @classmethod
    def _apply_nodes(cls, payload: object) -> None:
        if not isinstance(payload, list):
            raise ValueError("Invalid nodes section in fleet file.")
        nodes_dir = NodePairing.nodes_dir()
        nodes_dir.mkdir(parents=True, exist_ok=True, mode=PRIVATE_DIR_MODE)
        for item in payload:
            if not isinstance(item, Mapping):
                continue
            nid = str(item.get("node") or "").strip()
            name = str(item.get("name") or "").strip()
            if not (NODE_ID_RE.fullmatch(nid) and name):
                continue
            record: dict[str, Any] = {
                "node": nid,
                "name": name,
                "imported": True,
                UNCONFIRMED: True,
            }
            addr = item.get("address")
            if isinstance(addr, str) and addr:
                record["address"] = addr
            with NodePairing.node_lock(nid):
                rec_path = NodePairing.record_path(nid)
                if not rec_path.is_file():
                    cls._write_private_json(rec_path, record)

    @classmethod
    def _apply_placement(cls, payload: object, target: GateSettings | None = None) -> None:
        if not isinstance(payload, Mapping):
            raise ValueError("Invalid placement section in fleet file.")
        raw_rules = payload.get("rules")
        rules: dict[str, Any] = {}
        if isinstance(raw_rules, Mapping):
            for nid, rule in raw_rules.items():
                if isinstance(nid, str) and nid and isinstance(rule, Mapping):
                    rules[nid] = {
                        "accepts": rule.get("accepts") is not False,
                        "reservedUser": (
                            str(rule["reservedUser"])
                            if isinstance(rule.get("reservedUser"), str) and rule["reservedUser"]
                            else None
                        ),
                        "reservedGroup": (
                            str(rule["reservedGroup"])
                            if isinstance(rule.get("reservedGroup"), str) and rule["reservedGroup"]
                            else None
                        ),
                    }
        raw_caps = payload.get("caps")
        caps = (
            {str(n): c for n, c in raw_caps.items() if type(c) is int and c >= 1}
            if isinstance(raw_caps, Mapping)
            else None
        )
        user_cap = payload.get(USER_CAP_KEY)
        # An explicit null is a fleet that had no cap; a file without the key says nothing.
        clear_user_cap = USER_CAP_KEY in payload and user_cap is None
        settings = target or cls._gate_settings()
        user_cap = user_cap if type(user_cap) is int and user_cap >= 1 else None
        own_id = NodeIdentity.read() or "primary"
        settings.replace(rules, caps, user_cap, own_id, clear_user_cap)

    @staticmethod
    def _accounts_inputs(payload: object) -> dict[str, str]:
        """What `node_accounts_take` gets for an accounts section: the database, or it and its key.

        A file without the key leaves this primary's key alone: an absent input, not an empty one.
        """
        if isinstance(payload, str):
            return {"accounts": payload}
        if isinstance(payload, Mapping):
            accounts, key = payload.get("accounts"), payload.get(ENTERPRISE_KEY)
            if isinstance(accounts, str) and isinstance(key, str) and accounts and key:
                return {"accounts": accounts, ENTERPRISE_KEY: key}
        raise ValueError("Invalid accounts section in fleet file.")

    @classmethod
    def _apply_accounts(cls, payload: object) -> list[str]:
        """Restores the accounts section; returns what the admin has to be told about it."""
        inputs = cls._accounts_inputs(payload)
        if not inputs["accounts"]:
            return []
        from dreamference.node.move_primary import MovePrimary

        store = MovePrimary.paths()["accounts"]
        ans = None if store.exists() else cls._new_accounts(inputs, store)
        if ans is None:
            # SQLite's backup into a database that is there leaves it as it was when it fails.
            ans = MovePrimary.node_accounts_take(inputs)
        if not ans.get("ok"):
            raise ValueError(str(ans.get("summary") or "Could not restore accounts database."))
        if ans.get("companySignInCarried"):
            return [COMPANY_CARRIED]
        if ENTERPRISE_KEY not in inputs and MovePrimary.accounts_have_company_sign_in(store):
            return [COMPANY_SETUP_AGAIN]
        return []

    @staticmethod
    def _new_accounts(inputs: Mapping[str, str], store: Path) -> Mapping[str, Any] | None:
        """Builds the first accounts database beside its place and links it there when whole.

        So a failure leaves nothing to remove, and a database another process made meanwhile is
        never replaced: None then, as on a disk without links.
        """
        from dreamference.node.move_primary import MovePrimary

        store.parent.mkdir(parents=True, exist_ok=True)
        fd, name = tempfile.mkstemp(dir=store.parent, prefix=f".{store.name}.")
        os.close(fd)
        staged = Path(name)
        try:
            answer = MovePrimary.node_accounts_take(inputs, staged)
            if not answer.get("ok"):
                return answer
            key = base64.b64decode(inputs.get(ENTERPRISE_KEY, ""))
            with (
                contextlib.suppress(OSError),
                MovePrimary.enterprise_key_installed(key)
                if ENTERPRISE_KEY in inputs
                else contextlib.nullcontext(),
            ):
                store.hardlink_to(staged)
                return answer
            return None
        finally:
            staged.unlink(missing_ok=True)

    @classmethod
    def _check_accounts(cls, payload: object) -> None:
        """Restores the accounts image into a throwaway file, so an unreadable one writes nothing."""
        inputs = cls._accounts_inputs(payload)
        if not inputs["accounts"]:
            return
        from dreamference.node.move_primary import MovePrimary

        with tempfile.TemporaryDirectory(prefix="ragon-fleet-") as work:
            MovePrimary.node_accounts_take(inputs, Path(work) / "accounts.db")

    @classmethod
    def _save_files(cls, paths: list[Path]) -> Callable[[], None]:
        """Notes these files as they are; the result puts them back, removing the new ones.

        A file that cannot be put back keeps its earlier content in the copy beside it.

        Its `wrote` notes them as the import left them: when one differs from that later, another
        writer has been at them and the whole group stays.
        """

        def read() -> dict[Path, bytes | None]:
            return {path: path.read_bytes() if path.is_file() else None for path in paths}

        before = read()
        left: dict[Path, bytes | None] = {}
        kept = KeptCopy.of(dict.fromkeys(paths))

        def put_back() -> None:
            if left and read() != left:
                LOG.warning("%s changed after the fleet import wrote; left as it is.", paths)
                KeptCopy.drop_all(kept.values())
                return
            failed: OSError | None = None
            for path, data in before.items():
                try:
                    cls._put_file_back(path, data, kept[path])
                except OSError as error:
                    failed = failed or error
                else:
                    kept[path].drop()
            if failed:
                raise failed

        setattr(put_back, "wrote", lambda: left.update(read()))  # noqa: B010
        setattr(put_back, "done", lambda: KeptCopy.drop_all(kept.values()))  # noqa: B010
        return put_back

    @classmethod
    def _put_file_back(cls, path: Path, data: bytes | None, kept: KeptCopy) -> None:
        """The earlier file by rename; one that was not there is removed."""
        if data is None:
            path.unlink(missing_ok=True)
        elif (not path.is_file() or path.read_bytes() != data) and not kept.put_back():
            cls._replace_bytes(path, data)

    @staticmethod
    def _replace_bytes(path: Path, data: bytes) -> None:
        """Writes beside the file and renames over it, so a full disk cannot leave it cut short."""
        target = path.resolve()
        fd, name = tempfile.mkstemp(dir=target.parent, prefix=f".{target.name}.")
        staged = Path(name)
        try:
            with os.fdopen(fd, "wb") as handle:
                handle.write(data)
            if target.is_file():
                shutil.copymode(target, staged)
            staged.replace(target)
        finally:
            staged.unlink(missing_ok=True)

    @classmethod
    def _save_nodes(cls) -> Callable[[], None]:
        """An import only adds node records, so putting back removes those that were not there."""
        nodes_dir = NodePairing.nodes_dir()
        before = set(nodes_dir.glob("*.json"))

        def put_back() -> None:
            for path in set(nodes_dir.glob("*.json")) - before:
                with NodePairing.node_lock(path.stem):
                    # Only what the import wrote: a node paired meanwhile stays.
                    if cls._is_imported(path):
                        path.unlink(missing_ok=True)

        return put_back

    @staticmethod
    def _is_imported(path: Path) -> bool:
        """Whether this node record is one a fleet file wrote."""
        try:
            record = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return False
        return isinstance(record, dict) and record.get("imported") is True

    @staticmethod
    @contextlib.contextmanager
    def _nobody_else_writes() -> Iterator[None]:
        """Holds the settings file's lock and the gate's, from the checks to the put-back.

        So a save made meanwhile waits, then changes what the import left or what was put back.
        """
        with (
            ConfigFileStorageManager.writing(ConfigPathResolver.user_path()),
            GateSettings().locked(),
        ):
            yield

    @classmethod
    def fleet_import(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`fleet.import`: decrypts and restores settings, nodes, placement rules and accounts."""
        if not AdminAccounts().owns_primary():
            return cls._refused("Fleet import runs on the primary node only.", code="ownership")
        blob = cls._extract_upload_bytes(inputs.get("file"))
        if blob is None:
            return cls._refused("This is not a fleet file.")
        notes: list[str] = []
        try:
            with cls._nobody_else_writes():
                applied = FleetFile.restore(
                    blob,
                    str(inputs.get("passphrase") or ""),
                    {
                        "settings": cls._apply_settings,
                        "nodes": cls._apply_nodes,
                        "placement": cls._apply_placement,
                        ACCOUNTS: lambda payload: notes.extend(cls._apply_accounts(payload) or []),
                    },
                    {
                        "settings": cls._check_settings,
                        "nodes": cls._check_nodes,
                        "placement": cls._check_placement,
                        ACCOUNTS: cls._check_accounts,
                    },
                    {
                        "settings": lambda: cls._save_files([ConfigPathResolver.user_path()]),
                        "nodes": cls._save_nodes,
                        "placement": lambda: cls._save_files(
                            [
                                GateSettings().gate_dir / name
                                for name in (SETTINGS_FILE, PLACEMENT_FILE)
                            ]
                        ),
                    },
                )
        except (OSError, ValueError) as err:
            return cls._refused(str(err))
        return {
            "ok": True,
            "summary": " ".join([f"Restored {len(applied)} section(s) from fleet file.", *notes]),
            "fields": {"sections": applied, "changed": bool(applied)},
        }

    @classmethod
    def apply_picker_lists(
        cls, action: str, lists: Mapping[str, Any] | None, resolved: dict[str, Any]
    ) -> None:
        """Populates `node.list` and `index.dirs` picker choices for fleet and index actions."""
        if lists is not None:
            return
        if action == FLEET_RUN:
            from dreamference.admin.local_reads import AdminLocalReads

            known = list(AdminLocalReads.known_node_ids())
            for tagged in Fleet.tags():
                if tagged not in known:
                    known.append(tagged)
            resolved.setdefault(NODE_LIST_NAME, known)
        if action in (FLEET_CAP_SET, NODE_DRAIN, NODE_UNDRAIN, NODE_UPGRADE):
            from dreamference.admin.local_reads import AdminLocalReads

            resolved.setdefault(NODE_LIST_NAME, AdminLocalReads.known_node_ids())
        if action.startswith("index."):
            resolved.setdefault(INDEX_DIRS_LIST, cls.index_dirs())
