"""Observe and control the model supervisor that native nodes install."""

import shutil
import subprocess
import sys
from pathlib import Path
from typing import Final

from dreamference.advisor.windows_service_manager import WindowsServiceManager

WINDOWS: Final = "win32"
MACOS: Final = "darwin"
START: Final = "start"
STATUS: Final = "status"
UNHEALTHY: Final = 3
FIELD_SEPARATOR: Final = ": "
RUNNING: Final = "running"
NO_ANSWER: Final = "no answer"
NATIVE_SERVER: Final = "native-model-server"
MAC_NODE: Final = Path("/Library/Application Support/Ragon/node")
MAC_HOLD: Final = MAC_NODE.parent / "advisor-half"


class NativeModelServer:
    """The native model server has one supervisor even while its engine is loading."""

    @staticmethod
    def here() -> bool:
        """Whether the node uses the native supervisor."""
        return sys.platform in (WINDOWS, MACOS)

    @staticmethod
    def _command(operation: str) -> subprocess.CompletedProcess[str]:
        if sys.platform == WINDOWS:
            program = WindowsServiceManager.node_folder() / "bin" / "ragon.exe"
        else:
            program = Path("/usr/local/lib/ragon/bin/ragon")
            if not program.is_file():
                program = Path(shutil.which("ragon") or "ragon")
        args = [str(program), "server", operation]
        if operation == START:
            args += ["--wait", "1"]
        result = subprocess.run(args, capture_output=True, text=True, timeout=90, check=False)
        if result.returncode and not (operation == STATUS and result.returncode == UNHEALTHY):
            raise OSError(result.stderr.strip() or f"ragon server {operation} failed")
        return result

    @classmethod
    def running(cls) -> bool:
        """Read both the service manager and the supervisor, including a cold start."""
        fields = dict(
            line.split(FIELD_SEPARATOR, 1)
            for line in cls._command(STATUS).stdout.splitlines()
            if FIELD_SEPARATOR in line
        )
        service = fields.get("service_state")
        supervisor = fields.get("supervisor")
        if supervisor == RUNNING or service in {
            "running",
            "start_pending",
            "stop_pending",
            "continue_pending",
            "pause_pending",
            "paused",
            "waiting",
        }:
            return True
        if (
            service in {"stopped", "not installed", "not loaded"}
            and supervisor
            in {
                "absent",
                "stopped",
                "stale",
            }
            and fields.get("probe") == NO_ANSWER
        ):
            return False
        raise OSError("ragon server status did not confirm whether the native model server runs")

    @classmethod
    def stop(cls) -> None:
        """Stop the supervisor and any model it is loading."""
        cls._command("stop")

    @classmethod
    def start(cls) -> None:
        """Restart a stopped supervisor and retain the retry record if the start fails."""
        if not cls.running():
            cls._command(START)

    @staticmethod
    def hold(root: Path) -> None:
        """Make the half visible to an installed Mac daemon, which uses another home."""
        if sys.platform != MACOS or not MAC_NODE.is_dir():
            return
        try:
            MAC_HOLD.symlink_to(root.resolve())
        except FileExistsError:
            if MAC_HOLD.readlink() != root.resolve():
                raise OSError("Another profile holds the Advisor half on this Mac.") from None

    @staticmethod
    def release(root: Path) -> None:
        """Only the setup that took the Mac daemon out of use can release it."""
        if (
            sys.platform == MACOS
            and MAC_HOLD.is_symlink()
            and MAC_HOLD.readlink() == root.resolve()
        ):
            MAC_HOLD.unlink()
