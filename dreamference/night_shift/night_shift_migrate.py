"""Lossless Night Shift migration to scheduled automations and `--undo` (AUTOMATIONS §4.8, §6.3, §9).

`ragon-admin night migrate` converts `ragon-night.timer` into the `night-shift` window automation
and `night/recurring/r*.json` templates into `role = "template"` automations without touching
`night/tasks/`. When `runner.lock` is held, migration touches nothing and schedules a retry after
the window closes. Removing `ragon-night.timer` is gated on verified `night-shift` + sidecar
persistence and a ready scheduler running as an enabled service.
"""

from __future__ import annotations

import contextlib
import json
import os
import shutil
import subprocess
import sys
import time
from collections.abc import Callable
from datetime import datetime, timedelta
from pathlib import Path
from typing import Any, Final
from uuid import uuid4

from dreamference.night_shift.night_shift_automations import (
    ISO_DATE_RE,
    KIND_NIGHT,
    ROLE_TEMPLATE,
    STATUS_ACTIVE,
    STATUS_PAUSED,
    WINDOW_AUTOMATION_ID,
    NightShiftAutomations,
)
from dreamference.night_shift.night_shift_queue import NightShiftQueue
from dreamference.night_shift.night_shift_recurring import (
    DAILY,
    DAYS,
    EVERY,
    MONTHLY,
    TEMPLATE_ID,
    WEEKLY,
    NightShiftRecurring,
)
from dreamference.night_shift.night_shift_scheduler import (
    UNIT,
    WINDOW_MARKER,
    NightShiftScheduler,
)
from dreamference.night_shift.night_shift_settings import NightShiftSettings

MIGRATION_FILE: Final[str] = "migration.json"
PENDING_CUTOVER: Final[str] = ".legacy-cutover-pending.json"
UPDATE_MIGRATION_DONE: Final[str] = ".update-migration-done"
MIGRATED: Final[str] = "migrated"
UNDONE: Final[str] = "undone"
RETRY_UNIT: Final[str] = "ragon-night-migrate-retry"
SCHEDULER_STALE_MS: Final[int] = 60_000
SCHEDULER_WAIT_S: Final[float] = 1.5
SCHEDULER_POLL_S: Final[float] = 0.05
RETRY_BUFFER_S: Final[int] = 60
# How long after the window closed a run may still hold `runner.lock` while it wraps up (commits,
# the last judge call); a deferred migration then tries again soon, not at the next window's end.
WRAPUP_GRACE_S: Final[int] = 30 * 60
# `/proc/locks` comes a page at a time; a lock taken or dropped elsewhere between two pages shifts
# the list, so an entry at a page boundary can be missing from one read (a held lock was missed in
# 271 of 20,000 reads while five processes took and dropped locks). A lock is held if any of these
# reads shows it; all of them missing it at once was never seen.
PROC_LOCKS_READS: Final[int] = 5
PROC_LOCK_KEY_INDEX: Final[int] = 5
DISABLED_TIMER_STATES: Final[frozenset[str]] = frozenset(
    {"disabled", "masked", "masked-runtime", "static", "indirect"}
)

SYSTEMD_ENABLED: Final[str] = "enabled"
TIMER_ENABLED_RUNTIME: Final[str] = "enabled-runtime"
ENABLED_TIMER_STATES: Final[frozenset[str]] = frozenset({SYSTEMD_ENABLED, TIMER_ENABLED_RUNTIME})


