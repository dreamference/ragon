"""Night Shift as the `night` kind of scheduled automation (AUTOMATIONS §4.8, §6.3).

Writes and reads the built-in `night-shift` window automation, repeating template automations
(`role = "template"`), and per-task `night-shift` run records under `$CODEX_HOME/automations/`
and `$CODEX_HOME/ragon-automations/` using the store's `.lock` (`flock`) and atomic renames.
"""

from __future__ import annotations

import json
import os
import re
import secrets
import stat
import time
from collections.abc import Iterator
from contextlib import contextmanager
from datetime import UTC, date, datetime, timedelta
from pathlib import Path
from typing import Any, Final

from dreamference import toml_reader
from dreamference.config.file_lock import FileLock
from dreamference.night_shift.night_shift_recurring import (
    CADENCES,
    DAILY,
    DAYS,
    EVERY,
    MAX_EVERY,
    MAX_MONTHLY,
    MAX_TASK_CHARS,
    MIN_EVERY,
    MIN_MONTHLY,
    MONTHLY,
    WEEKDAYS,
    WEEKLY,
    NightShiftRecurring,
)
from dreamference.night_shift.night_shift_settings import NightShiftSettings

NIGHT_DIR_NAME: Final[str] = "night"
WINDOW_AUTOMATION_ID: Final[str] = "night-shift"
WINDOW_NAME: Final[str] = "Night Shift"
WINDOW_PROMPT: Final[str] = "Run queued Night Shift tasks until the window closes."
KIND_CRON: Final[str] = "cron"
KIND_NIGHT: Final[str] = "night"
ROLE_WINDOW: Final[str] = "window"
ROLE_TEMPLATE: Final[str] = "template"
STATUS_ACTIVE: Final[str] = "ACTIVE"
STATUS_PAUSED: Final[str] = "PAUSED"
FREQ_DAILY: Final[str] = "DAILY"
FREQ_WEEKLY: Final[str] = "WEEKLY"
FREQ_MONTHLY: Final[str] = "MONTHLY"
KEY_INTERVAL: Final[str] = "INTERVAL"
RRULE_PREFIX: Final[str] = "RRULE:"
RRULE_KV_SEP: Final[str] = "="
MAX_FIXED_MONTHDAY: Final[int] = 28
MAX_TEMPLATE_NAME_CHARS: Final[int] = 60
MAX_AUTOMATION_ID_CHARS: Final[int] = 128
MAX_AUTOMATION_BYTES: Final[int] = 1024 * 1024
MS_PER_SECOND: Final[int] = 1000

RUN_STATE_STARTING: Final[str] = "starting"
RUN_STATE_RUNNING: Final[str] = "running"
RUN_STATE_DONE: Final[str] = "done"
RUN_STATE_FAILED: Final[str] = "failed"
RUN_STATE_TIMED_OUT: Final[str] = "timed_out"
RUN_STATE_SKIPPED: Final[str] = "skipped"

TASK_STATUS_QUEUED: Final[str] = "queued"
TASK_STATUS_RUNNING: Final[str] = "running"
# Handed to a paired node and not back yet (`night_shift_remote`).
TASK_STATUS_SENT: Final[str] = "sent"
TASK_STATUS_DONE: Final[str] = "done"
TASK_STATUS_NO_CHANGE: Final[str] = "no-change"
TASK_STATUS_INTERRUPTED: Final[str] = "interrupted"
TASK_STATUS_STALLED: Final[str] = "stalled"
TASK_CANCEL_STATUSES: Final[frozenset[str]] = frozenset({"cancelled", "cancel-requested"})
EVENT_THREAD_STARTED: Final[str] = "thread.started"
DECISION_DROPPED: Final[str] = "dropped"

TIMER_MARKER_PREFIX: Final[str] = "# Night Shift window: "
AUTOMATION_ID_RE: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9_-]{1,128}$")
ISO_DATE_RE: Final[re.Pattern[str]] = re.compile(r"^\d{4}-\d{2}-\d{2}$")

WEEKDAY_TO_BYDAY: Final[dict[str, str]] = {
    "mon": "MO",
    "tue": "TU",
    "wed": "WE",
    "thu": "TH",
    "fri": "FR",
    "sat": "SA",
    "sun": "SU",
}
BYDAY_TO_WEEKDAY: Final[dict[str, str]] = {v: k for k, v in WEEKDAY_TO_BYDAY.items()}
SIDECAR_KEYS: Final[tuple[str, ...]] = (
    "node",
    "run_in",
    "catch_up",
    "catch_up_hours",
    "notify",
    "max_minutes",
    "kind",
    "role",
    "window_end",
    "test",
    "best_of",
    "anchor",
    "last_queued",
)


