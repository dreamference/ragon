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
from collections.abc import Callable
from pathlib import Path
from typing import Final

# Docker takes a full ID before any name; what is shorter could be a name or stand for another container.
FULL_CONTAINER_ID: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{64}")
READ_LIMIT: Final[int] = (
    128  # More than an ID and a line end, so that a longer file does not match.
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
    def clear(cls, name: str) -> None:
        """Removes the record of an earlier container; Docker refuses to write over one."""
        with contextlib.suppress(FileNotFoundError, NotADirectoryError):
            cls.path(name).unlink()

    @classmethod
    def args(cls, name: str) -> list[str]:
        """The arguments of `docker run` that write the record, to go between `run` and the image."""
        return ["--cidfile", str(cls.path(name))]

    @classmethod
    def read(cls, name: str) -> str | None:
        """The full ID in the record; None without one that only this account can have written."""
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
                text = os.read(file, READ_LIMIT).decode("ascii").strip()
            finally:
                os.close(file)
        except (OSError, ValueError):
            return None
        return text if FULL_CONTAINER_ID.fullmatch(text) else None

    @staticmethod
    def _is_ours(found: os.stat_result, kind: Callable[[int], bool]) -> bool:
        """True for an entry of that kind that this account owns."""
        if not kind(found.st_mode):
            return False
        # Windows has neither owner numbers nor these modes, and no such guard.
        return not hasattr(os, "getuid") or found.st_uid == os.getuid()
