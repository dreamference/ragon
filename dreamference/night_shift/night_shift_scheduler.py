"""The systemd user timer that starts the night run, `ragon-admin night enable|disable|status`.

(specs/DREAMFERENCE_RAGON_NIGHT_SHIFT.md §5.1)

A user service has neither `~/.local/bin` nor the virtualenv on its PATH, so the unit names
`ragon-admin` by its absolute path and sets a PATH that reaches `ragon-search`, `ragon-fetch`
and Cargo for the agent's shell. Without lingering, a user timer stops at logout; `enable` says so.
"""

import contextlib
import getpass
import shutil
import subprocess
import sys
from collections.abc import Callable, Iterator
from datetime import UTC, datetime
from pathlib import Path
from typing import Final

from dreamference.config.file_lock import FileLock
from dreamference.config.unit_log_directives import UnitLogDirectives
from dreamference.night_shift.night_shift_automations import (
    STATUS_ACTIVE,
    WINDOW_AUTOMATION_ID,
    NightShiftAutomations,
)
from dreamference.night_shift.night_shift_queue import NightShiftQueue
from dreamference.night_shift.night_shift_settings import NightShiftSettings

UNIT: Final[str] = "ragon-night"
LINUX_PLATFORM: Final[str] = "linux"
TIMER_ON: Final[str] = "on"
TIMER_OFF: Final[str] = "off"
TIMER_UNSUPPORTED: Final[str] = "unsupported"

# The comment line the launcher reads to show the enabled window in `/night list`.
WINDOW_MARKER: Final[str] = "# Night Shift window: "

# Characters that force a unit word into double quotes, besides whitespace.
UNIT_QUOTED_CHARS: Final[str] = "\"'\\"


# What `loginctl show-user -p Linger --value` prints while lingering is on.
LINGER_ON: Final[str] = "yes"


def _say(text: str) -> None:
    sys.stdout.write(text + "\n")