class NightShiftAutomations:
    """Store operations and §4.8 RRULE mappings for `night`-kind automations."""

    @classmethod
    def codex_home(cls, night_dir: Path | None = None) -> Path:
        """Resolves `$CODEX_HOME` (`~/.ragon` by default), or `night_dir.parent` when given.

        Args:
            night_dir: Optional explicit Night Shift queue directory (`$CODEX_HOME/night`).

        Returns:
            Path: The resolved Codex home directory.
        """
        if night_dir is not None and night_dir.name == NIGHT_DIR_NAME:
            return night_dir.parent
        raw = os.environ.get("CODEX_HOME")
        return Path(raw) if raw else Path("~/.ragon").expanduser()

    @classmethod
    def machine_name(cls, home: Path | None = None) -> str:
        """Resolves this machine's node name, matching `ragon_automations_sched::host::machine_name`.

        Args:
            home: Optional home directory override.

        Returns:
            str: `RAGON_AUTOMATIONS_NODE`, else `~/.config/dreamference/node-id`, else `"local"`.
        """
        env_node = os.environ.get("RAGON_AUTOMATIONS_NODE", "").strip()
        if env_node:
            return env_node
        base = home or Path("~").expanduser()
        node_id_path = base / ".config" / "dreamference" / "node-id"
        try:
            node_id = node_id_path.read_text(encoding="utf-8").strip()
        except OSError:
            node_id = ""
        return node_id or "local"

    @classmethod
    def now_ms(cls) -> int:
        """Current epoch timestamp in milliseconds."""
        return int(time.time() * MS_PER_SECOND)

    @classmethod
    def _validate_id(cls, automation_id: str) -> None:
        if not AUTOMATION_ID_RE.fullmatch(automation_id):
            raise ValueError(f"invalid automation id: {automation_id!r}")

    @classmethod
    @contextmanager
    def store_lock(cls, codex_home: Path) -> Iterator[None]:
        """Acquires `$CODEX_HOME/ragon-automations/.lock` exclusively, matching `AutomationStore`."""
        sidecars_root = codex_home / "ragon-automations"
        sidecars_root.mkdir(parents=True, exist_ok=True, mode=0o700)
        lock_path = sidecars_root / ".lock"
        flags = (
            os.O_CREAT | os.O_WRONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
        )
        fd = os.open(lock_path, flags, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            if not stat.S_ISREG(os.fstat(fd).st_mode):
                raise ValueError("the Night Shift lock must be a regular file")
            FileLock.lock(handle)
            try:
                yield
            finally:
                FileLock.unlock(handle)

    @classmethod
    def atomic_write_bytes(cls, path: Path, payload: bytes) -> None:
        """Writes `payload` to a sibling temp file with `fsync` and atomically renames over `path`."""
        path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        tmp = path.with_name(f".{path.name}.{os.getpid()}.{secrets.token_hex(4)}.tmp")
        fd = os.open(tmp, os.O_CREAT | os.O_WRONLY | os.O_EXCL, 0o600)
        try:
            with os.fdopen(fd, "wb") as handle:
                handle.write(payload)
                handle.flush()
                os.fsync(handle.fileno())
            tmp.replace(path)
        except BaseException:
            tmp.unlink(missing_ok=True)
            raise

    @classmethod
    def _toml_str(cls, value: str) -> str:
        escaped = (
            value.replace("\\", "\\\\")
            .replace('"', '\\"')
            .replace("\b", "\\b")
            .replace("\f", "\\f")
            .replace("\n", "\\n")
            .replace("\r", "\\r")
            .replace("\t", "\\t")
        )
        return f'"{escaped}"'

    @classmethod
    def render_automation_toml(cls, fields: dict[str, Any]) -> str:
        """Renders an `automation.toml` document matching `ragon-rs/automations`."""
        cwds_rendered = ", ".join(cls._toml_str(str(cwd)) for cwd in fields.get("cwds", []))
        lines = [
            f"version = {int(fields.get('version', 1))}",
            f"id = {cls._toml_str(str(fields['id']))}",
            f"kind = {cls._toml_str(str(fields.get('kind', KIND_CRON)))}",
            f"name = {cls._toml_str(str(fields['name']))}",
            f"prompt = {cls._toml_str(str(fields['prompt']))}",
            f"status = {cls._toml_str(str(fields['status']))}",
            f"rrule = {cls._toml_str(str(fields['rrule']))}",
            f"cwds = [{cwds_rendered}]",
        ]
        for opt_key in ("model", "reasoning_effort", "target_thread_id", "destination"):
            if fields.get(opt_key) is not None:
                lines.append(f"{opt_key} = {cls._toml_str(str(fields[opt_key]))}")
        lines.append(f"created_at = {int(fields['created_at'])}")
        lines.append(f"updated_at = {int(fields['updated_at'])}")
        return "\n".join(lines) + "\n"

    @classmethod
    def _patch_one_line(cls, line: str, updates: dict[str, str]) -> tuple[str, str | None]:
        stripped = line.lstrip()
        if not stripped or stripped.startswith(("#", "[")):
            return line, None
        for key, new_val in updates.items():
            match = re.match(rf"^(\s*{re.escape(key)}\s*=\s*)([^#\r\n]*)(.*)$", line)
            if match:
                ending = "\n" if line.endswith("\n") else ""
                trailing = match.group(3).rstrip("\r\n")
                return f"{match.group(1)}{new_val}{trailing}{ending}", key
        return line, None

    @classmethod
    def _patch_scalar_lines(cls, raw_toml: str, updates: dict[str, str]) -> str | None:
        """Updates top-level scalar lines in place while preserving comments and unknown keys."""
        seen: set[str] = set()
        out: list[str] = []
        for line in raw_toml.splitlines(keepends=True):
            patched_line, matched_key = cls._patch_one_line(line, updates)
            out.append(patched_line)
            if matched_key is not None:
                seen.add(matched_key)
        if seen != set(updates):
            return None
        candidate = "".join(out)
        try:
            toml_reader.loads(candidate)
        except toml_reader.TOMLDecodeError:
            return None
        return candidate

    @classmethod
    def render_sidecar_toml(cls, sidecar: dict[str, Any]) -> str:
        """Renders a `ragon.toml` sidecar document matching `ragon_automations::Sidecar`."""
        lines: list[str] = []
        for key in SIDECAR_KEYS:
            val = sidecar.get(key)
            if val is None:
                continue
            if isinstance(val, int) and not isinstance(val, bool):
                lines.append(f"{key} = {val}")
            else:
                lines.append(f"{key} = {cls._toml_str(str(val))}")
        return "\n".join(lines) + ("\n" if lines else "")

    @classmethod
    def window_rrule(cls, window: str) -> tuple[str, str]:
        """Converts `HH:MM-HH:MM` into `(FREQ=DAILY;BYHOUR=...;BYMINUTE=..., window_end)`."""
        start, end = NightShiftSettings.parse_window(window)
        return f"FREQ=DAILY;BYHOUR={start.hour};BYMINUTE={start.minute}", f"{end:%H:%M}"

    @classmethod
    def parse_rrule_parts(cls, rrule: str) -> dict[str, str]:
        """Parses an RRULE string into uppercase component keys and values."""
        body = rrule.strip()
        if body.upper().startswith(RRULE_PREFIX):
            body = body[len(RRULE_PREFIX) :].strip()
        parts: dict[str, str] = {}
        for piece in body.split(";"):
            key, sep, val = piece.partition(RRULE_KV_SEP)
            if sep:
                parts[key.strip().upper()] = val.strip()
        return parts

    @classmethod
    def read_automation(
        cls, codex_home: Path, automation_id: str
    ) -> tuple[dict[str, Any], dict[str, Any]] | None:
        """Reads and parses `(automation_toml, sidecar_toml)` for `automation_id`, or `None`."""
        cls._validate_id(automation_id)
        toml_path = codex_home / "automations" / automation_id / "automation.toml"
        if not toml_path.is_file():
            return None
        try:
            file_doc = toml_reader.loads(cls._read_window_file(toml_path) or "")
        except (OSError, ValueError, toml_reader.TOMLDecodeError):
            return None
        sc_path = codex_home / "ragon-automations" / automation_id / "ragon.toml"
        if not sc_path.is_file():
            return file_doc, {}
        try:
            sc_doc = toml_reader.loads(cls._read_window_file(sc_path) or "")
        except (OSError, ValueError, toml_reader.TOMLDecodeError):
            return None
        return file_doc, sc_doc

    @classmethod
    def window_from_automation(cls, codex_home: Path) -> tuple[str, str] | None:
        """Reads `(status, "HH:MM-HH:MM")` from `night-shift` automation + sidecar if valid."""
        loaded = cls.read_automation(codex_home, WINDOW_AUTOMATION_ID)
        if loaded is None:
            return None
        file_doc, sc_doc = loaded
        if (
            file_doc.get("id") != WINDOW_AUTOMATION_ID
            or file_doc.get("kind") != KIND_CRON
            or sc_doc.get("kind") != KIND_NIGHT
            or sc_doc.get("role") != ROLE_WINDOW
        ):
            return None
        status = str(file_doc.get("status", ""))
        if status not in {STATUS_ACTIVE, STATUS_PAUSED}:
            return None
        parts = cls.parse_rrule_parts(str(file_doc.get("rrule", "")))
        window_end = str(sc_doc.get("window_end", "")).strip()
        try:
            candidate = f"{int(parts['BYHOUR']):02d}:{int(parts['BYMINUTE']):02d}-{window_end}"
            NightShiftSettings.parse_window(candidate)
        except (KeyError, ValueError):
            return None
        return status, candidate

    @classmethod
    def verify_window_persisted(cls, codex_home: Path, window: str, *, active: bool) -> bool:
        """Checks on-disk `night-shift` automation and sidecar match `(window, active)`."""
        start, end = NightShiftSettings.parse_window(window)
        normalized = f"{start:%H:%M}-{end:%H:%M}"
        expected_status = STATUS_ACTIVE if active else STATUS_PAUSED
        return cls.window_from_automation(codex_home) == (expected_status, normalized)

    @staticmethod
    def _read_window_file(path: Path) -> str | None:
        """Reads a bounded regular definition through its open descriptor."""
        flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
        try:
            fd = os.open(path, flags)
        except FileNotFoundError:
            return None
        with os.fdopen(fd, "rb") as handle:
            if not stat.S_ISREG(os.fstat(fd).st_mode):
                raise ValueError("the Night Shift definition must be a regular file")
            data = handle.read(MAX_AUTOMATION_BYTES + 1)
        if len(data) > MAX_AUTOMATION_BYTES:
            raise ValueError("the Night Shift definition is too large")
        return data.decode("utf-8")

    @classmethod
    def _load_existing_sidecar(cls, sc_path: Path) -> dict[str, Any]:
        raw = cls._read_window_file(sc_path)
        return toml_reader.loads(raw) if raw is not None else {}

    @classmethod
    def _render_window_file(cls, toml_path: Path, status: str, rrule: str, stamp: int) -> str:
        created_at = stamp
        raw = cls._read_window_file(toml_path)
        if raw is not None:
            parsed = toml_reader.loads(raw)
            created_at = int(parsed.get("created_at", stamp))
            patched = cls._patch_scalar_lines(
                raw,
                {
                    "status": cls._toml_str(status),
                    "rrule": cls._toml_str(rrule),
                    "updated_at": str(stamp),
                },
            )
            if patched is not None:
                return patched
        return cls.render_automation_toml(
            {
                "version": 1,
                "id": WINDOW_AUTOMATION_ID,
                "kind": KIND_CRON,
                "name": WINDOW_NAME,
                "prompt": WINDOW_PROMPT,
                "status": status,
                "rrule": rrule,
                "cwds": [],
                "created_at": created_at,
                "updated_at": stamp,
            }
        )

    @classmethod
    def write_window(
        cls,
        codex_home: Path,
        window: str,
        *,
        active: bool,
        now_ms: int | None = None,
    ) -> dict[str, Any]:
        """Writes or updates the built-in `night-shift` automation and sidecar (§4.8)."""
        start, _ = NightShiftSettings.parse_window(window)
        rrule, window_end = cls.window_rrule(window)
        status = STATUS_ACTIVE if active else STATUS_PAUSED
        stamp = cls.now_ms() if now_ms is None else now_ms

        with cls.store_lock(codex_home):
            toml_path = codex_home / "automations" / WINDOW_AUTOMATION_ID / "automation.toml"
            sc_path = codex_home / "ragon-automations" / WINDOW_AUTOMATION_ID / "ragon.toml"
            existing_sc = cls._load_existing_sidecar(sc_path)
            sidecar = {
                **existing_sc,
                "node": existing_sc.get("node") or cls.machine_name(),
                "kind": KIND_NIGHT,
                "role": ROLE_WINDOW,
                "window_end": window_end,
            }
            rendered_file = cls._render_window_file(toml_path, status, rrule, stamp)
            cls.atomic_write_bytes(sc_path, cls.render_sidecar_toml(sidecar).encode("utf-8"))
            cls.atomic_write_bytes(toml_path, rendered_file.encode("utf-8"))
            cls._retime_templates_unlocked(codex_home, start.hour, start.minute, stamp)

        if not cls.verify_window_persisted(codex_home, window, active=active):
            raise OSError("failed to verify persisted night-shift automation")
        return {
            "id": WINDOW_AUTOMATION_ID,
            "status": status,
            "rrule": rrule,
            "window_end": window_end,
        }

    @classmethod
    def pause_window(cls, codex_home: Path, *, now_ms: int | None = None) -> bool:
        """Sets `status = "PAUSED"` on `night-shift` if it exists."""
        existing = cls.window_from_automation(codex_home)
        if existing is None:
            return False
        cls.write_window(codex_home, existing[1], active=False, now_ms=now_ms)
        return True

    @classmethod
    def pause_automation(
        cls, codex_home: Path, automation_id: str, *, now_ms: int | None = None
    ) -> bool:
        """Sets `status = "PAUSED"` on an automation in `codex_home` without deleting it."""
        cls._validate_id(automation_id)
        stamp = cls.now_ms() if now_ms is None else now_ms
        with cls.store_lock(codex_home):
            toml_path = codex_home / "automations" / automation_id / "automation.toml"
            if not toml_path.is_file():
                return False
            raw = toml_path.read_text(encoding="utf-8")
            parsed = toml_reader.loads(raw)
            patched = cls._patch_scalar_lines(
                raw,
                {
                    "status": cls._toml_str(STATUS_PAUSED),
                    "updated_at": str(stamp),
                },
            )
            if patched is None:
                parsed["status"] = STATUS_PAUSED
                parsed["updated_at"] = stamp
                patched = cls.render_automation_toml(parsed)
            cls.atomic_write_bytes(toml_path, patched.encode("utf-8"))
        return True

    @classmethod
    def _retime_templates_unlocked(
        cls, codex_home: Path, start_hour: int, start_minute: int, stamp: int
    ) -> None:
        auto_root = codex_home / "automations"
        if not auto_root.is_dir():
            return
        for entry in sorted(auto_root.iterdir()):
            if not entry.is_dir() or not AUTOMATION_ID_RE.fullmatch(entry.name):
                continue
            loaded = cls.read_automation(codex_home, entry.name)
            if loaded is None:
                continue
            file_doc, sc_doc = loaded
            if sc_doc.get("kind") != KIND_NIGHT or sc_doc.get("role") != ROLE_TEMPLATE:
                continue
            updated_rrule = cls._replace_rrule_time(
                str(file_doc.get("rrule", "")), start_hour, start_minute
            )
            if updated_rrule == file_doc.get("rrule"):
                continue
            toml_path = entry / "automation.toml"
            raw = toml_path.read_text(encoding="utf-8")
            patched = cls._patch_scalar_lines(
                raw,
                {"rrule": cls._toml_str(updated_rrule), "updated_at": str(stamp)},
            )
            if patched is None:
                file_doc["rrule"] = updated_rrule
                file_doc["updated_at"] = stamp
                patched = cls.render_automation_toml(file_doc)
            cls.atomic_write_bytes(toml_path, patched.encode("utf-8"))

    @classmethod
    def _replace_rrule_time(cls, rrule: str, hour: int, minute: int) -> str:
        body = rrule.strip()
        prefix = RRULE_PREFIX if body.upper().startswith(RRULE_PREFIX) else ""
        if prefix:
            body = body[len(RRULE_PREFIX) :].strip()
        kept = [
            p
            for p in body.split(";")
            if p and p.partition(RRULE_KV_SEP)[0].strip().upper() not in {"BYHOUR", "BYMINUTE"}
        ]
        kept.extend((f"BYHOUR={hour}", f"BYMINUTE={minute}"))
        return f"{prefix}{';'.join(kept)}"

    @classmethod
    def _read_timer_marker(cls, timer_path: Path) -> str | None:
        if not timer_path.is_file():
            return None
        try:
            lines = (cls._read_window_file(timer_path) or "").splitlines()
        except (OSError, ValueError):
            # unreadable, oversized, not a regular file or not UTF-8: no marker, never an error
            return None
        for line in lines:
            if line.startswith(TIMER_MARKER_PREFIX):
                candidate = line.removeprefix(TIMER_MARKER_PREFIX).strip()
                try:
                    NightShiftSettings.parse_window(candidate)
                    return candidate
                except ValueError:
                    return None
        return None

    @classmethod
    def active_window(cls, codex_home: Path) -> str:
        """Resolves the `HH:MM-HH:MM` window to time template RRULEs at (§4.8)."""
        from_auto = cls.window_from_automation(codex_home)
        if from_auto is not None:
            return from_auto[1]
        marker = cls._read_timer_marker(
            Path("~/.config/systemd/user/ragon-night.timer").expanduser()
        )
        return marker or NightShiftSettings().automation_window

    @classmethod
    def first_night_date(cls, now: datetime, start_hour: int, start_minute: int) -> date:
        """Computes the local date of the next window start at or after `now`."""
        local = now.astimezone()
        if (local.hour, local.minute, local.second, local.microsecond) <= (
            start_hour,
            start_minute,
            0,
            0,
        ):
            return local.date()
        return local.date() + timedelta(days=1)

    @classmethod
    def _resolve_every_anchor(
        cls,
        every: int,
        start_hour: int,
        start_minute: int,
        now: datetime | None,
        last_queued: str | None,
    ) -> str:
        ref_now = now or datetime.now().astimezone()
        first_night = cls.first_night_date(ref_now, start_hour, start_minute)
        if last_queued and ISO_DATE_RE.fullmatch(last_queued):
            try:
                parsed_last = date.fromisoformat(last_queued)
            except ValueError:
                parsed_last = None
            if parsed_last is not None:
                if (first_night - parsed_last).days >= every:
                    return first_night.isoformat()
                return (parsed_last + timedelta(days=every)).isoformat()
        return first_night.isoformat()

    @classmethod
    def _normalize_cadence(cls, cadence: str, on: object) -> dict[str, Any]:
        if cadence not in CADENCES:
            raise ValueError(f"the cadence is {', '.join(CADENCES)}, not {cadence}")
        if cadence == WEEKLY and on not in WEEKDAYS:
            raise ValueError(f"a weekly task names its day: {', '.join(WEEKDAYS)}")
        days = NightShiftRecurring._parse_days(on) if cadence == DAYS else None
        every = (
            NightShiftRecurring._parse_count(on, MIN_EVERY, MAX_EVERY, "the nights between runs")
            if cadence == EVERY
            else None
        )
        day = (
            NightShiftRecurring._parse_count(on, MIN_MONTHLY, MAX_MONTHLY, "the day of the month")
            if cadence == MONTHLY
            else None
        )
        return {
            "cadence": cadence,
            "weekday": str(on) if cadence == WEEKLY else None,
            "days": days,
            "every": every,
            "day": day,
        }

    @classmethod
    def cadence_to_rrule(
        cls,
        cadence: str,
        on: object,
        start_hour: int,
        start_minute: int,
        *,
        now: datetime | None = None,
        last_queued: str | None = None,
    ) -> tuple[str, str | None, dict[str, Any]]:
        """Maps a Night Shift template cadence to its §4.8 RRULE and optional sidecar `anchor`."""
        meta = cls._normalize_cadence(cadence, on)
        tail = f"BYHOUR={start_hour};BYMINUTE={start_minute}"
        if cadence == DAILY:
            return f"FREQ=DAILY;{tail}", None, meta
        if cadence == WEEKLY:
            return f"FREQ=WEEKLY;BYDAY={WEEKDAY_TO_BYDAY[meta['weekday']]};{tail}", None, meta
        if cadence == DAYS:
            bydays = ",".join(WEEKDAY_TO_BYDAY[d] for d in meta["days"])
            return f"FREQ=WEEKLY;BYDAY={bydays};{tail}", None, meta
        if cadence == EVERY:
            every = int(meta["every"])
            anchor = cls._resolve_every_anchor(every, start_hour, start_minute, now, last_queued)
            return f"FREQ=DAILY;INTERVAL={every};{tail}", anchor, meta
        day = int(meta["day"])
        if day <= MAX_FIXED_MONTHDAY:
            return f"FREQ=MONTHLY;BYMONTHDAY={day};{tail}", None, meta
        span = ",".join(str(d) for d in range(MAX_FIXED_MONTHDAY, day + 1))
        return f"FREQ=MONTHLY;BYMONTHDAY={span};BYSETPOS=-1;{tail}", None, meta

    @classmethod
    def rrule_to_cadence(cls, rrule: str) -> dict[str, Any]:
        """Reconstructs Night Shift cadence fields from a §4.8 template RRULE."""
        parts = cls.parse_rrule_parts(rrule)
        freq = parts.get("FREQ", FREQ_DAILY)
        base: dict[str, Any] = {
            "cadence": DAILY,
            "weekday": None,
            "days": None,
            "every": None,
            "day": None,
        }
        if freq == FREQ_WEEKLY:
            raw_days = [
                BYDAY_TO_WEEKDAY[tok]
                for tok in parts.get("BYDAY", "").split(",")
                if tok in BYDAY_TO_WEEKDAY
            ]
            if len(raw_days) == 1:
                return {**base, "cadence": WEEKLY, "weekday": raw_days[0]}
            return {**base, "cadence": DAYS, "days": raw_days}
        if freq == FREQ_MONTHLY:
            md_tokens = [
                int(x) for x in parts.get("BYMONTHDAY", "1").split(",") if x.lstrip("-").isdigit()
            ]
            return {**base, "cadence": MONTHLY, "day": max(md_tokens) if md_tokens else 1}
        if KEY_INTERVAL in parts:
            return {**base, "cadence": EVERY, "every": int(parts[KEY_INTERVAL])}
        return base

    @classmethod
    def add_template(  # noqa: PLR0913 - mirrors CLI/template creation parameters
        cls,
        codex_home: Path,
        repo: Path,
        task: str,
        cadence: str,
        on: str | int | list[str] | None = None,
        test: str | None = None,
        best_of: int | None = None,
        *,
        template_id: str | None = None,
        last_queued: str | None = None,
        created_iso: str | None = None,
        now: datetime | None = None,
    ) -> dict[str, Any]:
        """Writes a repeating template automation (`role = "template"`) and its sidecar (§4.8)."""
        words = task.strip()
        if not words or len(words) > MAX_TASK_CHARS:
            raise ValueError(f"describe the task in 1 to {MAX_TASK_CHARS} characters")
        if not repo.is_absolute() or not repo.is_dir():
            raise ValueError(f"{repo} is not a folder")
        if best_of is not None and (
            isinstance(best_of, bool) or not isinstance(best_of, int) or best_of < 1
        ):
            raise ValueError("best_of is a whole number of 1 or more")
        return cls.write_template_record(
            codex_home=codex_home,
            repo=repo,
            words=words,
            cadence=cadence,
            on=on,
            test=test,
            best_of=best_of,
            template_id=template_id,
            last_queued=last_queued,
            created_iso=created_iso,
            now=now,
        )

    @classmethod
    def write_template_record(  # noqa: PLR0913 - explicit template fields for add and migrate
        cls,
        *,
        codex_home: Path,
        repo: Path,
        words: str,
        cadence: str,
        on: str | int | list[str] | None,
        test: str | None,
        best_of: int | None,
        template_id: str | None = None,
        last_queued: str | None = None,
        created_iso: str | None = None,
        window_override: str | None = None,
        now: datetime | None = None,
    ) -> dict[str, Any]:
        """Persists and verifies a template automation and sidecar in `codex_home`."""
        window = window_override or cls.active_window(codex_home)
        start, _ = NightShiftSettings.parse_window(window)
        rrule, anchor, meta = cls.cadence_to_rrule(
            cadence, on, start.hour, start.minute, now=now, last_queued=last_queued
        )
        auto_id = template_id or f"r{secrets.token_hex(6)}"
        cls._validate_id(auto_id)
        clean_test = test.strip() if test and test.strip() else None
        clean_last = last_queued if last_queued and ISO_DATE_RE.fullmatch(last_queued) else None

        ref_now = now or datetime.now().astimezone()
        created_str = created_iso or ref_now.isoformat(timespec="microseconds")
        created_ms = cls._parse_iso_ms(created_str, int(ref_now.timestamp() * MS_PER_SECOND))
        updated_ms = max(created_ms, int(ref_now.timestamp() * MS_PER_SECOND))
        first_line = (words.splitlines() or ["Night Shift template"])[0].strip()[
            :MAX_TEMPLATE_NAME_CHARS
        ]

        file_fields = {
            "version": 1,
            "id": auto_id,
            "kind": KIND_CRON,
            "name": first_line or f"Night template {auto_id}",
            "prompt": words,
            "status": STATUS_ACTIVE,
            "rrule": rrule,
            "cwds": [str(repo)],
            "created_at": created_ms,
            "updated_at": updated_ms,
        }
        sidecar_fields = {
            "node": cls.machine_name(),
            "kind": KIND_NIGHT,
            "role": ROLE_TEMPLATE,
            "test": clean_test,
            "best_of": best_of,
            "anchor": anchor,
            "last_queued": clean_last,
        }

        with cls.store_lock(codex_home):
            sc_path = codex_home / "ragon-automations" / auto_id / "ragon.toml"
            toml_path = codex_home / "automations" / auto_id / "automation.toml"
            cls.atomic_write_bytes(sc_path, cls.render_sidecar_toml(sidecar_fields).encode("utf-8"))
            cls.atomic_write_bytes(
                toml_path, cls.render_automation_toml(file_fields).encode("utf-8")
            )

        loaded = cls.read_automation(codex_home, auto_id)
        if loaded is None or loaded[1].get("role") != ROLE_TEMPLATE:
            raise OSError(f"failed to verify persisted template automation {auto_id}")

        return {
            "id": auto_id,
            "repo": str(repo),
            "task": words,
            "test": clean_test,
            "best_of": best_of,
            **meta,
            "rrule": rrule,
            "anchor": anchor,
            "created": created_str,
            "last_queued": clean_last,
            "last_error": None,
        }

    @classmethod
    def _parse_iso_ms(cls, raw: str, fallback: int) -> int:
        try:
            return int(datetime.fromisoformat(raw).timestamp() * MS_PER_SECOND)
        except ValueError:
            return fallback

    @classmethod
    def _loaded_to_template_item(
        cls, auto_id: str, file_doc: dict[str, Any], sc_doc: dict[str, Any]
    ) -> dict[str, Any]:
        cwds = file_doc.get("cwds") or []
        created_ms = int(file_doc.get("created_at", 0))
        created_iso = (
            datetime.fromtimestamp(created_ms / MS_PER_SECOND, tz=UTC)
            .astimezone()
            .isoformat(timespec="microseconds")
        )
        meta = cls.rrule_to_cadence(str(file_doc.get("rrule", "")))
        item: dict[str, Any] = {
            "id": auto_id,
            "repo": str(cwds[0]) if cwds else "",
            "task": str(file_doc.get("prompt", "")),
            "test": sc_doc.get("test"),
            **meta,
            "created": created_iso,
            "last_queued": sc_doc.get("last_queued"),
            "last_error": None,
        }
        if sc_doc.get("best_of") is not None:
            item["best_of"] = int(sc_doc["best_of"])
        if sc_doc.get("anchor") is not None:
            item["anchor"] = str(sc_doc["anchor"])
        return item

    @classmethod
    def list_templates(cls, codex_home: Path) -> list[dict[str, Any]]:
        """Lists active template automations in `codex_home` plus any unmigrated JSON templates."""
        results: list[dict[str, Any]] = []
        seen_ids: set[str] = set()
        auto_root = codex_home / "automations"
        if auto_root.is_dir():
            for entry in sorted(auto_root.iterdir()):
                if not entry.is_dir() or not AUTOMATION_ID_RE.fullmatch(entry.name):
                    continue
                loaded = cls.read_automation(codex_home, entry.name)
                if loaded is None:
                    continue
                file_doc, sc_doc = loaded
                if (
                    sc_doc.get("kind") != KIND_NIGHT
                    or sc_doc.get("role") != ROLE_TEMPLATE
                    or file_doc.get("status") != STATUS_ACTIVE
                ):
                    continue
                results.append(cls._loaded_to_template_item(entry.name, file_doc, sc_doc))
                seen_ids.add(entry.name)

        for legacy in NightShiftRecurring.templates(codex_home / NIGHT_DIR_NAME):
            lid = str(legacy.get("id", ""))
            if lid and lid not in seen_ids:
                results.append(legacy)
        return sorted(results, key=NightShiftRecurring.created_order)

    @classmethod
    def _trash_template_dirs_unlocked(cls, codex_home: Path, template_id: str, now: int) -> bool:
        up_dir = codex_home / "automations" / template_id
        sc_dir = codex_home / "ragon-automations" / template_id
        if not up_dir.exists() and not sc_dir.exists():
            return False
        trash_root = codex_home / "automations-trash"
        dest = trash_root / f"{template_id}-{now}"
        if dest.exists():
            dest = trash_root / f"{template_id}-{now}-{secrets.token_hex(3)}"
        dest.mkdir(parents=True, exist_ok=True, mode=0o700)
        cls.atomic_write_bytes(dest / ".trashed_at", str(now).encode("utf-8"))
        if up_dir.exists():
            up_dir.rename(dest / "automations")
        if sc_dir.exists():
            sc_dir.rename(dest / "ragon-automations")
        return True

    @classmethod
    def drop_template(cls, codex_home: Path, template_id: str) -> bool:
        """Moves a template automation to `automations-trash/` (and removes any legacy JSON)."""
        if not AUTOMATION_ID_RE.fullmatch(template_id) or template_id == WINDOW_AUTOMATION_ID:
            return False
        removed_auto = False
        loaded = cls.read_automation(codex_home, template_id)
        if (
            loaded is not None
            and loaded[1].get("kind") == KIND_NIGHT
            and loaded[1].get("role") == ROLE_TEMPLATE
        ):
            now = cls.now_ms()
            with cls.store_lock(codex_home):
                removed_auto = cls._trash_template_dirs_unlocked(codex_home, template_id, now)
        removed_legacy = NightShiftRecurring.drop(codex_home / NIGHT_DIR_NAME, template_id)
        return removed_auto or removed_legacy

    @classmethod
    def mark_window_running(cls, codex_home: Path, run_id: str) -> None:
        """Transitions the scheduler-created `night-shift` window record to `running`."""
        if not AUTOMATION_ID_RE.fullmatch(run_id):
            return
        with cls.store_lock(codex_home):
            path = (
                codex_home / "ragon-automations" / WINDOW_AUTOMATION_ID / "runs" / f"{run_id}.json"
            )
            record = cls._read_json_dict(path)
            if record is not None and record.get("state") == RUN_STATE_STARTING:
                record["state"] = RUN_STATE_RUNNING
                record.setdefault("started_at_ms", cls.now_ms())
                cls.atomic_write_bytes(path, (json.dumps(record, indent=2) + "\n").encode("utf-8"))

    @classmethod
    def finish_window_run(
        cls,
        codex_home: Path,
        run_id: str,
        *,
        skipped_reason: str | None = None,
        summary: str | None = None,
    ) -> None:
        """Settles the scheduler-created `night-shift` window trigger record cleanly."""
        if not AUTOMATION_ID_RE.fullmatch(run_id):
            return
        with cls.store_lock(codex_home):
            path = (
                codex_home / "ragon-automations" / WINDOW_AUTOMATION_ID / "runs" / f"{run_id}.json"
            )
            record = cls._read_json_dict(path)
            if record is None:
                return
            record["ended_at_ms"] = cls.now_ms()
            record["findings"] = False
            record["archived"] = True
            if skipped_reason:
                record["state"] = RUN_STATE_SKIPPED
                record["skip_reason"] = skipped_reason
            else:
                record["state"] = RUN_STATE_DONE
                if summary:
                    record["final_message"] = summary
            cls.atomic_write_bytes(path, (json.dumps(record, indent=2) + "\n").encode("utf-8"))

    @classmethod
    def _read_json_dict(cls, path: Path) -> dict[str, Any] | None:
        if not path.is_file():
            return None
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return None
        return data if isinstance(data, dict) else None

    @classmethod
    def _build_task_run_record(
        cls,
        night_dir: Path,
        task: dict[str, Any],
        sched_ms: int,
        now: int,
        machine: str,
    ) -> dict[str, Any] | None:
        task_id = str(task.get("id", "")).strip()
        status = str(task.get("status", ""))
        at_work = status in ("", TASK_STATUS_QUEUED, TASK_STATUS_RUNNING, TASK_STATUS_SENT)
        if not task_id or not AUTOMATION_ID_RE.fullmatch(task_id) or at_work:
            return None
        raw_res = task.get("result")
        result: dict[str, Any] = raw_res if isinstance(raw_res, dict) else {}
        state, findings, error, skip_reason = cls._map_task_status(status, result)

        record: dict[str, Any] = {
            "run_id": f"night-{task_id}"[:MAX_AUTOMATION_ID_CHARS],
            "automation_id": WINDOW_AUTOMATION_ID,
            "scheduled_at_ms": sched_ms,
            "started_at_ms": cls._history_ms(task, TASK_STATUS_RUNNING) or sched_ms,
            "ended_at_ms": cls._latest_history_ms(task)
            or cls._task_file_mtime_ms(night_dir, task_id)
            or now,
            "state": state,
            "machine": machine,
            "sandbox": "workspace-write",
            "approval_policy": "never",
            "findings": findings,
            "read": False,
            "archived": not findings or task.get("decision") == DECISION_DROPPED,
            "pinned": False,
            "night_task_id": task_id,
        }
        cls._populate_optional_run_fields(record, night_dir, task_id, status, task, result)
        if error:
            record["error"] = error
        if skip_reason:
            record["skip_reason"] = skip_reason
        return record

    @classmethod
    def _chosen_log_suffix(cls, result: dict[str, Any]) -> str:
        best_of = result.get("best_of")
        if isinstance(best_of, dict):
            chosen = best_of.get("chosen")
            if isinstance(chosen, int) and not isinstance(chosen, bool) and chosen >= 1:
                return f"-a{chosen}"
        return ""

    @classmethod
    def _thread_id_from_jsonl(cls, log_path: Path) -> str | None:
        try:
            raw_lines = log_path.read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError:
            return None
        for raw in raw_lines:
            if EVENT_THREAD_STARTED not in raw:
                continue
            try:
                event = json.loads(raw)
            except ValueError:
                continue
            if not isinstance(event, dict):
                continue
            tid = event.get("thread_id")
            if event.get("type") == EVENT_THREAD_STARTED and isinstance(tid, str) and tid.strip():
                return tid.strip()
        return None

    @classmethod
    def _session_from_logs(cls, night_dir: Path, task_id: str, suffix: str) -> str | None:
        logs_dir = night_dir / "logs"
        candidates = (
            [logs_dir / f"{task_id}{suffix}.jsonl", logs_dir / f"{task_id}.jsonl"]
            if suffix
            else [logs_dir / f"{task_id}.jsonl"]
        )
        for log_path in candidates:
            if log_path.is_file():
                found = cls._thread_id_from_jsonl(log_path)
                if found:
                    return found
        return None

    @classmethod
    def _last_message_from_logs(cls, night_dir: Path, task_id: str, suffix: str) -> str | None:
        logs_dir = night_dir / "logs"
        candidates = (
            [logs_dir / f"{task_id}{suffix}.last.txt", logs_dir / f"{task_id}.last.txt"]
            if suffix
            else [logs_dir / f"{task_id}.last.txt"]
        )
        for path in candidates:
            if not path.is_file():
                continue
            try:
                text = path.read_text(encoding="utf-8", errors="replace").strip()
            except OSError:
                continue
            if text:
                return text
        return None

    @classmethod
    def _populate_optional_run_fields(
        cls,
        record: dict[str, Any],
        night_dir: Path,
        task_id: str,
        status: str,
        task: dict[str, Any],
        result: dict[str, Any],
    ) -> None:
        suffix = cls._chosen_log_suffix(result)
        session_id = task.get("session") or result.get("session")
        resolved_session = (
            session_id.strip()
            if isinstance(session_id, str) and session_id.strip()
            else cls._session_from_logs(night_dir, task_id, suffix)
        )
        if resolved_session:
            record["thread_id"] = resolved_session
        worktree_dir = night_dir / "worktrees" / task_id
        if worktree_dir.is_dir():
            record["worktree"] = str(worktree_dir)
        branch_raw = result.get("branch") or task.get("branch")
        if status == TASK_STATUS_DONE and branch_raw and task.get("decision") != DECISION_DROPPED:
            record["branch"] = str(branch_raw)
        diff_stat = result.get("diff_stat")
        if isinstance(diff_stat, str) and diff_stat.strip():
            record["diff_stat"] = diff_stat
        last_msg = result.get("last_message")
        from_logs = (
            last_msg.strip()
            if isinstance(last_msg, str) and last_msg.strip()
            else cls._last_message_from_logs(night_dir, task_id, suffix)
        )
        final_msg = from_logs or f"{task.get('task', '')} ({status})".strip()
        if final_msg:
            record["final_message"] = final_msg

    @classmethod
    def _latest_history_ms(cls, task: dict[str, Any]) -> int | None:
        history = task.get("history")
        if not isinstance(history, list):
            return None
        for entry in reversed(history):
            at = entry.get("at") if isinstance(entry, dict) else None
            if isinstance(at, str) and (ms := cls._parse_iso_ms(at, 0)):
                return ms
        return None

    @classmethod
    def _task_file_mtime_ms(cls, night_dir: Path, task_id: str) -> int | None:
        """When the task's file was written, as the API reads it for a task with no times."""
        try:
            return (night_dir / "tasks" / f"{task_id}.json").stat().st_mtime_ns // 1_000_000
        except OSError:
            return None

    @classmethod
    def _task_moved_on(cls, run_path: Path, record: dict[str, Any]) -> bool:
        """Whether `record` says something the stored run does not; a kept pin is copied to it."""
        existing = cls._read_json_dict(run_path)
        if existing is None:
            # Bug #2682: one that is there and cannot be read or decoded is not replaced.
            try:
                run_path.stat()
            except (FileNotFoundError, NotADirectoryError):
                return True
            except OSError:
                pass
            return False
        record["pinned"] = bool(existing.get("pinned", False))
        if existing.get("state") != record["state"]:
            return True
        # Bug #2719: before 0.9.12 a task on its way to a paired node was stored as failed: "sent".
        if existing.get("error") == TASK_STATUS_SENT and record.get("error") != TASK_STATUS_SENT:
            return True
        # Only a later end is news: before 0.9.12 a stored record carried the window end's clock.
        stored = existing.get("ended_at_ms")
        return not isinstance(stored, int) or record["ended_at_ms"] > stored

    @classmethod
    def record_worked_tasks(
        cls,
        codex_home: Path,
        night_dir: Path,
        tasks: list[dict[str, Any]],
        *,
        scheduled_at_ms: int | None = None,
    ) -> list[str]:
        """Writes a `night-shift` `RunRecord` for each worked task, linked via `night_task_id` (§4.8).

        A stored record whose task has not moved on since (same state and no later end) is left as it
        is, with the person's marks and a discarded branch. A new result is unread and, when it has
        findings, unarchived; the pin stays.
        """
        if not tasks:
            return []

        now = cls.now_ms()
        sched_ms = scheduled_at_ms if scheduled_at_ms is not None else now
        machine = cls.machine_name()
        written: list[str] = []

        with cls.store_lock(codex_home):
            runs_dir = codex_home / "ragon-automations" / WINDOW_AUTOMATION_ID / "runs"
            for task in tasks:
                record = cls._build_task_run_record(night_dir, task, sched_ms, now, machine)
                if record is None:
                    continue
                run_id = str(record["run_id"])
                run_path = runs_dir / f"{run_id}.json"
                if not cls._task_moved_on(run_path, record):
                    continue
                cls.atomic_write_bytes(
                    run_path,
                    (json.dumps(record, indent=2) + "\n").encode("utf-8"),
                )
                written.append(run_id)
        return written

    @classmethod
    def archive_task_runs(cls, codex_home: Path, task_ids: set[str] | frozenset[str]) -> list[str]:
        """Marks `night-shift` run records matching `task_ids` as archived (§4.6, §4.8)."""
        if not task_ids:
            return []
        runs_dir = codex_home / "ragon-automations" / WINDOW_AUTOMATION_ID / "runs"
        if not runs_dir.is_dir():
            return []
        updated: list[str] = []
        with cls.store_lock(codex_home):
            for path in sorted(runs_dir.glob("*.json")):
                record = cls._read_json_dict(path)
                if record is None:
                    continue
                ntid = record.get("night_task_id")
                if isinstance(ntid, str) and ntid in task_ids and not record.get("archived"):
                    record["archived"] = True
                    cls.atomic_write_bytes(
                        path,
                        (json.dumps(record, indent=2) + "\n").encode("utf-8"),
                    )
                    updated.append(str(record.get("run_id", path.stem)))
        return updated

    @classmethod
    def drop_task_branch_in_run(cls, codex_home: Path, task_id: str) -> bool:
        """Clears `branch` and archives the `night-shift` run record when a task branch is dropped."""
        if not AUTOMATION_ID_RE.fullmatch(task_id):
            return False
        runs_dir = codex_home / "ragon-automations" / WINDOW_AUTOMATION_ID / "runs"
        if not runs_dir.is_dir():
            return False
        run_id = f"night-{task_id}"[:MAX_AUTOMATION_ID_CHARS]
        path = runs_dir / f"{run_id}.json"
        with cls.store_lock(codex_home):
            record = cls._read_json_dict(path)
            if record is None:
                return False
            record.pop("branch", None)
            record["archived"] = True
            cls.atomic_write_bytes(path, (json.dumps(record, indent=2) + "\n").encode("utf-8"))
        return True

    @classmethod
    def _map_task_status(
        cls, status: str, result: dict[str, Any]
    ) -> tuple[str, bool, str | None, str | None]:
        if status == TASK_STATUS_DONE:
            return RUN_STATE_DONE, True, None, None
        if status == TASK_STATUS_NO_CHANGE:
            return RUN_STATE_DONE, False, None, None
        if status in TASK_CANCEL_STATUSES:
            return RUN_STATE_SKIPPED, False, None, "cancelled"
        if status == TASK_STATUS_INTERRUPTED:
            return RUN_STATE_TIMED_OUT, True, "interrupted at window end", None
        if status == TASK_STATUS_STALLED:
            return RUN_STATE_FAILED, True, "stalled", None
        hint = result.get("hint") or result.get("error") or status or RUN_STATE_FAILED
        return RUN_STATE_FAILED, True, str(hint), None

    @classmethod
    def _history_ms(cls, task: dict[str, Any], wanted_status: str) -> int | None:
        history = task.get("history")
        if not isinstance(history, list):
            return None
        for entry in history:
            if not isinstance(entry, dict) or entry.get("status") != wanted_status:
                continue
            at = entry.get("at")
            if isinstance(at, str):
                return cls._parse_iso_ms(at, 0) or None
        return None
