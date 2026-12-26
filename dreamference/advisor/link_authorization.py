"""Guards every change of the advisor stage, and ends the stage of a pairing that is removed."""

import errno
import os
import subprocess
import sys
import threading
import time
from collections.abc import Callable, Iterator
from contextlib import AbstractContextManager, ExitStack, contextmanager, nullcontext
from pathlib import Path
from typing import IO, Final

from dreamference.advisor.link_binding import LINK_FILES
from dreamference.advisor.own_stage import OwnStage
from dreamference.advisor.registered_stage import RegisteredStage
from dreamference.advisor.stage_stop_error import StageStopError
from dreamference.advisor.stage_unproven_error import StageUnprovenError
from dreamference.advisor.windows_service_manager import WindowsServiceManager
from dreamference.config.file_lock import FileLock

STATE_REL: Final[str] = ".local/share/dreamference/advisor"
LOCK_NAME: Final[str] = "link.lock"
BOX_LOCK_NAME: Final[str] = "stage.lock"
# In `~/.ssh`, which a wipe leaves: it holds this lock while it deletes the folder of `link.lock`.
GATE_REL: Final[str] = ".ssh/.ragon-advisor.lock"
ACCESS_DENIED: Final[int] = 5  # Windows has the same Python error for a file that is in use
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
NO_LOCK: Final[str] = "Could not take the lock for this change: {error}. Nothing was changed."
ANOTHERS_MODEL: Final[str] = (
    "The Advisor stage on this node is another setup's, and a wipe could delete the model it uses: "
    "run `ragon-admin advisor remove` on this node first."
)
LEFT: Final[str] = (
    "The Advisor stage registered on this node is another profile's and was left as it is."
)
LEFT_OVER: Final[str] = (
    "Parts of an earlier Advisor setup are left on this node, and nothing uses them: run "
    "`ragon-admin advisor remove` on this node to delete them."
)
STOPPED: Final[str] = (
    " The Advisor stage on this node was stopped and its setup kept: run {how} to start it."
)
ACCESS_STAYS: Final[str] = (
    "The access list of {folder} still allows the service's account something, by an entry that "
    "somebody else made or that a tool joined from setup's own two, so that entry was left as it is."
)
START: Final[str] = "`ragon-admin advisor start`"
SETUP: Final[str] = "the Advisor setup"


