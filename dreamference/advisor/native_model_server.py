"""Observe and control the model supervisor that native nodes install."""

import contextlib
import os
import shutil
import subprocess
import sys
import threading
import time
from collections.abc import Iterator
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
ANSWERING: Final = "answering"
SERVICE_ACTIVE: Final = "service active"
COMMAND_TIMEOUT_S: Final = 90.0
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
ANSWERS: Final = "ok"
NATIVE_SERVER: Final = "native-model-server"
MAC_NODE: Final = Path("/Library/Application Support/Ragon/node")
MAC_HOLD: Final = MAC_NODE.parent / "advisor-half"
MAC_PROGRAM: Final = Path("/usr/local/lib/ragon/bin/ragon")  # root's own, so root may run it
SUDO: Final = "/usr/bin/sudo"
SUDO_TIMEOUT_S: Final = 30.0
SUDO_KEEP_S: Final = 60.0  # sudo forgets a password after 5 minutes, and a stage loads longer
NO_ADMINISTRATOR: Final = (
    "This Mac's model server gives way to the Advisor and comes back after it, which needs an "
    "administrator. Run this in a terminal on this Mac, where sudo can ask for the password."
)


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
    def installed_mac() -> bool:
        """Whether install.sh made this Mac a node, whose model server is root's to stop and start."""
        return sys.platform == MACOS and MAC_NODE.is_dir()

    @classmethod
    def _needs_sudo(cls) -> bool:
        return cls.installed_mac() and os.geteuid() != 0

    @staticmethod
    def _sudo(words: list[str], timeout: float) -> subprocess.CompletedProcess[str]:
        """Runs one step as root. It never asks: the password was given before (`ask_administrator`)."""
        return subprocess.run(
            [SUDO, "-n", *words], capture_output=True, text=True, timeout=timeout, check=False
        )

    @classmethod
    def _change(cls, words: list[str]) -> None:
        """Changes the hold as root.

        Raises:
            OSError: It was refused.
        """
        done = cls._sudo(words, SUDO_TIMEOUT_S)
        if done.returncode:
            raise OSError(done.stderr.strip() or f"{words[0]} failed for {MAC_HOLD}")

    @classmethod
    def _is_administrator(cls) -> bool:
        return cls._sudo(["/usr/bin/true"], SUDO_TIMEOUT_S).returncode == 0

    @classmethod
    def ask_administrator(cls) -> None:
        """Lets sudo ask for the password now, where a later step needs it and none is remembered.

        Raises:
            OSError: Nobody can be asked, or the password was not given.
        """
        if not cls._needs_sudo() or cls._is_administrator():
            return
        if sys.stdin.isatty():
            subprocess.run([SUDO, "-v"], check=False)
            if cls._is_administrator():
                return
        raise OSError(NO_ADMINISTRATOR)

    @classmethod
    @contextlib.contextmanager
    def administrator_kept(cls) -> Iterator[None]:
        """Keeps sudo from forgetting the password while a stage loads: a failed load needs it after that."""
        if not cls._needs_sudo():
            yield
            return
        done = threading.Event()

        def refresh() -> None:
            while not done.wait(SUDO_KEEP_S):
                with contextlib.suppress(OSError, subprocess.SubprocessError):
                    cls._is_administrator()

        keeper = threading.Thread(target=refresh, daemon=True)
        keeper.start()
        try:
            yield
        finally:
            done.set()
            keeper.join()

    @classmethod
    def _command(cls, operation: str) -> subprocess.CompletedProcess[str]:
        """Runs `ragon server <operation>`; on an installed Mac root stops and starts it."""
        sudo = operation != STATUS and cls._needs_sudo()
        if sys.platform == WINDOWS:
            program = WindowsServiceManager.node_folder() / "bin" / "ragon.exe"
        else:
            program = MAC_PROGRAM
            if not program.is_file():
                if sudo:
                    raise OSError(
                        f"{program} is missing, and root runs no other; install the node again"
                    )
                program = Path(shutil.which("ragon") or "ragon")
        args = [str(program), "server", operation]
        if operation == START:
            args += ["--wait", "1"]
        result = (
            cls._sudo(args, COMMAND_TIMEOUT_S)
            if sudo
            else subprocess.run(
                args, capture_output=True, text=True, timeout=COMMAND_TIMEOUT_S, check=False
            )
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
        if service == RUNNING and cls._needs_sudo():
            # The supervisor's own record is in a folder that a user cannot read. launchd tells everybody
            # that its job runs, which is the supervisor, and the model answers on its port.
            return ANSWERING if fields.get("probe") == ANSWERS else RUNNING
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
        if sys.platform == MACOS and state in (STOPPED, SERVICE_ACTIVE):
            state = cls._state()
        if sys.platform != MACOS or state == ANSWERING:
            return True
        if state == RUNNING:
            return False
        raise OSError("ragon server status did not confirm that the native supervisor started.")

    @classmethod
    def folder_refusal(cls, root: Path, *, may_come: bool = False) -> str:
        """Why root may not make its link lead to this profile's folder, or "".

        The home is the account's own: a caller can set HOME.
        """
        if not cls._needs_sudo():
            return ""
        import pwd  # Windows has none

        user, real = os.geteuid(), root.resolve()
        home = Path(pwd.getpwuid(user).pw_dir).resolve()
        fit = not root.is_symlink() and home in real.parents
        if fit and (real.exists() or not may_come):
            fit = real.is_dir() and real.stat().st_uid == user
        return "" if fit else f"{root} must be a real folder of yours inside your home folder."

    @classmethod
    def hold(cls, root: Path) -> None:
        """Make the half visible to an installed Mac daemon, which uses another home."""
        if not cls.installed_mac() or cls.has_hold(root):
            return
        if MAC_HOLD.is_symlink() or MAC_HOLD.exists():
            raise OSError("Another profile holds the Advisor half on this Mac.")
        if refusal := cls.folder_refusal(root):
            raise OSError(refusal)
        if cls._needs_sudo():  # -n: a link that appears meanwhile is not followed, and this fails
            cls._change(["/bin/ln", "-sn", str(root.resolve()), str(MAC_HOLD)])
        else:
            MAC_HOLD.symlink_to(root.resolve())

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
        if not cls.has_hold(root):
            return
        if cls._needs_sudo():
            cls._change(["/bin/rm", str(MAC_HOLD)])
        else:
            MAC_HOLD.unlink()
