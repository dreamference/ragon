"""Observe and control the model supervisor that native nodes install."""

import contextlib
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import Final

from dreamference.advisor.windows_service_manager import WindowsServiceManager
from dreamference.config.dreamference_config import DEFAULT_AGENT_RUNNER

WINDOWS: Final = "win32"
MACOS: Final = "darwin"
START: Final = "start"
STATUS: Final = "status"
UNHEALTHY: Final = 3
FIELD_SEPARATOR: Final = ": "
RUNNING: Final = "running"
ANSWERING: Final = "answering"
SERVICE_ACTIVE: Final = "service active"
STOP_WAIT_S: Final = 5.0
STOP_POLL_S: Final = 0.25
STOPPED: Final = "stopped"
STOPPING: Final = "stop_pending"
ACTIVE_SERVICES: Final = {
    RUNNING,
    "start_pending",
    "continue_pending",
    "pause_pending",
    "paused",
}
# launchd keeps a job loaded and waiting between runs, including after a reboot with a half.
INACTIVE_SERVICES: Final = {STOPPED, "not installed", "not loaded", "waiting"}
INACTIVE_SUPERVISORS: Final = {"absent", STOPPED, "stale"}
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
    def windows() -> bool:
        """Windows has the native supervisor alone; a Mac can also run containers."""
        return sys.platform == WINDOWS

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
        # A notice about a removed runner is for a person; here it would read as the error.
        env = {**os.environ, "DREAMFERENCE_AGENT": DEFAULT_AGENT_RUNNER}
        result = subprocess.run(
            args, capture_output=True, text=True, timeout=90, check=False, env=env
        )
        if result.returncode and not (operation == STATUS and result.returncode == UNHEALTHY):
            raise OSError(result.stderr.strip() or f"ragon server {operation} failed")
        return result

    @classmethod
    def _state(cls) -> str:
        """Read both the service manager and the supervisor, including a cold start."""
        status = cls._command(STATUS)
        fields = dict(
            line.split(FIELD_SEPARATOR, 1)
            for line in status.stdout.splitlines()
            if FIELD_SEPARATOR in line
        )
        service = fields.get("service_state")
        supervisor = fields.get("supervisor")
        if service == STOPPING:
            return STOPPING
        if supervisor == RUNNING and status.returncode == 0:  # healthy supervisor and /v1/models
            return ANSWERING
        if supervisor == RUNNING:
            return RUNNING
        if service in ACTIVE_SERVICES:
            return SERVICE_ACTIVE
        if (
            service in INACTIVE_SERVICES
            and supervisor in INACTIVE_SUPERVISORS
            and fields.get("probe") == NO_ANSWER
        ):
            return STOPPED
        raise OSError("ragon server status did not confirm whether the native model server runs")

    @classmethod
    def running(cls) -> bool:
        """A supervisor being stopped still holds the model until it exits."""
        return cls._state() != STOPPED

    @classmethod
    def stop(cls) -> None:
        """Stop the supervisor and any model it is loading."""
        try:
            cls._command("stop")
        except Exception:
            raise
        except BaseException:
            # The service manager can still be stopping the engine after its caller is interrupted.
            with contextlib.suppress(OSError, subprocess.SubprocessError):
                cls._command("stop")
            raise

    @classmethod
    def wait_stopped(cls) -> None:
        """Observe the end of a requested Mac stop before allowing the daemon to start again."""
        until = time.monotonic() + STOP_WAIT_S
        while cls.running():
            remaining = until - time.monotonic()
            if remaining <= 0:
                raise OSError(
                    "The native model server has not stopped. Run `ragon server stop`, "
                    "then `ragon-admin advisor remove`."
                )
            time.sleep(min(STOP_POLL_S, remaining))

    @classmethod
    def start(cls) -> bool:
        """Restore the supervisor, returning False while the Mac model endpoint is still loading.

        Raises:
            OSError: The supervisor could not be started or confirmed.
        """
        state = cls._state()
        if state == STOPPING:
            cls._command("stop")
            state = cls._state()
            if state == STOPPING:
                raise OSError("The native model server is still stopping; retry Advisor removal.")
        if state == STOPPED:
            cls._command(START)
            if sys.platform == MACOS:
                state = cls._state()
        if sys.platform != MACOS or state == ANSWERING:
            return True
        if state == RUNNING:
            return False
        raise OSError("ragon server status did not confirm that the native supervisor started.")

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
    def has_hold(root: Path) -> bool:
        """Whether this profile took the installed Mac daemon out of use."""
        return (
            sys.platform == MACOS
            and MAC_HOLD.is_symlink()
            and MAC_HOLD.readlink() == root.resolve()
        )

    @classmethod
    def release(cls, root: Path) -> None:
        """Only the setup that took the Mac daemon out of use can release it."""
        if cls.has_hold(root):
            MAC_HOLD.unlink()
