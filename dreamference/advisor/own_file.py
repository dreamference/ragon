"""A file that a setup created, known by what the system said of it as it was created."""

import os
from typing import BinaryIO


class OwnFile:
    """The file's private name, and its drive and number as its open descriptor had them.

    A second descriptor stays open until `close`. A system may give the number of a deleted file to
    the next one, but not while the file is open. On Windows the descriptor also keeps everybody else
    from renaming, replacing or deleting the file, and it is what the file is renamed and deleted by
    (`windows_entry`).
    """

    def __init__(self, name: str, fd: int) -> None:
        """Takes over `fd`, the descriptor that created the file."""
        self.name = name
        status = os.fstat(fd)
        self.numbers = status.st_dev, status.st_ino
        self._fd: int | None = fd
        self.held: int | None = os.dup(fd)

    def writer(self) -> BinaryIO:
        """The file, open for writing; the caller closes it. It can be asked for once."""
        assert self._fd is not None
        fd, self._fd = self._fd, None
        return os.fdopen(fd, "wb")

    def close(self) -> None:
        """Lets go of the file."""
        for fd in (self._fd, self.held):
            if fd is not None:
                os.close(fd)
        self._fd = self.held = None
