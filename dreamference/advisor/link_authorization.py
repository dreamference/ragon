"""Ends the advisor stage of a pairing that is removed, and guards every change of the stage."""

import subprocess
import threading
import time
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import IO, Final

from dreamference.advisor.link_binding import BIND_NAME, KEY_NAME, PEERS_NAME
from dreamference.advisor.own_stage import OwnStage
from dreamference.advisor.stage_stop_error import StageStopError
from dreamference.advisor.stage_unproven_error import StageUnprovenError
from dreamference.advisor.windows_service_manager import WindowsServiceManager
from dreamference.config.file_lock import FileLock

STATE_REL: Final[str] = ".local/share/dreamference/advisor"
LOCK_NAME: Final[str] = "link.lock"
BOX_LOCK_NAME: Final[str] = "stage.lock"
# Longer than one stop or start of the service, which the service manager gives 20 seconds.
BOX_WAIT_S: Final[float] = 60.0
POLL_S: Final[float] = 0.1
NOT_ALLOWED: Final[str] = (
    "An Advisor stage is registered on this node, and only an administrator may check or change it. "
    "Nothing was changed. Run the same command again as an administrator."
)
BUSY: Final[str] = (
    "Another command is changing the Advisor stage on this node. Nothing was changed. "
    "Run the same command again when it is done."
)
ANOTHERS_MODEL: Final[str] = (
    "The Advisor stage on this node is another setup's, and a wipe could delete the model it uses: "
    "run `ragon-admin advisor remove` on this node first."
)
LEFT: Final[str] = (
    "The Advisor stage registered on this node is another profile's and was left as it is."
)


class LinkAuthorization:
    """One operation for every removal: lock, prove whose stage it is, stop it, then clear.

    Callers delete keys, tokens, pins and certificates only after it returned, so that after a stop
    that failed the same request can be repeated.
    """

    _held = threading.local()

    @classmethod
    @contextmanager
    def lock(cls, root: Path, *, installing: bool = False) -> Iterator[bool]:
        """Holds off every other change to the stage and to this profile's link credentials.

        A Windows box has one stage for all profiles. While one is registered, or is being
        registered, the lock of the whole box is held too; only administrators can take it, as only
        they can change a service. A thread that holds a lock passes it again.

        Yields:
            Whether the lock of the box is held.

        Raises:
            StageStopError: The lock of the box cannot be taken, or the service manager did not
                answer.
        """
        root.mkdir(parents=True, exist_ok=True, mode=0o700)
        with cls._hold((root / LOCK_NAME).open("a+b")):
            box = cls._box(installing=installing) if WindowsServiceManager.here() else None
            if box is None:
                yield False
                return
            with cls._hold(box, BOX_WAIT_S):
                yield True

    @staticmethod
    def _box(*, installing: bool) -> IO[bytes] | None:
        """The open lock file of the box; None while no stage is registered."""
        try:
            if not (installing or WindowsServiceManager().exists()):
                return None
        except OSError as error:
            raise StageStopError(f"Could not check the advisor stage: {error}") from error
        try:
            return (WindowsServiceManager.machine_folder() / BOX_LOCK_NAME).open("a+b")
        except OSError as error:
            raise StageStopError(NOT_ALLOWED) from error

    @classmethod
    @contextmanager
    def _hold(cls, handle: IO[bytes], wait_s: float | None = None) -> Iterator[None]:
        held: set[str] = cls._held.__dict__.setdefault("names", set())
        with handle:
            if handle.name in held:
                yield
                return
            cls._take(handle, wait_s)
            held.add(handle.name)
            try:
                yield
            finally:
                held.discard(handle.name)
                FileLock.unlock(handle)

    @staticmethod
    def _take(handle: IO[bytes], wait_s: float | None) -> None:
        """Waits for `wait_s`; None: as long as the system lets it, which on Windows is 10 seconds."""
        deadline = time.monotonic() + (wait_s or 0)
        while True:
            try:
                FileLock.lock(handle, wait=wait_s is None)
                return
            except OSError as error:
                if wait_s is None or time.monotonic() > deadline:
                    raise StageStopError(BUSY) from error
            time.sleep(POLL_S)

    @staticmethod
    def stop(
        root: Path, removed: str, recorded: Callable[[OwnStage], str], *, wipe: bool = False
    ) -> tuple[OwnStage, bool] | None:
        """Stops this profile's stage if the removed pairing is the one it was set up with.

        The setup is kept: it can be started again. The caller holds the lock.

        Args:
            root: The advisor directory.
            removed: The id, or the key's tag, of the node whose pairing ends.
            recorded: Gives the same of the node that the setup recorded; "" when it kept none.
            wipe: This profile's data goes too, so its stage stops whichever node is the peer.

        Returns:
            tuple[OwnStage, bool] | None: The setup and whether its stage ran; None when the setup is
                not of that pairing.

        Raises:
            StageUnprovenError: Nothing proves whose the stage is, or with which node it was set up.
            StageStopError: The stage does not stop, or the service manager did not answer.
        """
        try:
            stage = OwnStage(root)
        except OSError as error:
            raise StageStopError(f"Could not check the advisor stage: {error}") from error
        ours, peer = stage.ours(), recorded(stage)
        if stage.anothers():
            if wipe:
                raise StageStopError(ANOTHERS_MODEL)
        elif stage.here and not (ours and (peer or wipe)):
            raise StageUnprovenError
        if not wipe and (not peer or peer != removed):
            return None
        try:
            return stage, (ours or stage.service is None) and stage.stop()
        except (RuntimeError, OSError, subprocess.SubprocessError) as error:
            raise StageStopError(f"Could not stop the advisor stage: {error}") from error

    @classmethod
    def end(
        cls, root: Path, removed: str, recorded: Callable[[OwnStage], str], *, wipe: bool = False
    ) -> str:
        """Stops the stage as `stop` does, then clears its credentials and its record.

        The Windows service manager deregisters the stage first. The record of the peer goes last:
        an end that was cut off is found by it and finished.

        Returns:
            str: What to tell when the registered stage is another profile's: it keeps running, and
                only this profile's outdated record goes.

        Raises:
            StageStopError: As `stop`; nothing was cleared.
        """
        stopped = cls.stop(root, removed, recorded, wipe=wipe)
        if stopped is None:
            return ""
        stage, _ = stopped
        left = LEFT if stage.anothers() else ""
        if stage.service and not left:
            try:
                stage.service.uninstall(stage.recorded())
            except (RuntimeError, OSError, subprocess.SubprocessError) as error:
                raise StageStopError(f"Could not stop the advisor stage: {error}") from error
        state = stage.state
        state.forget_setup()
        state.write(root)
        for name in (KEY_NAME, BIND_NAME, PEERS_NAME):
            (root / name).unlink(missing_ok=True)
        state.peer, state.peer_node, state.link = "", "", ""
        state.write(root)
        return left
