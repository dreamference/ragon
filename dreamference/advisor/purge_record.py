"""The record by which a purge tells the setups that run beside it."""

import errno
import os
import secrets
import stat
from pathlib import Path
from typing import Final

from dreamference.advisor.known_folder import KnownFolder
from dreamference.advisor.not_the_record_error import NotTheRecordError

NAME: Final[str] = "model-purges"  # a file of the Advisor's folder that grows with each purge
HEADER: Final[bytes] = b"ragon advisor: the purges of the model, one random number each\n"
TOKEN: Final[int] = 16
NOT_OURS: Final[str] = "it is not the Advisor's record of the purges; move it away"
FLAGS: Final[int] = (
    getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_BINARY", 0)
)


class PurgeRecord:
    """A file that is read and added to only when its open descriptor shows that it is the record.

    That is: an ordinary file with this one name, of this account or that of the folder, which begins
    with the header. It gets its name when it is whole and replaces nothing, so no record is ever
    there without its header. A file that is anything else is never written to.
    """

    def __init__(self, root: Path) -> None:
        """Points at the record in the Advisor's folder `root`."""
        self._root = root
        self._path = root / NAME
        self.notes: list[str] = []  # what the user has to know of its making

    def read(self) -> bytes:
        """Its contents.

        Raises:
            OSError: It is not there, cannot be read, or is not the record.
        """
        fd = self._open(os.O_RDONLY)
        try:
            return self._contents(fd)
        finally:
            os.close(fd)

    def add(self) -> None:
        """Tells every setup that a purge begins.

        Raises:
            OSError: That is impossible. A file that is not the record is as it was.
        """
        try:
            fd = self._open(os.O_RDWR | os.O_APPEND)
        except FileNotFoundError:
            if self._make():
                return
            fd = self._open(os.O_RDWR | os.O_APPEND)
        try:
            self._contents(fd)
            if os.write(fd, secrets.token_bytes(TOKEN)) != TOKEN:
                raise OSError(errno.ENOSPC, os.strerror(errno.ENOSPC), str(self._path))
            if not os.path.samestat(self._path.lstat(), os.fstat(fd)):
                raise self._refusal()  # it was moved away meanwhile, so no setup reads the number
        finally:
            os.close(fd)

    def _open(self, flags: int) -> int:
        try:
            return os.open(self._path, flags | FLAGS)
        except OSError as error:
            if error.errno in (errno.ELOOP, errno.EISDIR, errno.ENXIO):
                raise self._refusal() from error
            raise

    def _refusal(self) -> NotTheRecordError:
        return NotTheRecordError(errno.EPERM, NOT_OURS, str(self._path))

    def _contents(self, fd: int) -> bytes:
        status = os.fstat(fd)
        ordinary = stat.S_ISREG(status.st_mode) and status.st_nlink == 1
        if hasattr(os, "geteuid"):
            ordinary = ordinary and status.st_uid in (os.geteuid(), self._root.stat().st_uid)
        else:  # no O_NOFOLLOW there: of a link, `lstat` gives other numbers
            ordinary = ordinary and os.path.samestat(self._path.lstat(), status)
        if not ordinary:
            raise self._refusal()
        parts = []
        while part := os.read(fd, 1 << 16):
            parts.append(part)
        contents = b"".join(parts)
        if not contents.startswith(HEADER):
            raise self._refusal()
        return contents

    def _make(self) -> bool:
        """Makes the record with a first number; False when another program was first."""
        folder = KnownFolder(self._root)
        try:
            own = folder.create(NAME)
            try:
                with own.writer() as out:
                    out.write(HEADER + secrets.token_bytes(TOKEN))
                with folder.named(own, NAME, None):
                    return True
            except FileExistsError:
                return False
            finally:
                folder.discard(own)
        finally:
            folder.close()
            self.notes += folder.problems
