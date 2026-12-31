"""Which container a server start made: its full ID, written down by the Docker client that made it.

The name of a container proves nothing, because anybody who may use Docker can give it to another one.
So `docker run` gets `--cidfile`: the client writes the full ID there once the container exists and
before it starts. The memory guard reads it back and acts on that container only.

The path follows from the name. The guard's unit file thus names only the container, as it always did,
and an older version after a rollback can still run it.
"""

import contextlib
import os
import re
import stat
import uuid
from collections.abc import Callable, Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Final, TextIO

from dreamference.config.file_lock import FileLock

# Docker takes a full ID before any name; what is shorter could be a name or stand for another container.
FULL_CONTAINER_ID: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{64}")
READ_LIMIT: Final[int] = 65  # A full ID and one line end; a record that goes on after that is none.
CHECK_CONTAINER_ID: Final[str] = (
    "List the containers with `docker ps -a --no-trunc`. Verify the intended full ID independently "
    "and resolve any name conflict before changing a container."
)
OTHERS_WRITE: Final[int] = stat.S_IWGRP | stat.S_IWOTH


class ContainerRecord:
    """The record of one container, in a folder that only this account can write to."""

    @staticmethod
    def path(name: str) -> Path:
        """Where the ID of the container `name` is written down."""
        return Path.home() / ".local/state/ragon/containers" / f"{name}.cid"

    @classmethod
    def prepare(cls, name: str) -> None:
        """Makes the folder and closes it to every other account. Leaves an earlier record in place.

        Raises:
            OSError: The folder cannot be made, is not this account's or cannot be written to.
        """
        folder = cls.path(name).parent
        folder.mkdir(parents=True, exist_ok=True)
        if folder.is_symlink():
            raise NotADirectoryError(f"{folder} is a link")
        folder.chmod(0o700)
        if not os.access(folder, os.W_OK | os.X_OK):
            raise PermissionError(f"{folder} cannot be written to")

    @classmethod
    def _aside(cls, name: str) -> Path:
        """Where the record of the container that is being replaced waits."""
        path = cls.path(name)
        return path.with_name(f"{path.name}.old")

    @classmethod
    def set_aside(cls, name: str) -> None:
        """Clears the way for a new record, because Docker refuses to write over one.

        Done while the earlier container still runs. `put_back` undoes it if that one stays, and
        `drop_aside` ends it once it is gone.

        Raises:
            OSError: The earlier record cannot be moved.
        """
        try:
            cls.path(name).replace(cls._aside(name))
        except FileNotFoundError:
            cls._aside(name).unlink(missing_ok=True)  # Left by a start that was cut off.

    @classmethod
    def put_back(cls, name: str) -> None:
        """Gives a container that was not removed its record again."""
        with contextlib.suppress(OSError):
            cls._aside(name).replace(cls.path(name))

    @classmethod
    def drop_aside(cls, name: str) -> None:
        """Forgets the record of a container that is gone."""
        with contextlib.suppress(OSError):
            cls._aside(name).unlink()

    @classmethod
    def args(cls, name: str) -> list[str]:
        """The arguments of `docker run` that write the record, to go between `run` and the image."""
        return ["--cidfile", str(cls.path(name))]

    @classmethod
    def read(cls, name: str) -> str | None:
        """The full ID in the record; None without one that only this account can have written.

        The file holds that ID and at most one line end. Whatever else is in it, it is not what
        Docker's client wrote, and no part of it is taken for the ID.
        """
        path = cls.path(name)
        try:
            folder = path.parent.lstat()
            # Its mode decides who can write; Docker's client leaves the one of the file to the umask.
            if not cls._is_ours(folder, stat.S_ISDIR):
                return None
            if hasattr(os, "getuid") and folder.st_mode & OTHERS_WRITE:
                return None
            flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
            file = os.open(path, flags)
            try:
                if not cls._is_ours(os.fstat(file), stat.S_ISREG):
                    return None
                text = cls._whole(file).decode("ascii").removesuffix("\n")
            finally:
                os.close(file)
        except (OSError, ValueError):
            return None
        return text if FULL_CONTAINER_ID.fullmatch(text) else None

    @staticmethod
    def _whole(file: int) -> bytes:
        """Everything in the open file.

        Raises:
            ValueError: It holds more than READ_LIMIT bytes.
        """
        content = b""
        while more := os.read(file, READ_LIMIT + 1 - len(content)):
            content += more
            if len(content) > READ_LIMIT:
                raise ValueError("the record is too long")
        return content

    @staticmethod
    def _is_ours(found: os.stat_result, kind: Callable[[int], bool]) -> bool:
        """True for an entry of that kind that this account owns."""
        if not kind(found.st_mode):
            return False
        # Windows has neither owner numbers nor these modes, and no such guard.
        return not hasattr(os, "getuid") or found.st_uid == os.getuid()


@dataclass(frozen=True)
class LaunchOrigin:
    """The port generation and container an automatic fallback would replace."""

    generation: str
    container_id: str | None
    fatal_log: bool = False
    stopped_for_fallback: bool = False  # The controller already stopped this verified container.


class PortTransition:
    """Serialize engine launch, explicit stop and removal on the same port."""

    def __init__(self, handle: TextIO | None) -> None:
        """Keep the handle that holds the port lock, or None where no lock file can be made."""
        self.handle = handle

    @staticmethod
    def path(port: int) -> Path:
        """The lock file of a port, outside the records folder.

        The records folder belongs to the memory guard: a start without PSI needs none, and one
        with PSI must be the one that says it cannot be used.
        """
        return Path.home() / ".local/state/ragon/ports" / f"{port}.transition"

    @classmethod
    @contextlib.contextmanager
    def locked(cls, port: int) -> Iterator["PortTransition"]:
        """Keep the per-port change lock until the caller leaves its transition.

        Where the lock file cannot be made, the caller goes on without a lock and no transition is
        told apart from another: a server must still start and stop there.
        """
        path = cls.path(port)
        try:
            path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
            handle = path.open("a+", encoding="ascii")
        except OSError:
            yield cls(None)
            return
        with handle:
            FileLock.lock(handle)
            try:
                yield cls(handle)
            finally:
                FileLock.unlock(handle)

    def generation(self) -> str:
        """Read the identity of the last transition on this port."""
        if self.handle is None:
            return ""
        self.handle.seek(0)
        return self.handle.read()

    def advance(self) -> str:
        """Invalidate the last launch before a new launch or explicit shutdown."""
        if self.handle is None:
            return ""
        generation = uuid.uuid4().hex
        self.handle.seek(0)
        self.handle.truncate()
        self.handle.write(generation)
        self.handle.flush()
        return generation