class NightShiftScheduler:
    """Installs, removes and reports the `ragon-night` timer."""

    # Seam: tests replace it so nothing in the suite talks to the real systemd.
    systemctl: Callable[[list[str]], subprocess.CompletedProcess] = staticmethod(
        lambda args: subprocess.run(["systemctl", "--user", *args], capture_output=True, text=True)
    )

    @classmethod
    def unit_dir(cls) -> Path:
        """Path: `~/.config/systemd/user`.

        Returns:
            Path: the directory.
        """
        return Path("~/.config/systemd/user").expanduser()

    @classmethod
    @contextlib.contextmanager
    def legacy_unit_lock(cls) -> Iterator[None]:
        """Serializes changes to this user's units across Night Shift stores."""
        directory = cls.unit_dir()
        directory.mkdir(parents=True, exist_ok=True)
        with (directory / ".ragon-night.lock").open("a", encoding="utf-8") as lock:
            FileLock.lock(lock)
            yield

    @classmethod
    def admin_executable(cls) -> str:
        """Absolute path of this environment's `ragon-admin`.

        Returns:
            str: the path.
        """
        candidate = Path(sys.executable).parent / "ragon-admin"
        return (
            str(candidate)
            if candidate.exists()
            else (shutil.which("ragon-admin") or str(candidate))
        )

    @classmethod
    def render_units(cls, window: str, admin: str) -> tuple:
        """Renders the timer and service.

        Args:
            window: `HH:MM-HH:MM`.
            admin: The absolute path of `ragon-admin`.

        Returns:
            tuple: (timer text, service text).
        """
        start, end = NightShiftSettings.parse_window(window)
        home = str(Path("~").expanduser())
        path = ":".join(
            [
                f"{home}/.local/bin",
                f"{home}/.cargo/bin",
                str(Path(admin).parent),
                "/usr/local/bin",
                "/usr/bin",
                "/bin",
            ]
        )
        timer = (
            f"{WINDOW_MARKER}{window}\n"
            "[Unit]\nDescription=Ragon Night Shift window\n\n"
            f"[Timer]\nOnCalendar=*-*-* {start:%H:%M}:00\nPersistent=false\nUnit={UNIT}.service\n\n"
            "[Install]\nWantedBy=timers.target\n"
        )
        service = (
            "[Unit]\nDescription=Ragon Night Shift run\n\n"
            "[Service]\n"
            + UnitLogDirectives.block("night")
            + "Type=oneshot\n"
            + (
                f"Environment={cls._unit_word('PATH=' + path)}\n"
                f"WorkingDirectory={home.replace('%', '%%')}\n"
                f"ExecStart={cls._unit_word(admin)} night run --until {end:%H:%M}\n"
            )
        )
        return timer, service

    @classmethod
    def _unit_word(cls, text: str) -> str:
        """One word of a unit's ExecStart= or Environment= line, quoted and `%`-escaped.

        systemd splits those lines on whitespace unless quoted and expands `%` specifiers in them.

        Args:
            text: The word.

        Returns:
            str: `text` with `%` doubled, quoted when it holds whitespace, a quote or a backslash.
        """
        text = text.replace("%", "%%")
        if not any(char.isspace() or char in UNIT_QUOTED_CHARS for char in text):
            return text
        return '"' + text.replace("\\", "\\\\").replace('"', '\\"') + '"'

    @classmethod
    def _uses_automations(cls) -> bool:
        """Whether this platform schedules Night Shift through `night-shift` automation (§4.8)."""
        return sys.platform == LINUX_PLATFORM

    @classmethod
    def is_enabled(cls) -> bool:
        """Whether Night Shift is enabled (active `night-shift` automation or legacy timer)."""
        if cls._uses_automations():
            codex_home = NightShiftAutomations.codex_home()
            auto = NightShiftAutomations.window_from_automation(codex_home)
            if auto is not None and auto[0] == STATUS_ACTIVE:
                return True
        return (cls.unit_dir() / f"{UNIT}.timer").exists()

    @classmethod
    def configured_window(cls) -> str:
        """Returns the active Night Shift window, falling back to `[night] window`."""
        if cls._uses_automations():
            codex_home = NightShiftAutomations.codex_home()
            auto = NightShiftAutomations.window_from_automation(codex_home)
            if auto is not None:
                return auto[1]
        timer_path = cls.unit_dir() / f"{UNIT}.timer"
        if timer_path.exists():
            for line in timer_path.read_text(encoding="utf-8").splitlines():
                if line.startswith(WINDOW_MARKER):
                    return line[len(WINDOW_MARKER) :].strip()
        return NightShiftSettings().window

    @classmethod
    def _scheduled_due_from_state(cls, state_path: Path) -> int | None:
        data = NightShiftAutomations._read_json_dict(state_path)
        next_map = data.get("next_due_ms") if data is not None else None
        if not isinstance(next_map, dict):
            return None
        due_ms = next_map.get(WINDOW_AUTOMATION_ID)
        return due_ms if isinstance(due_ms, int) and not isinstance(due_ms, bool) else None

    @classmethod
    def _next_automation_run(cls, codex_home: Path, window: str) -> str:
        due_ms = cls._scheduled_due_from_state(codex_home / "ragon-automations" / "scheduler.json")
        if due_ms is not None:
            dt = datetime.fromtimestamp(due_ms / 1000.0, tz=UTC)
            return dt.strftime("%a %Y-%m-%d %H:%M:%S UTC")
        start, _ = NightShiftSettings.parse_window(window)
        due = NightShiftSettings.next_local_time(
            datetime.now().astimezone(), start.hour, start.minute
        )
        return due.astimezone(UTC).strftime("%a %Y-%m-%d %H:%M:%S UTC")

    @classmethod
    def _remove_legacy_timer_if_present(cls) -> bool:
        timer_file = cls.unit_dir() / f"{UNIT}.timer"
        service_file = cls.unit_dir() / f"{UNIT}.service"
        if not timer_file.exists() and not service_file.exists():
            return True
        stopped = cls.systemctl(["disable", "--now", f"{UNIT}.timer"])
        if stopped.returncode != 0 and timer_file.exists():
            _say(f"❌ systemctl --user disable --now {UNIT}.timer: {stopped.stderr.strip()}")
            return False
        timer_file.unlink(missing_ok=True)
        service_file.unlink(missing_ok=True)
        cls.systemctl(["daemon-reload"])
        return True

    @classmethod
    def _has_legacy_units(cls) -> bool:
        unit_dir = cls.unit_dir()
        return (unit_dir / f"{UNIT}.timer").exists() or (unit_dir / f"{UNIT}.service").exists()

    @classmethod
    def _restore_paused_window(cls, codex_home: Path, prior: tuple[str, str] | None) -> None:
        with contextlib.suppress(OSError, ValueError):
            if prior is not None:
                NightShiftAutomations.write_window(codex_home, prior[1], active=False)
                return
            if NightShiftAutomations.pause_window(codex_home):
                return
        with contextlib.suppress(OSError, ValueError):
            NightShiftAutomations.pause_automation(codex_home, WINDOW_AUTOMATION_ID)

    @classmethod
    def _cutover_legacy_units_on_enable(
        cls, codex_home: Path, window: str, prior: tuple[str, str] | None
    ) -> bool:
        from dreamference.night_shift.night_shift_migrate import NightShiftMigrate

        timer_file = cls.unit_dir() / f"{UNIT}.timer"
        service_file = cls.unit_dir() / f"{UNIT}.service"
        if not NightShiftAutomations.verify_window_persisted(codex_home, window, active=True):
            cls._restore_paused_window(codex_home, prior)
            _say(
                "❌ Verification of night-shift automation failed; keeping ragon-night.timer "
                "(check scheduler readiness and run ragon-admin night migrate)."
            )
            return False
        if not NightShiftMigrate.scheduler_ready(codex_home):
            cls._restore_paused_window(codex_home, prior)
            _say(
                "❌ Automation scheduler is not ready (.scheduler.lock / scheduler.json); "
                "keeping ragon-night.timer. Start the scheduler (ragon web or ragon automations "
                "enable) and run ragon-admin night migrate."
            )
            return False
        stopped = cls.systemctl(["disable", "--now", f"{UNIT}.timer"])
        if stopped.returncode != 0 and timer_file.exists():
            cls._restore_paused_window(codex_home, prior)
            _say(
                f"❌ systemctl --user disable --now {UNIT}.timer: {stopped.stderr.strip()} "
                "(keeping ragon-night.timer; check scheduler readiness or run ragon-admin night migrate)"
            )
            return False
        timer_file.unlink(missing_ok=True)
        service_file.unlink(missing_ok=True)
        cls.systemctl(["daemon-reload"])
        return True

    @classmethod
    def _void_pending_cutover(cls, codex_home: Path) -> bool:
        from dreamference.night_shift.night_shift_migrate import NightShiftMigrate

        try:
            NightShiftMigrate.clear_pending_cutover(codex_home)
        except OSError as error:
            _say(f"❌ {error}")
            return False
        return True

    @classmethod
    def _settle_enable_cutover(
        cls,
        codex_home: Path,
        window: str,
        prior: tuple[str, str] | None,
        *,
        has_legacy: bool,
    ) -> bool:
        if has_legacy and not cls._cutover_legacy_units_on_enable(codex_home, window, prior):
            return False
        return cls._void_pending_cutover(codex_home)

    @classmethod
    def _warn_post_enable_linux(cls, codex_home: Path, *, had_legacy: bool) -> None:
        from dreamference.night_shift.night_shift_migrate import NightShiftMigrate

        if not had_legacy and not NightShiftMigrate.scheduler_ready(codex_home):
            _say(
                "⚠️  Automation scheduler is not running, so Night Shift will not fire until you "
                "start ragon web."
            )
        if not cls.lingering():
            _say(
                "⚠️  Lingering is off for this user, so the scheduler only fires while you are logged in.\n"
                f"   To run it after logout: sudo loginctl enable-linger {getpass.getuser()}"
            )

    @classmethod
    def _enable_linux(cls, window: str) -> bool:
        try:
            NightShiftSettings.parse_window(window)
        except ValueError as error:
            _say(f"❌ {error}")
            return False

        has_legacy = cls._has_legacy_units()
        if has_legacy and NightShiftQueue.runner_active(NightShiftQueue.night_dir()):
            _say(
                "❌ A night run holds runner.lock; keeping ragon-night.timer. "
                "Wait until the run finishes or run ragon-admin night migrate."
            )
            return False

        codex_home = NightShiftAutomations.codex_home()
        prior = NightShiftAutomations.window_from_automation(codex_home) if has_legacy else None
        try:
            NightShiftAutomations.write_window(codex_home, window, active=True)
        except (OSError, ValueError) as error:
            if has_legacy:
                cls._restore_paused_window(codex_home, prior)
                _say(
                    f"❌ {error} (keeping ragon-night.timer; "
                    "check scheduler readiness and run ragon-admin night migrate)"
                )
            else:
                _say(f"❌ {error}")
            return False

        if not cls._settle_enable_cutover(codex_home, window, prior, has_legacy=has_legacy):
            return False

        _say(f"✅ Night Shift enabled: {window} every night.")
        cls._warn_post_enable_linux(codex_home, had_legacy=has_legacy)
        return True

    @classmethod
    def _disable_linux(cls) -> bool:
        codex_home = NightShiftAutomations.codex_home()
        try:
            NightShiftAutomations.pause_window(codex_home)
        except OSError as error:
            _say(f"❌ {error}")
            return False
        if not cls._remove_legacy_timer_if_present():
            return False
        if not cls._void_pending_cutover(codex_home):
            return False
        _say("✅ Night Shift disabled.")
        return True

    @classmethod
    def enable(cls, window: str | None = None) -> bool:
        """Enables the Night Shift window (`night-shift` automation on Linux, timer elsewhere).

        Args:
            window: `HH:MM-HH:MM`, or `None` to use the active/configured default window.

        Returns:
            bool: True on success.
        """
        if cls._uses_automations():
            with cls.legacy_unit_lock():
                if window is None:
                    window = (
                        NightShiftAutomations.saved_window(NightShiftAutomations.codex_home())
                        or NightShiftSettings().window
                    )
                return cls._enable_linux(window)

        if window is None:
            marker = NightShiftAutomations._read_timer_marker(cls.unit_dir() / f"{UNIT}.timer")
            window = marker or NightShiftSettings().window
        try:
            timer, service = cls.render_units(window, cls.admin_executable())
        except ValueError as error:
            _say(f"❌ {error}")
            return False
        directory = cls.unit_dir()
        directory.mkdir(parents=True, exist_ok=True)
        (directory / f"{UNIT}.timer").write_text(timer)
        (directory / f"{UNIT}.service").write_text(service)
        for args in (["daemon-reload"], ["enable", "--now", f"{UNIT}.timer"]):
            result = cls.systemctl(args)
            if result.returncode != 0:
                _say(f"❌ systemctl --user {' '.join(args)}: {result.stderr.strip()}")
                return False
        _say(f"✅ Night Shift enabled: {window} every night.")
        if not cls.lingering():
            _say(
                "⚠️  Lingering is off for this user, so the timer only fires while you are logged in.\n"
                f"   To run it after logout: sudo loginctl enable-linger {getpass.getuser()}"
            )
        return True

    @classmethod
    def disable(cls) -> bool:
        """Pauses `night-shift` on Linux and stops any legacy `ragon-night` timer.

        Returns:
            bool: True on success; False, with the unit files kept, when a legacy timer could not be stopped.
        """
        if cls._uses_automations():
            with cls.legacy_unit_lock():
                return cls._disable_linux()

        stopped = cls.systemctl(["disable", "--now", f"{UNIT}.timer"])
        disabled = stopped.returncode == 0 or not (cls.unit_dir() / f"{UNIT}.timer").exists()
        if disabled:
            for suffix in ("timer", "service"):
                path = cls.unit_dir() / f"{UNIT}.{suffix}"
                if path.exists():
                    path.unlink()
            cls.systemctl(["daemon-reload"])
        _say(
            "✅ Night Shift disabled."
            if disabled
            else f"❌ systemctl --user disable --now {UNIT}.timer: {stopped.stderr.strip()}"
        )
        return disabled

    @classmethod
    def status(cls) -> str:
        """Describes the Night Shift schedule, the window and the queue of every repository.

        Returns:
            str: Lines to print.
        """
        timer_path = cls.unit_dir() / f"{UNIT}.timer"
        lines = []
        shown_auto = False
        if cls._uses_automations():
            codex_home = NightShiftAutomations.codex_home()
            auto = NightShiftAutomations.window_from_automation(codex_home)
            if auto is not None and auto[0] == STATUS_ACTIVE:
                window = auto[1]
                lines.append(f"Timer: enabled, window {window}")
                lines.append(f"Next: {cls._next_automation_run(codex_home, window)}")
                shown_auto = True
        if not shown_auto:
            if timer_path.exists():
                window = next(
                    (
                        line[len(WINDOW_MARKER) :]
                        for line in timer_path.read_text().splitlines()
                        if line.startswith(WINDOW_MARKER)
                    ),
                    "?",
                )
                next_run = cls.systemctl(
                    ["list-timers", f"{UNIT}.timer", "--no-legend"]
                ).stdout.strip()
                lines.append(f"Timer: enabled, window {window}")
                if next_run:
                    lines.append(f"Next: {next_run.split('  ')[0]}")
            else:
                lines.append("Timer: not enabled (ragon-admin night enable --window 01:00-07:00)")
        if NightShiftQueue.runner_active():
            lines.append("A night run is in progress.")
        by_repo = cls._queue_counts()
        if not by_repo:
            lines.append("Queue: empty")
        for repo, counts in by_repo.items():
            lines.append(
                f"{repo}: "
                + ", ".join(f"{count} {status}" for status, count in sorted(counts.items()))
            )
        return "\n".join(lines)

    @classmethod
    def _queue_counts(cls) -> dict[str, dict[str, int]]:
        tasks = NightShiftQueue.tasks(NightShiftQueue.night_dir())
        by_repo: dict[str, dict[str, int]] = {}
        for task in tasks:
            counts = by_repo.setdefault(task.get("repo", "?"), {})
            counts[task.get("status", "?")] = counts.get(task.get("status", "?"), 0) + 1
        return by_repo

    @classmethod
    def status_json(cls) -> dict[str, object]:
        """Describes Night Shift's timer state, window and queue counts as JSON-serializable data.

        Returns:
            dict[str, object]: `timer` (`"on"`, `"off"` or `"unsupported"`), `window`
            (`"HH:MM-HH:MM"` or None), `running` (bool) and `queue` (per-repo task status counts).
        """
        if sys.platform != LINUX_PLATFORM:
            return {
                "timer": TIMER_UNSUPPORTED,
                "window": None,
                "running": False,
                "queue": cls._queue_counts(),
            }
        timer = TIMER_OFF
        window: str | None = None
        if cls._uses_automations():
            codex_home = NightShiftAutomations.codex_home()
            auto = NightShiftAutomations.window_from_automation(codex_home)
            if auto is not None and auto[0] == STATUS_ACTIVE:
                timer = TIMER_ON
                window = auto[1]
        if timer != TIMER_ON:
            timer_path = cls.unit_dir() / f"{UNIT}.timer"
            if timer_path.exists():
                timer = TIMER_ON
                raw_window = next(
                    (
                        line[len(WINDOW_MARKER) :].strip()
                        for line in timer_path.read_text(encoding="utf-8").splitlines()
                        if line.startswith(WINDOW_MARKER)
                    ),
                    "",
                )
                try:
                    NightShiftSettings.parse_window(raw_window)
                    window = raw_window
                except ValueError:
                    window = None
        return {
            "timer": timer,
            "window": window,
            "running": bool(NightShiftQueue.runner_active()),
            "queue": cls._queue_counts(),
        }

    @classmethod
    def lingering(cls) -> bool:
        """Whether systemd keeps this user's services running after logout.

        Returns:
            bool: True if lingering is on.
        """
        try:
            result = subprocess.run(
                ["loginctl", "show-user", getpass.getuser(), "-p", "Linger", "--value"],
                capture_output=True,
                text=True,
                timeout=10,
            )
        except (OSError, subprocess.SubprocessError):
            return False
        return result.stdout.strip() == LINGER_ON
