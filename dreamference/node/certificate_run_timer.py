"""Install the Linux node's daily certificate check as its own user."""

import contextlib
import os
import sys
from pathlib import Path
from typing import Final

from dreamference.config.unit_log_directives import UnitLogDirectives
from dreamference.node.certificate_run import check_root_node_files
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
        f"[Service]\n{UnitLogDirectives.block('fleet')}Type=oneshot\nTimeoutStartSec=5min\n"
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
        if sys.platform != LINUX:
            print("Schedule certificates as the Ragon node user on Linux.", file=sys.stderr)  # noqa: T201 - command output
            return False
        folder = NodeMonitorService.unit_dir()
        marker = model_gate.GATE_DIR / model_gate_service.CERTIFICATE_BOOT_FILE
        try:
            check_root_node_files(*(folder / name for name in UNITS))
            folder.mkdir(parents=True, exist_ok=True)
            for name, text in UNITS.items():
                unit = folder / name
                if unit.is_symlink():
                    raise OSError(f"{unit} is a symbolic link. Check whether the unit is masked.")
                data = text.encode("utf-8")
                if not unit.is_file() or unit.read_bytes() != data:
                    ModelGateTls.write_private(unit, data)
            if not cls._systemctl("daemon-reload"):
                return False
            return cls._activate(marker)
        except (OSError, RuntimeError) as error:
            print(f"Could not install the certificate renewal timer: {error}", file=sys.stderr)  # noqa: T201 - command output
            return False

    @classmethod
    def _activate(cls, marker: Path) -> bool:
        marker.parent.mkdir(parents=True, exist_ok=True)
        try:
            receipt = os.open(marker, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
        except FileExistsError:
            return cls._systemctl("enable", "--now", TIMER)
        # Keep the inode open through activation. A completed check replaces the receipt.
        with os.fdopen(receipt, "wb") as file:
            if cls._systemctl("enable", "--now", TIMER):
                return True
            with contextlib.suppress(FileNotFoundError):
                if os.path.samestat(marker.stat(), os.fstat(file.fileno())):
                    marker.unlink()
        return False

    @staticmethod
    def _systemctl(*command: str) -> bool:
        if os.geteuid() == 0:
            # A root shell can inherit another login's bus address. Use root's manager.
            env = dict(os.environ, XDG_RUNTIME_DIR="/run/user/0")
            env.pop("DBUS_SESSION_BUS_ADDRESS", None)
            result = NodeMonitorService.systemctl(*command, env=env)
        else:
            result = NodeMonitorService.systemctl(*command)
        if result.returncode:
            print(  # noqa: T201 - command output
                f"Could not start the certificate renewal timer: {(result.stderr or '').strip()}",
                file=sys.stderr,
            )
        return result.returncode == 0