class NightShiftMigrate:
    """Converts Night Shift's timer and repeating templates to automations, with lossless `--undo`."""

    # Seam: tests replace this so nothing touches the user's real systemd manager.
    systemd_run: Callable[[list[str]], subprocess.CompletedProcess[str]] = staticmethod(
        lambda args: subprocess.run(
            ["systemd-run", "--user", "--quiet", *args],
            capture_output=True,
            text=True,
            check=False,
        )
    )

    @staticmethod
    def _say(text: str) -> None:
        sys.stdout.write(text + "\n")

    @classmethod
    def lock_held(cls, lock_path: Path, *, owner_pids: set[str] | None = None) -> bool:
        """Checks `/proc/locks` for an active flock on `lock_path` without taking the lock.

        One read can miss a held lock while other processes lock and unlock (see
        `PROC_LOCKS_READS`), so a miss is read again before it counts. Hosts without
        `/proc/locks` (macOS) probe with a shared non-blocking flock on a fresh descriptor,
        released at once; only an exclusive holder makes it fail. When owner PIDs are
        supplied, only a matching exclusive flock in `/proc/locks` is sufficient.
        """
        try:
            st = lock_path.stat()
        except OSError:
            return False
        if not hasattr(os, "major"):
            return owner_pids is None and cls._probe_flock(lock_path)
        major, minor, inode = cls._mounted_lock_identity(lock_path) or (
            os.major(st.st_dev),
            os.minor(st.st_dev),
            st.st_ino,
        )
        key = f"{major:02x}:{minor:02x}:{inode}"
        for _ in range(PROC_LOCKS_READS):
            try:
                locks_text = Path("/proc/locks").read_text(encoding="utf-8")
            except OSError:
                return owner_pids is None and cls._probe_flock(lock_path)
            for line in locks_text.splitlines():
                fields = line.split()
                if len(fields) <= PROC_LOCK_KEY_INDEX or fields[PROC_LOCK_KEY_INDEX].lower() != key:
                    continue
                if owner_pids is None:
                    return True
                if fields[1:4] == ["FLOCK", "ADVISORY", "WRITE"] and fields[4] in owner_pids:
                    return True
        return False

    @staticmethod
    def _mounted_lock_identity(lock_path: Path) -> tuple[int, int, int] | None:
        """Resolve the mount device procfs uses, including for btrfs subvolumes."""
        if not hasattr(os, "O_PATH"):
            return None
        try:
            fd = os.open(lock_path, os.O_PATH)
            try:
                inode = os.fstat(fd).st_ino
                lines = Path(f"/proc/self/fdinfo/{fd}").read_text(encoding="utf-8").splitlines()
            finally:
                os.close(fd)
            mount_id = next(
                (line.partition(":")[2].strip() for line in lines if line.startswith("mnt_id:")),
                "",
            )
            mounts = Path("/proc/self/mountinfo").read_text(encoding="utf-8")
            mount = next(
                (line for line in mounts.splitlines() if line.startswith(f"{mount_id} ")), ""
            )
            _, _, device, *_ = mount.split(maxsplit=3)
            major, minor = device.split(":")
            return int(major), int(minor), inode
        except (OSError, ValueError):
            return None

    @classmethod
    def _probe_flock(cls, lock_path: Path) -> bool:
        """Returns whether another open file description holds an exclusive flock."""
        try:
            import fcntl
        except ImportError:
            return False
        try:
            with lock_path.open("rb") as handle:
                try:
                    fcntl.flock(handle, fcntl.LOCK_SH | fcntl.LOCK_NB)
                except BlockingIOError:
                    return True
                fcntl.flock(handle, fcntl.LOCK_UN)
        except OSError:
            return False
        return False

    @classmethod
    def _state_has_fresh_tick(cls, state_path: Path) -> bool:
        if not state_path.is_file():
            return False
        try:
            data = json.loads(state_path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return False
        tick = data.get("last_tick_ms") if isinstance(data, dict) else None
        return (
            isinstance(tick, int)
            and not isinstance(tick, bool)
            and NightShiftAutomations.now_ms() - tick <= SCHEDULER_STALE_MS
        )

    @staticmethod
    def _scheduler_service_pids() -> set[str]:
        """Get the main PIDs of enabled services that can run the Linux scheduler."""
        pids: set[str] = set()
        for unit in ("ragon-web.service", "ragon-automations.service"):
            try:
                result = NightShiftScheduler.systemctl(
                    ["show", "--property=MainPID,UnitFileState", unit]
                )
            except OSError:
                continue
            if result.returncode != 0:
                continue
            properties = {
                key: value
                for key, _, value in (line.partition("=") for line in result.stdout.splitlines())
            }
            pid = properties.get("MainPID", "0")
            if (
                properties.get("UnitFileState") == SYSTEMD_ENABLED
                and pid.isdecimal()
                and int(pid) > 0
            ):
                pids.add(pid)
        return pids

    @classmethod
    def scheduler_ready(cls, codex_home: Path, *, require_service: bool = False) -> bool:
        """Check the scheduler's lock and recent tick, and its service owner for cutover."""
        sidecars = codex_home / "ragon-automations"
        lock_path = sidecars / ".scheduler.lock"
        state_path = sidecars / "scheduler.json"
        if not cls.lock_held(lock_path):
            return False
        owner_pids = cls._scheduler_service_pids() if require_service else None
        if require_service and not owner_pids:
            return False
        deadline = time.monotonic() + SCHEDULER_WAIT_S
        while True:
            if cls._state_has_fresh_tick(state_path):
                return cls.lock_held(lock_path, owner_pids=owner_pids)
            if time.monotonic() >= deadline or not cls.lock_held(lock_path, owner_pids=owner_pids):
                return False
            time.sleep(SCHEDULER_POLL_S)

    @classmethod
    def _timer_window(cls, unit_dir: Path) -> str | None:
        timer_path = unit_dir / f"{UNIT}.timer"
        if not timer_path.is_file():
            return None
        try:
            text = timer_path.read_text(encoding="utf-8")
        except OSError:
            return None
        for line in text.splitlines():
            if line.startswith(WINDOW_MARKER):
                candidate = line[len(WINDOW_MARKER) :].strip()
                with contextlib.suppress(ValueError):
                    NightShiftSettings.parse_window(candidate)
                    return candidate
        return NightShiftSettings().window

    @classmethod
    def _timer_state(cls) -> str:
        res = NightShiftScheduler.systemctl(["is-enabled", f"{UNIT}.timer"])
        verdict = (res.stdout or "").strip().lower()
        if not (res.stderr or "").strip():
            if verdict in ENABLED_TIMER_STATES and res.returncode == 0:
                return verdict
            if verdict in DISABLED_TIMER_STATES and res.returncode in (0, 1):
                return verdict
        detail = (res.stderr or verdict or f"exit {res.returncode}").strip()
        raise OSError(f"could not confirm ragon-night.timer enablement: {detail}")

    @classmethod
    def _save_cutover(cls, path: Path, unit_dir: Path) -> dict[str, Any]:
        state = cls._timer_state()
        timer = unit_dir / f"{UNIT}.timer"
        window = cls._timer_window(unit_dir)
        if window is None:
            raise OSError(f"could not read {timer.name}")
        units = {}
        for unit in (timer, unit_dir / f"{UNIT}.service"):
            if unit.is_symlink():
                units[unit.name] = {"link": str(unit.readlink())}
            elif unit.exists():
                units[unit.name] = {"bytes": unit.read_bytes().hex()}
        recovery = {"window": window, "timer_state": state, "units": units}
        NightShiftAutomations.atomic_write_bytes(path, json.dumps(recovery).encode("utf-8"))
        # The journal must survive a crash before either unit can be removed.
        if hasattr(os, "O_DIRECTORY"):
            fd = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
            try:
                os.fsync(fd)
            finally:
                os.close(fd)
        return recovery

    @classmethod
    def _checked_systemctl(cls, args: list[str]) -> None:
        res = NightShiftScheduler.systemctl(args)
        if res.returncode != 0:
            raise OSError(f"systemctl --user {' '.join(args)}: {res.stderr.strip()}")

    @classmethod
    def _restore_cutover(cls, unit_dir: Path, recovery: dict[str, Any]) -> None:
        for unit in (unit_dir / f"{UNIT}.timer", unit_dir / f"{UNIT}.service"):
            saved = recovery["units"].get(unit.name)
            if saved is None or unit.exists() or unit.is_symlink():
                continue
            if (link := saved.get("link")) is not None:
                unit.symlink_to(link)
            else:
                NightShiftAutomations.atomic_write_bytes(unit, bytes.fromhex(saved["bytes"]))
        cls._checked_systemctl(["daemon-reload"])
        state = recovery["timer_state"]
        if state in ENABLED_TIMER_STATES:
            args = ["enable", "--now"]
            if state == TIMER_ENABLED_RUNTIME:
                args.append("--runtime")
            cls._checked_systemctl([*args, f"{UNIT}.timer"])

    @classmethod
    def _window_for_retry(cls, codex_home: Path, unit_dir: Path) -> str:
        from_timer = cls._timer_window(unit_dir)
        if from_timer:
            return from_timer
        from_auto = NightShiftAutomations.window_from_automation(codex_home)
        return from_auto[1] if from_auto else NightShiftSettings().automation_window

    @classmethod
    def _defer_migration(
        cls, codex_home: Path, unit_dir: Path, *, from_update: bool
    ) -> dict[str, Any]:
        from dreamference.night_shift.night_shift_runner import NightShiftRunner

        now = datetime.now().astimezone()
        window = cls._window_for_retry(codex_home, unit_dir)
        grace = timedelta(seconds=WRAPUP_GRACE_S)
        # The first window end after the grace period began: already past means wrap-up.
        end = NightShiftRunner.window_end(now - grace, None, None, window)
        delay_s = max(RETRY_BUFFER_S, int((end - now).total_seconds()) + RETRY_BUFFER_S)
        # A retry can itself defer again. A new transient unit lets it register while
        # its current unit is still running, without sharing a name with another store.
        args = [
            f"--on-active={delay_s}s",
            f"--unit={RETRY_UNIT}-{uuid4().hex}",
            f"--setenv=CODEX_HOME={codex_home.resolve()}",
            "--",
            NightShiftScheduler.admin_executable(),
            "night",
            "migrate",
        ]
        if from_update:
            args.append("--from-update")
        try:
            registered = cls.systemd_run(args)
        except OSError as error:
            reason = str(error)
        else:
            if registered.returncode == 0:
                cls._say(
                    "⏳ A night run holds runner.lock; migration did nothing. "
                    f"A retry was scheduled in {delay_s}s."
                )
                return {"ok": True, "status": "deferred", "retry_after_s": delay_s}
            reason = registered.stderr.strip() or f"systemd-run exited {registered.returncode}"
        cls._say(f"❌ A night run holds runner.lock; no retry was scheduled: {reason}")
        return {"ok": False, "status": "failed", "reason": reason}

    @classmethod
    def _manifest_path(cls, night_dir: Path) -> Path:
        return night_dir / MIGRATION_FILE

    @classmethod
    def _read_manifest(cls, night_dir: Path) -> dict[str, Any] | None:
        return NightShiftAutomations._read_json_dict(cls._manifest_path(night_dir))

    @classmethod
    def _write_manifest(cls, night_dir: Path, data: dict[str, Any]) -> None:
        NightShiftAutomations.atomic_write_bytes(
            cls._manifest_path(night_dir),
            (json.dumps(data, indent=2) + "\n").encode("utf-8"),
        )

    @classmethod
    def _cadence_param(cls, template: dict[str, Any]) -> str | int | list[str] | None:
        cadence = str(template.get("cadence", DAILY))
        if cadence == WEEKLY:
            val = template.get("weekday")
            return str(val) if val is not None else None
        if cadence == DAYS:
            days = template.get("days")
            return [str(d) for d in days] if isinstance(days, list) else None
        if cadence == EVERY:
            every = template.get("every")
            return int(every) if isinstance(every, int) and not isinstance(every, bool) else None
        if cadence == MONTHLY:
            day = template.get("day")
            return int(day) if isinstance(day, int) and not isinstance(day, bool) else None
        return None

    @classmethod
    def _resolve_window_plan(
        cls, resolved_home: Path, resolved_night: Path, recovery: dict[str, Any] | None
    ) -> tuple[str, bool, bool, bool]:
        """Returns `(window, had_timer, timer_enabled, target_active)`."""
        prior = cls._read_manifest(resolved_night)
        existing_auto = NightShiftAutomations.window_from_automation(resolved_home)

        if recovery is not None:
            enabled = recovery["timer_state"] in ENABLED_TIMER_STATES
            return str(recovery["window"]), True, enabled, enabled
        if prior is not None:
            window = (
                existing_auto[1]
                if existing_auto
                else str(prior.get("window") or NightShiftSettings().automation_window)
            )
            enabled = bool(prior.get("timer_enabled", False))
            active = existing_auto[0] == STATUS_ACTIVE if existing_auto else enabled
            return window, bool(prior.get("had_timer", False)), enabled, active
        if existing_auto is not None:
            is_on = existing_auto[0] == STATUS_ACTIVE
            return existing_auto[1], False, is_on, is_on
        return NightShiftSettings().automation_window, False, False, False

    @staticmethod
    def _is_active_template_automation(
        existing: tuple[dict[str, Any], dict[str, Any]] | None,
    ) -> bool:
        return (
            existing is not None
            and existing[1].get("kind") == KIND_NIGHT
            and existing[1].get("role") == ROLE_TEMPLATE
            and existing[0].get("status") == STATUS_ACTIVE
        )

    @classmethod
    def _migrate_one_template_file(
        cls,
        path: Path,
        codex_home: Path,
        window: str,
        now: datetime | None,
        rollback_log: list[tuple[str, str | None, Path, Path]],
    ) -> tuple[str | None, bool]:
        template = json.loads(path.read_text(encoding="utf-8"))
        tid = str(template.get("id", "")) if isinstance(template, dict) else ""
        if not isinstance(template, dict) or not TEMPLATE_ID.match(tid) or path.stem != tid:
            return None, False
        existing = NightShiftAutomations.read_automation(codex_home, tid)
        prior_status = str(existing[0].get("status", "")) if existing is not None else None
        already_active = cls._is_active_template_automation(existing)
        migrated_dir = path.parent / "migrated"
        dest_path = migrated_dir / path.name
        rollback_log.append((tid, prior_status, path, dest_path))
        converted = False
        if not already_active:
            cls._write_migrated_template(codex_home, tid, template, window, now=now)
            converted = True
        migrated_dir.mkdir(parents=True, exist_ok=True)
        path.replace(dest_path)
        return tid, converted

    @classmethod
    def _migrate_templates(
        cls,
        codex_home: Path,
        night_dir: Path,
        window: str,
        now: datetime | None,
        rollback_log: list[tuple[str, str | None, Path, Path]],
    ) -> tuple[list[str], int]:
        recurring_dir = NightShiftRecurring.folder(night_dir)
        if not recurring_dir.is_dir():
            return [], 0
        found_ids: list[str] = []
        converted = 0
        for path in sorted(recurring_dir.glob("r*.json")):
            tid, did_convert = cls._migrate_one_template_file(
                path, codex_home, window, now, rollback_log
            )
            if tid is not None:
                converted += int(did_convert)
                found_ids.append(tid)
        return found_ids, converted

    @classmethod
    def _remove_new_template_dirs(cls, codex_home: Path, tid: str) -> None:
        with contextlib.suppress(OSError), NightShiftAutomations.store_lock(codex_home):
            shutil.rmtree(codex_home / "automations" / tid, ignore_errors=True)
            shutil.rmtree(codex_home / "ragon-automations" / tid, ignore_errors=True)
        shutil.rmtree(codex_home / "automations" / tid, ignore_errors=True)
        shutil.rmtree(codex_home / "ragon-automations" / tid, ignore_errors=True)

    @classmethod
    def _rollback_templates(
        cls,
        codex_home: Path,
        night_dir: Path,
        rollback_log: list[tuple[str, str | None, Path, Path]],
    ) -> None:
        for tid, prior_status, src_path, dest_path in reversed(rollback_log):
            if dest_path.is_file() and not src_path.exists():
                with contextlib.suppress(OSError):
                    dest_path.replace(src_path)
            if prior_status is None:
                cls._remove_new_template_dirs(codex_home, tid)
            elif prior_status != STATUS_ACTIVE:
                with contextlib.suppress(OSError, ValueError):
                    NightShiftAutomations.pause_automation(codex_home, tid)
        migrated_dir = NightShiftRecurring.folder(night_dir) / "migrated"
        with contextlib.suppress(OSError):
            migrated_dir.rmdir()

    @classmethod
    def _cutover_legacy_timer(
        cls,
        codex_home: Path,
        unit_dir: Path,
        window: str,
        *,
        target_active: bool,
        recovery: dict[str, Any] | None,
    ) -> str | None:
        timer_path = unit_dir / f"{UNIT}.timer"
        service_path = unit_dir / f"{UNIT}.service"
        if recovery is None and not service_path.is_file():
            return None
        if not NightShiftAutomations.verify_window_persisted(
            codex_home, window, active=target_active
        ):
            return "verification of night-shift automation failed; keeping ragon-night.timer"
        if recovery is not None and not cls.scheduler_ready(codex_home, require_service=True):
            return "automation scheduler stopped before cutover; keeping ragon-night.timer"
        try:
            if timer_path.exists():
                cls._checked_systemctl(["disable", "--now", f"{UNIT}.timer"])
            timer_path.unlink(missing_ok=True)
            service_path.unlink(missing_ok=True)
            cls._checked_systemctl(["daemon-reload"])
        except OSError as error:
            if recovery is not None:
                try:
                    NightShiftAutomations.pause_window(codex_home)
                    cls._restore_cutover(unit_dir, recovery)
                except (OSError, ValueError) as restore_error:
                    return f"{error}; legacy recovery incomplete: {restore_error}"
            return str(error)
        return None

    @classmethod
    def _prepare_window(
        cls,
        codex_home: Path,
        window: str,
        *,
        target_active: bool,
        had_timer_now: bool,
    ) -> str | None:
        try:
            NightShiftAutomations.write_window(codex_home, window, active=target_active)
        except (OSError, ValueError) as error:
            if had_timer_now:
                with contextlib.suppress(OSError, ValueError):
                    NightShiftAutomations.pause_automation(codex_home, WINDOW_AUTOMATION_ID)
            return f"Migration failed: {error}"
        return None

    @classmethod
    def _migrate_templates_and_manifest(
        cls,
        codex_home: Path,
        night_dir: Path,
        manifest_base: dict[str, Any],
        now: datetime | None,
        window: str,
        cutover: Callable[[], str | None],
    ) -> tuple[int, str | None]:
        prior_manifest = cls._read_manifest(night_dir)
        prior_ids = list(prior_manifest.get("templates", [])) if prior_manifest else []
        rollback_log: list[tuple[str, str | None, Path, Path]] = []
        try:
            new_ids, converted = cls._migrate_templates(
                codex_home, night_dir, window, now, rollback_log
            )
            merged_ids = list(prior_ids)
            for tid in new_ids:
                if tid not in merged_ids:
                    merged_ids.append(tid)
            cls._write_manifest(night_dir, {**manifest_base, "templates": merged_ids})
            if error := cutover():
                raise OSError(error)
        except (OSError, ValueError) as error:
            cls._rollback_templates(codex_home, night_dir, rollback_log)
            with contextlib.suppress(OSError):
                if prior_manifest is None:
                    cls._manifest_path(night_dir).unlink(missing_ok=True)
                else:
                    cls._write_manifest(night_dir, prior_manifest)
            return 0, str(error)
        return converted, None

    @staticmethod
    def _owns_legacy_units(codex_home: Path) -> bool:
        # The shipped legacy service does not set CODEX_HOME for the runner.
        return codex_home.resolve() == Path("~/.ragon").expanduser().resolve()

    @classmethod
    def clear_pending_cutover(cls, codex_home: Path) -> None:
        """Voids a pending legacy cutover journal after the owner settles the schedule.

        Args:
            codex_home: The Codex store directory whose schedule was settled.
        """
        if cls._owns_legacy_units(codex_home):
            (codex_home.resolve() / "night" / PENDING_CUTOVER).unlink(missing_ok=True)

    @classmethod
    def _legacy_store_mismatch(cls) -> dict[str, Any]:
        cls._say("❌ The legacy Night Shift units belong to the default store (~/.ragon).")
        return {"ok": False, "status": "failed", "reason": "legacy store mismatch"}

    @classmethod
    def run_command(cls, *, undo: bool, from_update: bool) -> int:
        """Serializes CLI cutovers and records completion for the Linux updater."""
        if from_update and not NightShiftScheduler._uses_automations():
            return 0
        outcome = cls.undo() if undo else cls.migrate(from_update=from_update)
        return 0 if outcome["ok"] else 1

    @classmethod
    def migrate(
        cls,
        night_dir: Path | None = None,
        codex_home: Path | None = None,
        *,
        now: datetime | None = None,
        from_update: bool = False,
    ) -> dict[str, Any]:
        """Migrates `ragon-night.timer` and `night/recurring/r*.json` to automations (§4.8)."""
        resolved_night = night_dir or NightShiftQueue.night_dir()
        resolved_home = codex_home or NightShiftAutomations.codex_home(resolved_night)
        completed = resolved_night / UPDATE_MIGRATION_DONE
        unit_dir = NightShiftScheduler.unit_dir()
        with NightShiftScheduler.legacy_unit_lock():
            if from_update and completed.is_file():
                return {"ok": True, "status": "already complete"}
            pending = resolved_night / PENDING_CUTOVER
            has_legacy_units = NightShiftScheduler._has_legacy_units()
            if (has_legacy_units or pending.exists()) and not cls._owns_legacy_units(resolved_home):
                return cls._legacy_store_mismatch()
            if (
                from_update
                and not has_legacy_units
                and not pending.exists()
                and not cls._manifest_path(resolved_night).is_file()
                and not any(NightShiftRecurring.folder(resolved_night).glob("r*.json"))
            ):
                return {"ok": True, "status": "nothing to migrate"}
            with NightShiftQueue.runner_lock(resolved_night, "a Night Shift migration") as held:
                if not held:
                    return cls._defer_migration(resolved_home, unit_dir, from_update=from_update)
                return cls._migrate_locked(
                    resolved_night, resolved_home, unit_dir, now, from_update=from_update
                )

    @classmethod
    def _migrate_locked(
        cls,
        resolved_night: Path,
        resolved_home: Path,
        unit_dir: Path,
        now: datetime | None,
        *,
        from_update: bool,
    ) -> dict[str, Any]:
        pending = resolved_night / PENDING_CUTOVER
        has_legacy_units = NightShiftScheduler._has_legacy_units()
        had_timer_now = (unit_dir / f"{UNIT}.timer").is_file()
        existing_auto = NightShiftAutomations.window_from_automation(resolved_home)
        try:
            recovery = cls._read_cutover(pending)
        except ValueError as error:
            return cls._migration_failed(error)
        if (
            from_update
            and recovery is None
            and has_legacy_units
            and (not had_timer_now or (existing_auto and existing_auto[0] == STATUS_PAUSED))
        ):
            cls._say(
                "⚠️ Preserving legacy Night Shift units after an owner rollback "
                "or ambiguous cutover. Use night migrate to retry explicitly."
            )
            return {"ok": True, "status": "preserved legacy units"}

        if (had_timer_now or recovery is not None) and not cls.scheduler_ready(
            resolved_home, require_service=True
        ):
            cls._say(
                "❌ No enabled automation scheduler service is ready; "
                "keeping ragon-night.timer and recurring templates untouched."
            )
            return {"ok": False, "status": "failed", "reason": "scheduler not ready"}

        try:
            if had_timer_now and recovery is None:
                recovery = cls._save_cutover(pending, unit_dir)
            outcome = cls._apply_migration(resolved_night, resolved_home, unit_dir, now, recovery)
            if outcome["status"] == MIGRATED:
                pending.unlink(missing_ok=True)
                NightShiftAutomations.atomic_write_bytes(
                    resolved_night / UPDATE_MIGRATION_DONE, b""
                )
        except (OSError, ValueError) as error:
            return cls._migration_failed(error)
        return outcome

    @classmethod
    def _migration_failed(cls, error: Exception) -> dict[str, Any]:
        cls._say(f"❌ Migration failed: {error}")
        return {"ok": False, "status": "failed", "reason": str(error)}

    @classmethod
    def _read_cutover(cls, path: Path) -> dict[str, Any] | None:
        if not path.exists():
            return None
        recovery = NightShiftAutomations._read_json_dict(path)
        if (
            recovery is None
            or not isinstance(recovery.get("window"), str)
            or not isinstance(recovery.get("units"), dict)
            or str(recovery.get("timer_state")) not in ENABLED_TIMER_STATES | DISABLED_TIMER_STATES
        ):
            raise ValueError("could not read pending legacy Night Shift cutover")
        return recovery

    @classmethod
    def _apply_migration(
        cls,
        resolved_night: Path,
        resolved_home: Path,
        unit_dir: Path,
        now: datetime | None,
        recovery: dict[str, Any] | None,
    ) -> dict[str, Any]:
        window, had_timer, timer_enabled, target_active = cls._resolve_window_plan(
            resolved_home, resolved_night, recovery
        )
        prior_manifest = cls._read_manifest(resolved_night)

        has_legacy_units = NightShiftScheduler._has_legacy_units()
        if (
            recovery is not None
            or has_legacy_units
            or NightShiftAutomations.window_from_automation(resolved_home) is None
        ):
            window_err = cls._prepare_window(
                resolved_home,
                window,
                target_active=target_active,
                had_timer_now=recovery is not None,
            )
            if window_err is not None:
                cls._say(f"❌ {window_err}")
                return {"ok": False, "status": "failed", "reason": window_err}

        manifest_window = (
            prior_manifest.get("window") if prior_manifest and recovery is None else None
        )
        converted, post_err = cls._migrate_templates_and_manifest(
            resolved_home,
            resolved_night,
            {
                "had_timer": had_timer,
                "timer_enabled": timer_enabled,
                "window": manifest_window or window,
            },
            now,
            window,
            lambda: cls._cutover_legacy_timer(
                resolved_home,
                unit_dir,
                window,
                target_active=target_active,
                recovery=recovery,
            ),
        )
        if post_err is not None:
            if recovery is not None:
                with contextlib.suppress(OSError, ValueError):
                    NightShiftAutomations.pause_window(resolved_home)
            cls._say(f"❌ Migration failed: {post_err}")
            return {"ok": False, "status": "failed", "reason": post_err}

        state_word = STATUS_ACTIVE if target_active else "PAUSED"
        cls._say(
            f"✅ Night Shift migrated: window {window} ({state_word}), "
            f"{converted} template(s) converted."
        )
        return {
            "ok": True,
            "status": MIGRATED,
            "window": window,
            "active": target_active,
            "converted_templates": converted,
        }

    @classmethod
    def _write_migrated_template(
        cls,
        codex_home: Path,
        tid: str,
        template: dict[str, Any],
        window: str,
        *,
        now: datetime | None = None,
    ) -> None:
        words = str(template.get("task", "")).strip()
        repo = Path(str(template.get("repo", "")))
        if not words:
            raise ValueError(f"template {tid} has empty task")
        if not repo.is_absolute():
            raise ValueError(f"template {tid} repository {repo} is not absolute")
        best_raw = template.get("best_of")
        best_of = (
            int(best_raw) if isinstance(best_raw, int) and not isinstance(best_raw, bool) else None
        )
        last_raw = template.get("last_queued")
        last_q = (
            str(last_raw) if isinstance(last_raw, str) and ISO_DATE_RE.fullmatch(last_raw) else None
        )
        test_raw = template.get("test")
        clean_test = (
            str(test_raw).strip() if isinstance(test_raw, str) and test_raw.strip() else None
        )
        created_raw = template.get("created")
        created_iso = str(created_raw) if isinstance(created_raw, str) and created_raw else None

        NightShiftAutomations.write_template_record(
            codex_home=codex_home,
            repo=repo,
            words=words,
            cadence=str(template.get("cadence", DAILY)),
            on=cls._cadence_param(template),
            test=clean_test,
            best_of=best_of,
            template_id=tid,
            last_queued=last_q,
            created_iso=created_iso,
            window_override=window,
            now=now,
        )

    @classmethod
    def _restore_one_migrated_file(cls, path: Path, recurring_dir: Path, codex_home: Path) -> str:
        tid = path.stem
        dest = recurring_dir / path.name
        loaded_auto = NightShiftAutomations.read_automation(codex_home, tid)
        sc_last = loaded_auto[1].get("last_queued") if loaded_auto else None
        if isinstance(sc_last, str) and ISO_DATE_RE.fullmatch(sc_last):
            doc = NightShiftAutomations._read_json_dict(path)
            old_last = doc.get("last_queued") if doc is not None else None
            if (
                doc is not None
                and sc_last != old_last
                and (not isinstance(old_last, str) or sc_last > old_last)
            ):
                doc["last_queued"] = sc_last
                NightShiftAutomations.atomic_write_bytes(
                    dest, (json.dumps(doc, indent=2) + "\n").encode("utf-8")
                )
                path.unlink(missing_ok=True)
                return tid
        path.replace(dest)
        return tid

    @classmethod
    def _restore_templates(
        cls, night_dir: Path, codex_home: Path, manifest_ids: list[str]
    ) -> tuple[int, set[str]]:
        recurring_dir = NightShiftRecurring.folder(night_dir)
        migrated_dir = recurring_dir / "migrated"
        paused_ids: set[str] = set(manifest_ids)
        restored = 0
        if migrated_dir.is_dir():
            recurring_dir.mkdir(parents=True, exist_ok=True)
            for path in sorted(migrated_dir.glob("r*.json")):
                tid = cls._restore_one_migrated_file(path, recurring_dir, codex_home)
                paused_ids.add(tid)
                restored += 1
            with contextlib.suppress(OSError):
                migrated_dir.rmdir()
        return restored, paused_ids

    @classmethod
    def _reinstall_timer(cls, window: str, *, timer_enabled: bool) -> str | None:
        try:
            timer_txt, service_txt = NightShiftScheduler.render_units(
                window, NightShiftScheduler.admin_executable()
            )
        except ValueError as error:
            return str(error)
        unit_dir = NightShiftScheduler.unit_dir()
        unit_dir.mkdir(parents=True, exist_ok=True)
        (unit_dir / f"{UNIT}.timer").write_text(timer_txt, encoding="utf-8")
        (unit_dir / f"{UNIT}.service").write_text(service_txt, encoding="utf-8")
        reload_res = NightShiftScheduler.systemctl(["daemon-reload"])
        if reload_res.returncode != 0:
            return f"systemctl --user daemon-reload: {reload_res.stderr.strip()}"
        if timer_enabled:
            enable_res = NightShiftScheduler.systemctl(["enable", "--now", f"{UNIT}.timer"])
            if enable_res.returncode != 0:
                return f"systemctl --user enable --now {UNIT}.timer: {enable_res.stderr.strip()}"
        return None

    @classmethod
    def undo(
        cls,
        night_dir: Path | None = None,
        codex_home: Path | None = None,
    ) -> dict[str, Any]:
        """Reverses `night migrate` (§4.8 step 6): restores templates, pauses automations, reinstalls timer."""
        resolved_night = night_dir or NightShiftQueue.night_dir()
        resolved_home = codex_home or NightShiftAutomations.codex_home(resolved_night)
        with NightShiftScheduler.legacy_unit_lock():
            manifest = cls._read_manifest(resolved_night) or {}
            pending = resolved_night / PENDING_CUTOVER
            if (
                NightShiftScheduler._has_legacy_units()
                or manifest.get("had_timer")
                or pending.exists()
            ) and not cls._owns_legacy_units(resolved_home):
                return cls._legacy_store_mismatch()
            with NightShiftQueue.runner_lock(
                resolved_night, "a Night Shift migration undo"
            ) as held:
                if not held:
                    cls._say(
                        "❌ A night run holds runner.lock; wait until it finishes before --undo."
                    )
                    return {"ok": False, "status": "busy"}
                # Record the owner's decision before undo can restore any legacy files.
                NightShiftAutomations.atomic_write_bytes(
                    resolved_night / UPDATE_MIGRATION_DONE, b"undo\n"
                )
                return cls._undo_locked(resolved_night, resolved_home, manifest)

    @classmethod
    def _undo_locked(
        cls, resolved_night: Path, resolved_home: Path, manifest: dict[str, Any]
    ) -> dict[str, Any]:
        pending = resolved_night / PENDING_CUTOVER
        try:
            recovery = cls._read_cutover(pending)
        except ValueError as error:
            return cls._migration_failed(error)
        from_auto = NightShiftAutomations.window_from_automation(resolved_home)
        auto_on = from_auto is not None and from_auto[0] == STATUS_ACTIVE
        window = str(
            manifest.get("window") or (from_auto[1] if from_auto else NightShiftSettings().window)
        )
        had_timer = bool(manifest.get("had_timer"))
        timer_enabled = bool(manifest.get("timer_enabled", auto_on))

        restored, paused_ids = cls._restore_templates(
            resolved_night, resolved_home, list(manifest.get("templates", []))
        )
        for tid in sorted(paused_ids):
            if TEMPLATE_ID.match(tid):
                NightShiftAutomations.pause_automation(resolved_home, tid)
        NightShiftAutomations.pause_window(resolved_home)

        if recovery is not None:
            try:
                cls._restore_cutover(NightShiftScheduler.unit_dir(), recovery)
                pending.unlink()
            except (OSError, ValueError) as error:
                return cls._migration_failed(error)
            window, had_timer = str(recovery["window"]), True
        elif had_timer:
            err = cls._reinstall_timer(window, timer_enabled=timer_enabled)
            if err is not None:
                cls._say(f"❌ {err}")
                return {"ok": False, "status": "failed", "reason": err}

        cls._manifest_path(resolved_night).unlink(missing_ok=True)
        suffix = f", timer reinstalled ({window})." if had_timer else "."
        cls._say(f"✅ Night Shift migration undone: {restored} template(s) restored{suffix}")
        return {
            "ok": True,
            "status": UNDONE,
            "restored_templates": restored,
            "window": window,
            "timer_reinstalled": had_timer,
        }
