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

from dreamference.config.file_lock import FileLock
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
    def _schedule_retry_after_window(cls, window: str, *, update_home: Path | None = None) -> int:
        from dreamference.night_shift.night_shift_runner import NightShiftRunner

        now = datetime.now().astimezone()
        end = NightShiftRunner.window_end(now, None, None, window)
        delay_s = max(RETRY_BUFFER_S, int((end - now).total_seconds()) + RETRY_BUFFER_S)
        args = [f"--on-active={delay_s}s", f"--unit={RETRY_UNIT}"]
        if update_home is not None:
            args.append(f"--setenv=CODEX_HOME={update_home.resolve()}")
        args.extend([NightShiftScheduler.admin_executable(), "night", "migrate"])
        if update_home is not None:
            args.append("--from-update")
        cls.systemd_run(args)
        return delay_s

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
            window = str(prior.get("window") or NightShiftSettings().window)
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
            else:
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
            with contextlib.suppress(OSError, ValueError):
                NightShiftAutomations.pause_automation(codex_home, WINDOW_AUTOMATION_ID)
            return "verification of night-shift automation failed; keeping ragon-night.timer"
        if had_timer_now and not cls.scheduler_ready(codex_home):
            NightShiftAutomations.pause_window(codex_home)
            return "automation scheduler stopped before cutover; keeping ragon-night.timer"
        stopped = NightShiftScheduler.systemctl(["disable", "--now", f"{UNIT}.timer"])
        if stopped.returncode != 0 and timer_path.is_file():
            NightShiftAutomations.pause_window(codex_home)
            return f"systemctl --user disable --now {UNIT}.timer: {stopped.stderr.strip()}"
        timer_path.unlink(missing_ok=True)
        service_path.unlink(missing_ok=True)
        NightShiftScheduler.systemctl(["daemon-reload"])
        return None

    @classmethod
    def _write_and_cutover_window(
        cls,
        codex_home: Path,
        unit_dir: Path,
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
        return cls._cutover_legacy_timer(
            codex_home,
            unit_dir,
            window,
            target_active=target_active,
            had_timer_now=had_timer_now,
        )

    @classmethod
    def _migrate_templates_and_manifest(
        cls,
        codex_home: Path,
        night_dir: Path,
        manifest_base: dict[str, Any],
        prior_manifest: dict[str, Any] | None,
        now: datetime | None,
    ) -> tuple[int, str | None]:
        prior_ids = list(prior_manifest.get("templates", [])) if prior_manifest else []
        rollback_log: list[tuple[str, str | None, Path, Path]] = []
        window = str(manifest_base["window"])
        try:
            new_ids, converted = cls._migrate_templates(
                codex_home, night_dir, window, now, rollback_log
            )
            merged_ids = list(prior_ids)
            for tid in new_ids:
                if tid not in merged_ids:
                    merged_ids.append(tid)
            cls._write_manifest(night_dir, {**manifest_base, "templates": merged_ids})
        except (OSError, ValueError) as error:
            cls._rollback_templates(codex_home, night_dir, rollback_log)
            if manifest_base.get("had_timer") and prior_manifest is None:
                with contextlib.suppress(OSError):
                    cls._write_manifest(night_dir, {**manifest_base, "templates": prior_ids})
            return 0, str(error)
        return converted, None

    @classmethod
    def run_command(cls, *, undo: bool, from_update: bool) -> int:
        """Serializes CLI cutovers and records completion for the Linux updater."""
        if from_update and not NightShiftScheduler._uses_automations():
            return 0
        night_dir = NightShiftQueue.night_dir()
        completed = night_dir / UPDATE_MIGRATION_DONE
        # Keep completion separate from the undo manifest, which can record partial work and
        # is removed by an explicit undo. A completed cutover makes a later automatic run moot.
        night_dir.mkdir(parents=True, exist_ok=True)
        with (night_dir / ".migration.lock").open("a", encoding="utf-8") as lock:
            FileLock.lock(lock)
            if from_update and completed.is_file():
                return 0
            outcome = (
                cls.undo(night_dir) if undo else cls.migrate(night_dir, from_update=from_update)
            )
            if outcome["status"] == MIGRATED:
                NightShiftAutomations.atomic_write_bytes(completed, b"")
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
        unit_dir = NightShiftScheduler.unit_dir()

        if NightShiftQueue.runner_active(resolved_night):
            delay_s = cls._schedule_retry_after_window(
                cls._window_for_retry(resolved_home, unit_dir),
                update_home=resolved_home if from_update else None,
            )
            cls._say(
                f"⏳ A night run holds runner.lock; migration did nothing and will retry in {delay_s}s."
            )
            return {"ok": True, "status": "deferred", "retry_after_s": delay_s}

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

        window_err = cls._write_and_cutover_window(
            resolved_home,
            unit_dir,
            window,
            target_active=target_active,
            had_timer_now=had_timer_now,
        )
        if window_err is not None:
            cls._say(f"❌ {window_err}")
            return {"ok": False, "status": "failed", "reason": window_err}

        converted, post_err = cls._migrate_templates_and_manifest(
            resolved_home,
            resolved_night,
            {"had_timer": had_timer, "timer_enabled": timer_enabled, "window": window},
            prior_manifest,
            now,
        )
        if post_err is not None:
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
        if NightShiftQueue.runner_active(resolved_night):
            cls._say("❌ A night run holds runner.lock; wait until it finishes before --undo.")
            return {"ok": False, "status": "busy"}

        manifest = cls._read_manifest(resolved_night) or {}
        from_auto = NightShiftAutomations.window_from_automation(resolved_home)
        auto_on = from_auto is not None and from_auto[0] == STATUS_ACTIVE
        window = str(
            manifest.get("window") or (from_auto[1] if from_auto else NightShiftSettings().window)
        )
        had_timer = bool(manifest.get("had_timer", auto_on))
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
            "status": "undone",
            "restored_templates": restored,
            "window": window,
            "timer_reinstalled": had_timer,
        }
