"""One engine launch, stop or removal at a time on a port."""

import contextlib
import uuid
from collections.abc import Iterator
from pathlib import Path
from typing import TextIO

from dreamference.config.file_lock import FileLock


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
