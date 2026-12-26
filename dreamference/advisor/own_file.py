"""A file that a setup created, known by what the system said of it as it was created."""

import os
from typing import BinaryIO


class OwnFile:
    """The file's private name, and its drive and number as its open descriptor had them.

    A system may give the number of a deleted file to the next one. Where an open file can be
    deleted (every system but Windows, whose ids count each use) a second descriptor stays open
    until `close`, so that the number is this file's as long as anybody asks for it.
    """

    def __init__(self, name: str, fd: int, *, hold: bool) -> None:
        """Takes over `fd`, the descriptor that created the file."""
        self.name = name
        status = os.fstat(fd)
        self.numbers = status.st_dev, status.st_ino
        self._fd = fd
        self._held = os.dup(fd) if hold else None

    def writer(self) -> BinaryIO:
        """The file, open for writing; the caller closes it. It can be asked for once."""
        return os.fdopen(self._fd, "wb")

    def close(self) -> None:
        """Lets go of the file."""
        if self._held is not None:
            os.close(self._held)
            self._held = None
