"""Install the Linux node's daily certificate check as its own user."""

import contextlib
import os
import sys
from typing import Final

from dreamference.node.node_monitor_service import NodeMonitorService
from dreamference.vllm_server import model_gate, model_gate_service
from dreamference.vllm_server.model_gate_tls import ModelGateTls

LINUX: Final = "linux"
NAME: Final = "ragon-certificates"
SERVICE: Final = f"{NAME}.service"
TIMER: Final = f"{NAME}.timer"
UNITS: Final = {
    # Use the install's admin link so the uninstaller recognizes both units as its own.
    SERVICE: (
        "[Unit]\nDescription=Ragon node certificate renewal\n\n"
        "[Service]\nType=oneshot\nTimeoutStartSec=5min\n"
        "ExecStart=%h/.local/bin/ragon-admin certificates renew\n"
        "StandardOutput=journal\nStandardError=journal\n"
    ),
    TIMER: (
        "[Unit]\nDescription=Check the Ragon node certificates daily and at boot\n\n"
        "[Timer]\nOnCalendar=*-*-* 04:17:00 UTC\nPersistent=true\nOnBootSec=1s\n"
        "AccuracySec=1s\n\n[Install]\nWantedBy=timers.target\n"
    ),
}


class CertificateRunTimer:
    """Own the two systemd user units for node certificate renewal."""

    @classmethod
    def install(cls) -> bool:
        """Write and activate the timer under the installing node's user account.

        Returns:
            bool: Whether systemd accepted the units and timer.
        """
        if sys.platform != LINUX or os.geteuid() == 0:
            print("Schedule certificates as the Ragon node user on Linux.", file=sys.stderr)  # noqa: T201 - command output
            return False
        folder = NodeMonitorService.unit_dir()
        marker = model_gate.GATE_DIR / model_gate_service.CERTIFICATE_BOOT_FILE
        try:
            folder.mkdir(parents=True, exist_ok=True)
            for name, text in UNITS.items():
                unit = folder / name
                data = text.encode("utf-8")
                if not unit.is_file() or unit.read_bytes() != data:
                    ModelGateTls.write_private(unit, data)
            marker.parent.mkdir(parents=True, exist_ok=True)
            # Arm the startup check before systemd can launch the first renewal. Never
            # clear an earlier receipt when the installer is rerun in the same boot.
            with contextlib.suppress(FileExistsError):
                marker.touch(mode=0o600, exist_ok=False)
        except OSError as error:
            print(f"Could not install the certificate renewal timer: {error}", file=sys.stderr)  # noqa: T201 - command output
            return False
        for command in (("daemon-reload",), ("enable", "--now", TIMER)):
            result = NodeMonitorService.systemctl(*command)
            if result.returncode:
                print(  # noqa: T201 - command output
                    f"Could not start the certificate renewal timer: {(result.stderr or '').strip()}",
                    file=sys.stderr,
                )
                return False
        return True
