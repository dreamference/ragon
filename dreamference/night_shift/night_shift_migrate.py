"""Lossless Night Shift migration to scheduled automations and `--undo` (AUTOMATIONS §4.8, §6.3, §9).

`ragon-admin night migrate` converts `ragon-night.timer` into the `night-shift` window automation
and `night/recurring/r*.json` templates into `role = "template"` automations without touching
`night/tasks/`. When `runner.lock` is held, migration touches nothing and schedules a retry after
the window closes. Removing `ragon-night.timer` is gated on verified `night-shift` + sidecar
persistence and active scheduler readiness (`.scheduler.lock` held and fresh `scheduler.json`).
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
from datetime import datetime
from pathlib import Path
from typing import Any, Final
from uuid import uuid4

from dreamference.night_shift.night_shift_automations import (
    ISO_DATE_RE,
    KIND_NIGHT,
    ROLE_TEMPLATE,
    STATUS_ACTIVE,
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
UPDATE_MIGRATION_DONE: Final[str] = ".update-migration-done"
MIGRATED: Final[str] = "migrated"
UNDONE: Final[str] = "undone"
RETRY_UNIT: Final[str] = "ragon-night-migrate-retry"
SCHEDULER_STALE_MS: Final[int] = 60_000
SCHEDULER_WAIT_S: Final[float] = 1.5
SCHEDULER_POLL_S: Final[float] = 0.05
RETRY_BUFFER_S: Final[int] = 60
DISABLED_TIMER_STATES: Final[frozenset[str]] = frozenset(
    {"disabled", "masked", "static", "indirect"}
)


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
    def lock_held(cls, lock_path: Path) -> bool:
        """Checks `/proc/locks` for an active flock on `lock_path` without taking the lock."""
        try:
            st = lock_path.stat()
            locks_text = Path("/proc/locks").read_text(encoding="utf-8")
        except OSError:
            return False
        key = f"{os.major(st.st_dev):02x}:{os.minor(st.st_dev):02x}:{st.st_ino}".lower()
        return any(
            any(field.lower() == key for field in line.split()) for line in locks_text.splitlines()
        )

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

    @classmethod
    def scheduler_ready(cls, codex_home: Path) -> bool:
        """Verifies an active scheduler holds `.scheduler.lock` and has written a fresh `scheduler.json`."""
        sidecars = codex_home / "ragon-automations"
        lock_path = sidecars / ".scheduler.lock"
        state_path = sidecars / "scheduler.json"
        if not cls.lock_held(lock_path):
            return False
        deadline = time.monotonic() + SCHEDULER_WAIT_S
        while True:
            if cls._state_has_fresh_tick(state_path):
                return cls.lock_held(lock_path)
            if time.monotonic() >= deadline or not cls.lock_held(lock_path):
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
    def _timer_is_enabled(cls, unit_dir: Path) -> bool:
        if not (unit_dir / f"{UNIT}.timer").is_file():
            return False
        res = NightShiftScheduler.systemctl(["is-enabled", f"{UNIT}.timer"])
        verdict = (res.stdout or "").strip().lower()
        if verdict in DISABLED_TIMER_STATES:
            return False
        return res.returncode == 0

    @classmethod
    def _window_for_retry(cls, codex_home: Path, unit_dir: Path) -> str:
        from_timer = cls._timer_window(unit_dir)
        if from_timer:
            return from_timer
        from_auto = NightShiftAutomations.window_from_automation(codex_home)
        return from_auto[1] if from_auto else NightShiftSettings().window

    @classmethod
    def _defer_migration(
        cls, codex_home: Path, unit_dir: Path, *, from_update: bool
    ) -> dict[str, Any]:
        from dreamference.night_shift.night_shift_runner import NightShiftRunner

        now = datetime.now().astimezone()
        window = cls._window_for_retry(codex_home, unit_dir)
        end = NightShiftRunner.window_end(now, None, None, window)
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
        cls, resolved_home: Path, resolved_night: Path, unit_dir: Path
    ) -> tuple[str, bool, bool, bool]:
        """Returns `(window, had_timer, timer_enabled, target_active)`."""
        had_timer_now = (unit_dir / f"{UNIT}.timer").is_file()
        prior = cls._read_manifest(resolved_night)
        existing_auto = NightShiftAutomations.window_from_automation(resolved_home)

        if had_timer_now:
            window = cls._timer_window(unit_dir) or NightShiftSettings().window
            enabled = cls._timer_is_enabled(unit_dir)
            return window, True, enabled, enabled
        if prior is not None:
            window = (
                existing_auto[1]
                if existing_auto
                else str(prior.get("window") or NightShiftSettings().window)
            )
            enabled = bool(prior.get("timer_enabled", False))
            active = existing_auto[0] == STATUS_ACTIVE if existing_auto else enabled
            return window, bool(prior.get("had_timer", False)), enabled, active
        if existing_auto is not None:
            is_on = existing_auto[0] == STATUS_ACTIVE
            return existing_auto[1], False, is_on, is_on
        return NightShiftSettings().window, False, False, False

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
        had_timer_now: bool,
    ) -> str | None:
        timer_path = unit_dir / f"{UNIT}.timer"
        service_path = unit_dir / f"{UNIT}.service"
        if not had_timer_now and not service_path.is_file():
            return None
        if not NightShiftAutomations.verify_window_persisted(
            codex_home, window, active=target_active
        ):
            return "verification of night-shift automation failed; keeping ragon-night.timer"
        if had_timer_now and not cls.scheduler_ready(codex_home):
            return "automation scheduler stopped before cutover; keeping ragon-night.timer"
        stopped = NightShiftScheduler.systemctl(["disable", "--now", f"{UNIT}.timer"])
        if stopped.returncode != 0 and timer_path.is_file():
            return f"systemctl --user disable --now {UNIT}.timer: {stopped.stderr.strip()}"
        timer_path.unlink(missing_ok=True)
        service_path.unlink(missing_ok=True)
        NightShiftScheduler.systemctl(["daemon-reload"])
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
            has_legacy_units = NightShiftScheduler._has_legacy_units()
            if has_legacy_units and not cls._owns_legacy_units(resolved_home):
                return cls._legacy_store_mismatch()
            if (
                from_update
                and not has_legacy_units
                and not cls._manifest_path(resolved_night).is_file()
                and not any(NightShiftRecurring.folder(resolved_night).glob("r*.json"))
            ):
                return {"ok": True, "status": "nothing to migrate"}
            with NightShiftQueue.runner_lock(resolved_night, "a Night Shift migration") as held:
                if not held:
                    return cls._defer_migration(resolved_home, unit_dir, from_update=from_update)
                outcome = cls._migrate_locked(resolved_night, resolved_home, unit_dir, now)
                if outcome["status"] == MIGRATED:
                    NightShiftAutomations.atomic_write_bytes(completed, b"")
                return outcome

    @classmethod
    def _migrate_locked(
        cls, resolved_night: Path, resolved_home: Path, unit_dir: Path, now: datetime | None
    ) -> dict[str, Any]:
        had_timer_now = (unit_dir / f"{UNIT}.timer").is_file()
        if had_timer_now and not cls.scheduler_ready(resolved_home):
            cls._say(
                "❌ Automation scheduler is not ready (.scheduler.lock / scheduler.json); "
                "keeping ragon-night.timer and recurring templates untouched."
            )
            return {"ok": False, "status": "failed", "reason": "scheduler not ready"}

        window, had_timer, timer_enabled, target_active = cls._resolve_window_plan(
            resolved_home, resolved_night, unit_dir
        )
        prior_manifest = cls._read_manifest(resolved_night)

        has_legacy_units = NightShiftScheduler._has_legacy_units()
        if has_legacy_units or NightShiftAutomations.window_from_automation(resolved_home) is None:
            window_err = cls._prepare_window(
                resolved_home, window, target_active=target_active, had_timer_now=had_timer_now
            )
            if window_err is not None:
                cls._say(f"❌ {window_err}")
                return {"ok": False, "status": "failed", "reason": window_err}

        manifest_window = (
            prior_manifest.get("window") if prior_manifest and not had_timer_now else None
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
                had_timer_now=had_timer_now,
            ),
        )
        if post_err is not None:
            if had_timer_now:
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
            if (
                NightShiftScheduler._has_legacy_units() or manifest.get("had_timer")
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

        if had_timer:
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
