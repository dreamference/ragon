"""The primary's daily renewal of the cluster's certificates (FRONTDOOR R35).

A certificate that ran out would stop the link to a node. So a user timer renews each one 60 days
before its end, and a run that leaves one within 30 days of its end fails, which starts the alert
unit.

A renewal by a wrong clock would replace what works. So each look writes down its time, and one
that reads an earlier time than the last renews nothing (specs/DREAMFERENCE_CERTIFICATES.md CR-14).
"""

import contextlib
import json
import time
from collections.abc import Iterator
from datetime import UTC, datetime
from typing import Any, ClassVar, Final

from dreamference.config.file_lock import FileLock
from dreamference.config.unit_log_directives import UnitLogDirectives
from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.node_monitor_service import NodeMonitorService

NAME: Final[str] = "ragon-cluster-certificates"
SERVICE_UNIT: Final[str] = f"{NAME}.service"
ALERT_UNIT: Final[str] = f"{NAME}-alert.service"
TIMER_UNIT: Final[str] = f"{NAME}.timer"
HEADER: Final[str] = "# Written by `ragon-admin node certificates` (FRONTDOOR R35).\n"
RECORD: Final[str] = "renewal.json"
# No right clock reads an earlier time than this release was made: 2027-01-02, 00:00 UTC.
BUILT: Final[float] = 1798848000.0
YEAR_3000: Final[float] = 32503680000.0  # A later look is a damaged record.
# A clock that is set right by less than this was not wrong.
SLACK_S: Final[int] = 3600
# Looks closer together than this are one: a start and the daily run beside it.
SECOND_LOOK_S: Final[int] = 6 * 3600
BEFORE_BUILD: Final[str] = (
    "the clock of this machine says {now}, which is before this release was made ({then}). "
    "Nothing is renewed until the clock is right"
)
BEFORE_LOOK: Final[str] = (
    "the clock of this machine says {now}, which is before the last renewal look ({then}). "
    "Nothing is renewed at this look; check the clock"
)


