"""The primary's daily renewal of the cluster's certificates (FRONTDOOR R35).

A certificate that ran out would stop the link to a node. So a user timer renews each one 60 days
before its end, and a run that leaves one within 30 days of its end fails, which starts the alert
unit.
"""

from typing import ClassVar, Final

from dreamference.config.unit_log_directives import UnitLogDirectives
from dreamference.node.node_monitor_service import NodeMonitorService

NAME: Final[str] = "ragon-cluster-certificates"
SERVICE_UNIT: Final[str] = f"{NAME}.service"
ALERT_UNIT: Final[str] = f"{NAME}-alert.service"
TIMER_UNIT: Final[str] = f"{NAME}.timer"
HEADER: Final[str] = "# Written by `ragon-admin node certificates` (FRONTDOOR R35).\n"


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

    @classmethod
    def _start(cls) -> bool:
        return (
            NodeMonitorService.systemctl("daemon-reload").returncode == 0
            and NodeMonitorService.systemctl("enable", "--now", cls.timer).returncode == 0
        )