class LinkAuthorization:
    """The lock of the stage, and the one operation of every removal of a pairing: `interval`.

    A local change lies in one interval, from the check that allows it to its last write. Nothing
    asks another box or downloads inside; what was checked before that is checked again after it.

    The locks have one order for every path: the box, on Windows the profile's gate, the profile, the
    pairing's own.
    """

    _held = threading.local()

    @classmethod
    @contextmanager
    def lock(
        cls, root: Path, *, installing: bool = False, wait_s: float | None = None
    ) -> Iterator[bool]:
        """Holds off every other change to the stage and to this profile's link credentials.

        A Windows box has one stage for all profiles, and one lock for the whole box, which is held
        too. Only administrators can take it, as only they can change a service. Who is none goes on
        without it while no stage is registered or being registered, and so does everybody on a box
        where no setup has made it yet. On Windows everybody takes the profile's gate, a lock outside
        the folders that a wipe deletes. A thread that holds a lock passes it again.

        Args:
            root: The advisor directory.
            installing: Whether the caller registers a stage.
            wait_s: How long to wait for each lock; None: BOX_WAIT_S for those of a Windows box, and for
                the profile's as long as the system lets it.

        Yields:
            Whether a stage was registered when this asked, or is being registered. The lock of the
            box is then held. It proves nothing by itself: an administrator holds it without a stage.

        Raises:
            StageStopError: The lock of the box cannot be taken, or the service manager did not
                answer.
        """
        locks = ExitStack()
        with locks as profile, cls._locks(root, profile, installing, wait_s) as asked:
            yield asked

    @classmethod
    @contextmanager
    def interval(
        cls,
        root: Path,
        removed: str,
        recorded: Callable[[OwnStage], set[str]],
        *,
        end: bool,
        wipe: bool = False,
        pairing: AbstractContextManager[None] = nullcontext(),  # noqa: B008 (it has no state)
    ) -> Iterator[str]:
        """Runs its body with the stage of a removed pairing stopped and every other change held off.

        The body deletes what the removal takes away here. After a refusal it did not run and all of
        it is still here, so that the same request can be sent again.

        An end that is cut off is finished by nobody but a person: by `advisor remove`, a new setup
        or a wipe. Every other removal leaves alone what is left, and says so.

        Args:
            root: The advisor directory.
            removed: The node whose pairing ends; "" when no stage can be set up with it.
            recorded: Gives the nodes that the setup recorded; empty when it kept none.
            end: Clear the setup too. Else it is kept and can be started again.
            wipe: This profile's data goes too, so its stage stops whichever node is the peer.
            pairing: The lock under which a new pairing with the node is saved, if this box keeps
                one. It is taken last, before the stage stops, and held to the end of the body. It
                raises when the pairing is not the one to remove, and that stays true.

        Yields:
            str: How to start a stage that was stopped and kept, for a removal that does not finish.

        Raises:
            StageUnprovenError: Nothing proves whose the stage is, or with which node it was set up.
            StageStopError: The stage does not stop, or the lock cannot be taken.
        """
        with ExitStack() as profile, cls._locks(root, profile), pairing:
            how = ""
            if end and (removed or wipe):
                cls._end(root, removed, recorded, wipe=wipe)
            elif removed and not end:
                how = cls._stop(root, removed, recorded)
            if wipe and WindowsServiceManager.here():
                # The wipe deletes the folder of this lock's file, and Windows deletes no open file.
                # The gate stays, and the lock of the box: they keep out every other command.
                profile.close()
            yield how

    @classmethod
    @contextmanager
    def _locks(
        cls,
        root: Path,
        profile: ExitStack,
        installing: bool = False,
        wait_s: float | None = None,
    ) -> Iterator[bool]:
        """Takes the lock of the box and then that of the profile, which `profile` releases.

        Who waits for the box or the gate has no file of the profile open: Windows could not delete
        it, and the wipe that holds them deletes that folder.
        """
        path, held = root / LOCK_NAME, cls._names()
        if str(path) in held:
            yield cls._held.registered
            return
        windows, asked = WindowsServiceManager.here(), True
        box_wait_s = BOX_WAIT_S if wait_s is None else wait_s
        while True:
            with ExitStack() as locks:
                registered = windows and (installing or cls._registered())
                box = cls._box(needed=registered) if windows else None
                if box is not None:
                    locks.enter_context(cls._hold(box, box_wait_s))
                if windows:
                    locks.enter_context(cls._hold(cls._gate(), box_wait_s))
                root.mkdir(parents=True, exist_ok=True, mode=0o700)
                handle = path.open("a+b")
                profile.enter_context(cls._hold(handle, wait_s))
                # While this waited, a stage was registered here, a setup made the lock of the box, or
                # a wipe deleted the profile's.
                late = windows and box is None and (cls._registered() or cls._box_is_there())
                if not late and cls._still_at(path, handle):
                    cls._held.registered = asked and registered
                    yield cls._held.registered
                    return
                asked = asked and not late
                profile.close()

    @staticmethod
    def _still_at(path: Path, handle: IO[bytes]) -> bool:
        try:
            return os.path.samestat(os.fstat(handle.fileno()), path.stat())
        except FileNotFoundError:
            return False

    @classmethod
    @contextmanager
    def or_busy(cls, lock: AbstractContextManager[None]) -> Iterator[None]:
        """Holds the lock of a pairing; says why when it cannot be taken: another command, or the disk."""
        with ExitStack() as stack:
            try:
                stack.enter_context(lock)
            except OSError as error:
                raise cls._not_taken(error) from error
            yield

    @classmethod
    def _held_elsewhere(cls, error: OSError) -> bool:
        """Tells a lock that another command has from a failure: Windows gives up waiting with EDEADLK."""
        return isinstance(error, BlockingIOError) or error.errno == errno.EDEADLK

    @classmethod
    def _not_taken(cls, error: OSError) -> StageStopError:
        return StageStopError(BUSY if cls._held_elsewhere(error) else NO_LOCK.format(error=error))

    @staticmethod
    def _registered() -> bool:
        try:
            return WindowsServiceManager().exists()
        except OSError as error:
            raise StageStopError(f"Could not check the advisor stage: {error}") from error

    @classmethod
    def _box(cls, *, needed: bool) -> IO[bytes] | None:
        """The open lock file of the box; None when it is not `needed` and is not there or is denied.

        A setup makes the file, in a folder that it closes to others; that stays when the stage goes.
        Without a stage every other command takes the lock too if the file is there, for a wipe
        deregisters the stage and then deletes for long. It makes and changes nothing for that.
        """
        try:
            if needed:
                return (WindowsServiceManager.machine_folder() / BOX_LOCK_NAME).open("a+b")
            return (WindowsServiceManager.machine_path() / BOX_LOCK_NAME).open("r+b")
        except OSError as error:
            if not needed and (isinstance(error, FileNotFoundError) or cls._denied(error)):
                return None
            if not needed or error.errno == errno.ENOSPC:
                raise cls._not_taken(error) from error
            raise StageStopError(NOT_ALLOWED) from error

    @classmethod
    def _box_is_there(cls) -> bool:
        """Whether a command that does not need the lock of the box could take it."""
        if (box := cls._box(needed=False)) is None:
            return False
        box.close()
        return True

    @staticmethod
    def _denied(error: OSError) -> bool:
        """Tells a missing right from every other failure."""
        code = getattr(error, "winerror", None)
        return isinstance(error, PermissionError) and code in (None, ACCESS_DENIED)

    @classmethod
    def _gate(cls) -> IO[bytes]:
        """The open lock file of this profile that no wipe deletes and that needs no administrator."""
        path = Path.home() / GATE_REL
        try:
            path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
            return path.open("a+b")
        except OSError as error:
            raise cls._not_taken(error) from error

    @classmethod
    def _names(cls) -> set[str]:
        """The files whose locks this thread holds."""
        names: set[str] = cls._held.__dict__.setdefault("names", set())
        return names

    @classmethod
    @contextmanager
    def _hold(cls, handle: IO[bytes], wait_s: float | None = None) -> Iterator[None]:
        with handle:
            if handle.name in cls._names():
                yield
                return
            cls._take(handle, wait_s)
            cls._names().add(handle.name)
            try:
                yield
            finally:
                cls._names().discard(handle.name)
                FileLock.unlock(handle)

    @classmethod
    def _take(cls, handle: IO[bytes], wait_s: float | None) -> None:
        """Waits for `wait_s`; None: as long as the system lets it, which on Windows is 10 seconds."""
        deadline = time.monotonic() + (wait_s or 0)
        while True:
            try:
                FileLock.lock(handle, wait=wait_s is None)
                return
            except OSError as error:
                late = wait_s is None or time.monotonic() > deadline
                if late or not cls._held_elsewhere(error):
                    raise cls._not_taken(error) from error
            time.sleep(POLL_S)

    @staticmethod
    def _proved(
        root: Path, removed: str, recorded: Callable[[OwnStage], set[str]], *, wipe: bool = False
    ) -> tuple[OwnStage, bool]:
        """The setup and the stage here, and whether the removal takes them away.

        Whom the setup was made with is read only where that decides something. What an earlier
        setup left, readable or not, holds up no removal.
        """
        try:
            stage = OwnStage(root)
        except OSError as error:
            raise StageStopError(f"Could not check the advisor stage: {error}") from error
        peers: set[str] = set()
        anothers = stage.anothers()
        try:
            if stage.whole() and not wipe:
                peers = recorded(stage)
        except (OSError, UnicodeError) as error:
            if not anothers:
                raise StageStopError(f"Could not check the advisor stage: {error}") from error
        if anothers:
            if wipe:
                raise StageStopError(ANOTHERS_MODEL)
        elif stage.here and not (stage.ours() and (peers or wipe)):
            raise StageUnprovenError
        return stage, wipe or (removed in peers and stage.whole())

    @classmethod
    def _stop(cls, root: Path, removed: str, recorded: Callable[[OwnStage], set[str]]) -> str:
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
        cls, root: Path, removed: str, recorded: Callable[[OwnStage], set[str]], *, wipe: bool
    ) -> None:
        """Stops the stage as `_stop` does, then clears its credentials and its record.

        The Windows service manager deregisters the stage first, and the record goes before the
        files it is of. So an end that is cut off leaves a whole setup or a left-over, never a
        record that looks whole and is not.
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
                    cls._deregister(stage.service, stage.recorded())
        elif stage.left_over():
            sys.stderr.write(f"⚠️  {LEFT_OVER}\n")
        if not its:
            return
        state.forget_setup()
        state.peer = state.peer_node = state.link = ""
        try:
            state.write(root)
            for name in LINK_FILES:
                (root / name).unlink(missing_ok=True)
        except OSError as error:
            raise StageStopError(f"{LEFT_OVER} ({error})") from error
        from dreamference.advisor.serve_only import AdvisorServeOnly

        others = AdvisorServeOnly(root, lambda line: sys.stderr.write(f"{line}\n"))
        others.desktop_again()
        if wipe:
            from dreamference.advisor.native_model_server import NativeModelServer

            NativeModelServer.release(root)
        else:
            others.turn_on_again()

    @staticmethod
    def _deregister(service: WindowsServiceManager, stage: RegisteredStage) -> None:
        if folder := service.uninstall(stage):
            sys.stderr.write(f"⚠️  {ACCESS_STAYS.format(folder=folder)}\n")

    @staticmethod
    @contextmanager
    def _told() -> Iterator[None]:
        """Says of every failure of a stop that the stage did not stop."""
        try:
            yield
        except (RuntimeError, OSError, subprocess.SubprocessError) as error:
            raise StageStopError(f"Could not stop the advisor stage: {error}") from error