class ClusterCertificateTimer:
    """Writes and starts the three user units."""

    timer: ClassVar[str] = TIMER_UNIT

    @classmethod
    def units(cls) -> dict[str, str]:
        """Returns the text of each unit: the renewal, the alert on failure, the timer."""
        service = (
            f"[Service]\n{UnitLogDirectives.block('fleet')}Type=oneshot\nSlice=ragon-batch.slice\n"
        )
        return {
            SERVICE_UNIT: HEADER
            + "[Unit]\nDescription=Ragon cluster: renew the certificates that are due\n"
            + f"OnFailure={ALERT_UNIT}\n\n{service}"
            # A node that hangs fails the run, and so alerts, instead of holding it for ever.
            + "TimeoutStartSec=1h\n"
            + "ExecStart=%h/.local/bin/ragon-admin node certificates --renew\n",
            ALERT_UNIT: HEADER
            + "[Unit]\nDescription=Ragon cluster: say that a certificate was not renewed\n\n"
            + service
            + "ExecStart=%h/.local/bin/owner-notify 'A cluster certificate could not be renewed. "
            + "See: ragon-admin node certificates.'\n",
            TIMER_UNIT: HEADER
            + "[Unit]\nDescription=Ragon cluster: renew the certificates that are due, daily\n\n"
            + "[Timer]\nOnCalendar=*-*-* 05:23:00 UTC\nRandomizedDelaySec=30min\n"
            + "Persistent=true\n\n[Install]\nWantedBy=timers.target\n",
        }

    @classmethod
    def install(cls) -> bool:
        """Writes the units and starts the timer; does nothing when they are as written and it runs.

        Returns:
            bool: Whether the timer is in place and running.
        """
        folder = NodeMonitorService.unit_dir()
        texts = {folder / name: text.encode() for name, text in cls.units().items()}
        try:
            if all(path.is_file() and path.read_bytes() == text for path, text in texts.items()):
                return all(
                    NodeMonitorService.systemctl(state, cls.timer).returncode == 0
                    for state in ("is-enabled", "is-active")
                ) or (cls._start())
            folder.mkdir(parents=True, exist_ok=True)
            for path, text in texts.items():
                staging = path.with_name(f".{path.name}.tmp")
                staging.write_bytes(text)
                staging.replace(path)
        except OSError:
            return False
        return cls._start()

    @classmethod
    def remove(cls) -> bool:
        """Stops the renewal on a machine that is no longer a primary and removes its units.

        Returns:
            bool: Whether there was one and it is gone.
        """
        folder = NodeMonitorService.unit_dir()
        if not (folder / cls.timer).is_file():
            return False
        if NodeMonitorService.systemctl("disable", "--now", cls.timer).returncode != 0:
            return False
        try:
            for name in cls.units():
                (folder / name).unlink(missing_ok=True)
        except OSError:
            return False
        NodeMonitorService.systemctl("daemon-reload")
        return True

    @staticmethod
    @contextlib.contextmanager
    def locked() -> Iterator[None]:
        """Holds off every other renewal of this primary: the door and the timer may meet."""
        path = (ClusterTls.directory() / RECORD).with_suffix(".lock")
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("a+b") as lock:
            FileLock.lock(lock)
            yield

    @classmethod
    def look(cls) -> str:
        """Writes down that the certificates are looked at now, and judges the clock.

        A time before the last look holds the renewal. When a second look still reads one, the
        record was the wrong one: it is set to now, and the renewal goes on.

        Returns:
            str: Empty, or why nothing may be renewed at this look. It names the clock.

        Raises:
            OSError: When the record could not be written.
        """
        with cls.locked():
            record = cls._record()
            now, last, held = time.time(), record["look"], record["held"]
            if now < BUILT:
                reason = cls._behind(BEFORE_BUILD, now, BUILT)
            elif last is None or now >= last - SLACK_S:
                reason, held, last = "", None, max(now, last or now)
            elif held is not None and now - held >= SECOND_LOOK_S:
                reason, held, last = "", None, now
            elif held is not None and now >= held - SLACK_S:
                reason = record["clock"] or cls._behind(BEFORE_LOOK, now, last)
            else:
                reason, held = cls._behind(BEFORE_LOOK, now, last), now
            cls._write({**record, "look": last, "held": held, "clock": reason})
        return reason

    @classmethod
    def clock(cls) -> str:
        """Returns why the last look renewed nothing; empty when the clock was right."""
        return str(cls._record()["clock"])

    @classmethod
    def warning(cls) -> str:
        """Returns what the root helper warned about at the last look; empty when nothing."""
        return str(cls._record()["warning"])

    @classmethod
    def keep_warning(cls, text: str) -> None:
        """Keeps the root helper's warning for Admin and for the next daily run."""
        if text != cls.warning():
            with cls.locked():
                cls._write({**cls._record(), "warning": text})

    @classmethod
    def warning_today(cls) -> str:
        """Returns the warning when no run has said one yet today (UTC), and notes that one has."""
        today = datetime.fromtimestamp(time.time(), UTC).date().isoformat()
        with cls.locked():
            record = cls._record()
            if not record["warning"] or record["warned"] == today:
                return ""
            cls._write({**record, "warned": today})
        return str(record["warning"])

    @staticmethod
    def _behind(text: str, now: float, then: float) -> str:
        says, was = (f"{datetime.fromtimestamp(at, UTC):%Y-%m-%d}" for at in (now, then))
        return text.format(now=says, then=was)

    @staticmethod
    def _record() -> dict[str, Any]:
        """Returns what the last look wrote; a damaged record is none."""
        try:
            found = json.loads((ClusterTls.directory() / RECORD).read_text(encoding="utf-8"))
        except (OSError, ValueError):
            found = None
        fields = found if isinstance(found, dict) else {}
        times = {
            name: float(at)
            if isinstance(at := fields.get(name), int | float) and 0 <= at < YEAR_3000
            else None
            for name in ("look", "held")
        }
        texts = {
            name: text if isinstance(text := fields.get(name), str) else ""
            for name in ("clock", "warning", "warned")
        }
        return {**times, **texts}

    @classmethod
    def _write(cls, record: dict[str, Any]) -> None:
        if record != cls._record():
            ClusterTls.write(
                ClusterTls.directory() / RECORD, (json.dumps(record) + "\n").encode("utf-8")
            )

    @classmethod
    def _start(cls) -> bool:
        return (
            NodeMonitorService.systemctl("daemon-reload").returncode == 0
            and NodeMonitorService.systemctl("enable", "--now", cls.timer).returncode == 0
        )
