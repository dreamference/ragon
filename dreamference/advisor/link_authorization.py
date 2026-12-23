"""Guards every change of the advisor stage, and ends the stage of a pairing that is removed."""

import subprocess
import sys
import threading
import time
from collections.abc import Callable, Iterator
from contextlib import ExitStack, contextmanager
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
    "Only an administrator may set up, check or change the Advisor stage of this node. "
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
STOPPED: Final[str] = (
    " The Advisor stage on this node was stopped and its setup kept: run {how} to start it."
)
START: Final[str] = "`ragon-admin advisor start`"
SETUP: Final[str] = "the Advisor setup"


class LinkAuthorization:
    """The lock of the stage, and the one operation of every removal of a pairing: `interval`.

    A local change lies in one interval, from the check that allows it to its last write. Nothing
    asks another box or downloads inside; what was checked before that is checked again after it.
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
        with ExitStack() as profile, cls._locks(root, profile, installing=installing) as box_held:
            yield box_held

    @classmethod
    @contextmanager
    def interval(
        cls,
        root: Path,
        removed: str,
        recorded: Callable[[OwnStage], str],
        *,
        end: bool,
        wipe: bool = False,
        check: Callable[[], None] = lambda: None,
    ) -> Iterator[str]:
        """Runs its body with the stage of a removed pairing stopped and every other change held off.

        The body deletes what the removal takes away here. After a refusal it did not run and all of
        it is still here, so that the same request can be sent again.

        Args:
            root: The advisor directory.
            removed: The id, or the key's tag, of the node whose pairing ends; "" when no stage can
                be set up with it.
            recorded: Gives the same of the node that the setup recorded; "" when it kept none.
            end: Clear the setup too. Else it is kept and can be started again.
            wipe: This profile's data goes too, so its stage stops whichever node is the peer.
            check: Raises when the pairing is not the one to remove; asked before the stage stops.

        Yields:
            str: How to start a stage that was stopped and kept, for a removal that does not finish.

        Raises:
            StageUnprovenError: Nothing proves whose the stage is, or with which node it was set up.
            StageStopError: The stage does not stop, or the lock cannot be taken.
        """
        with ExitStack() as profile, cls._locks(root, profile):
            check()
            how = ""
            if end and (removed or wipe):
                cls._end(root, removed, recorded, wipe=wipe)
            elif removed and not end:
                how = cls._stop(root, removed, recorded)
            if wipe and WindowsServiceManager.here():
                # The wipe deletes the folder of this lock's file, and Windows deletes no open file.
                # The lock of the box stays: it keeps out every setup and start.
                profile.close()
            yield how

    @classmethod
    @contextmanager
    def _locks(cls, root: Path, profile: ExitStack, *, installing: bool = False) -> Iterator[bool]:
        """Takes the lock of the profile, which `profile` releases, and then the lock of the box."""
        root.mkdir(parents=True, exist_ok=True, mode=0o700)
        profile.enter_context(cls._hold((root / LOCK_NAME).open("a+b")))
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
    def _proved(
        root: Path, removed: str, recorded: Callable[[OwnStage], str], *, wipe: bool = False
    ) -> tuple[OwnStage, bool]:
        """The setup and the stage here, and whether the removal takes them away."""
        try:
            stage = OwnStage(root)
        except OSError as error:
            raise StageStopError(f"Could not check the advisor stage: {error}") from error
        peer = recorded(stage)
        if stage.anothers():
            if wipe:
                raise StageStopError(ANOTHERS_MODEL)
        elif stage.here and not (stage.ours() and (peer or wipe)):
            raise StageUnprovenError
        return stage, wipe or bool(peer and peer == removed)

    @classmethod
    def _stop(cls, root: Path, removed: str, recorded: Callable[[OwnStage], str]) -> str:
        """Stops the stage if it is of the removed pairing, and keeps its setup.

        Returns:
            str: How to start it again, if it ran.
        """
        stage, its = cls._proved(root, removed, recorded)
        if not its or (stage.service and not stage.ours()):
            return ""
        with cls._told():
            ran = stage.stop()
        return STOPPED.format(how=START if stage.service else SETUP) if ran else ""

    @classmethod
    def _end(
        cls, root: Path, removed: str, recorded: Callable[[OwnStage], str], *, wipe: bool
    ) -> None:
        """Stops the stage as `_stop` does, then clears its credentials and its record.

        The Windows service manager deregisters the stage first. The record of the peer goes last:
        an end that was cut off is found by it, or by a record without a half, and finished.
        """
        stage, its = cls._proved(root, removed, recorded, wipe=wipe)
        state = stage.state
        if stage.anothers():
            sys.stderr.write(f"⚠️  {LEFT}\n")
        elif its:
            with cls._told():
                if stage.here or not stage.service:
                    stage.stop()
                if stage.service:
                    stage.service.uninstall(stage.recorded())
        cut_off = not stage.ours() and state.half is None and bool(state.peer)
        if not (its or cut_off):
            return
        state.forget_setup()
        state.write(root)
        for name in (KEY_NAME, BIND_NAME, PEERS_NAME):
            (root / name).unlink(missing_ok=True)
        state.peer, state.peer_node, state.link = "", "", ""
        state.write(root)

    @staticmethod
    @contextmanager
    def _told() -> Iterator[None]:
        """Says of every failure of a stop that the stage did not stop."""
        try:
            yield
        except (RuntimeError, OSError, subprocess.SubprocessError) as error:
            raise StageStopError(f"Could not stop the advisor stage: {error}") from error
