"""A folder that only this account can change, inside another one, used through its open handle."""

import errno
import os
import secrets
import stat
from contextlib import suppress
from pathlib import Path
from typing import Final

PRIVATE: Final[str] = ".setup-private"
OTHERS_WRITE: Final[int] = stat.S_IWGRP | stat.S_IWOTH
UNREAD: Final[str] = "its contents could not be read: {error}"
STAYS: Final[str] = (
    "The setup's own folder {path} stays there, {what}. This system "
    "cannot delete a folder in a way that surely leaves another one of the same name alone."
)


class PrivatePlace:
    """Where an entry is checked and deleted out of the reach of others (Linux and macOS).

    A folder that is here already is used only if its open handle shows that it belongs to this
    account and that nobody else may change it; otherwise one with a random name is made. What a
    setup puts in it has random names, and nothing else in it is ever touched.

    It is never deleted by its name: no call deletes "the folder that I have open", and whoever may
    write around it can put another one there at any moment.
    """

    def __init__(self, path: Path, inside: int) -> None:
        """Opens it, or makes it.

        Args:
            path: The folder that it is in.
            inside: The open handle of that folder.

        Raises:
            OSError: The system refuses, or others could change what is in it.
        """
        self.made = False
        self._inside = inside
        self.name, self.handle = self._find(path, inside)
        status = os.fstat(self.handle)
        self.numbers = status.st_dev, status.st_ino
        self.path = path / self.name

    def _find(self, path: Path, inside: int) -> tuple[str, int]:
        for name in (PRIVATE, f".setup-{secrets.token_hex(16)}"):
            made = True
            try:
                os.mkdir(name, 0o700, dir_fd=inside)
            except FileExistsError:
                made = False
            with suppress(OSError):  # else it is not a folder of this account: the next name
                handle = self._open(name, inside)
                self.made = made
                return name, handle
        raise PermissionError(
            errno.EPERM, "no folder can be made here that others cannot change", str(path)
        )

    @staticmethod
    def _open(name: str, inside: int) -> int:
        flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
        handle = os.open(name, flags, dir_fd=inside)
        status = os.fstat(handle)
        if PrivatePlace.fits(status):
            return handle
        os.close(handle)
        raise PermissionError(errno.EPERM, "others can change what is in it", name)

    @staticmethod
    def fits(status: os.stat_result) -> bool:
        """Whether a folder is this account's and nobody else may change what is in it."""
        return status.st_uid == os.geteuid() and not status.st_mode & OTHERS_WRITE

    @staticmethod
    def contents(names: list[str], *, again: bool) -> str:
        """What to say of a folder that was listed; `again`: the next setup takes this one."""
        if names:
            return "not empty"
        return "empty; the next setup uses it again" if again else "empty"

    def _what(self) -> str:
        try:
            with os.scandir(self.handle) as entries:
                names = [each.name for each in entries]
            again = self.name == PRIVATE and self.fits(os.fstat(self.handle))
            return self.contents(names, again=again)
        except OSError as error:
            return UNREAD.format(error=error.strerror)

    def close(self) -> str | None:
        """Lets go of it; what the user has to know if this made it and it is still there."""
        try:
            status = os.stat(self.name, dir_fd=self._inside, follow_symlinks=False)
            here = (status.st_dev, status.st_ino) == self.numbers
        except OSError:
            here = False
        said = STAYS.format(path=self.path, what=self._what()) if here and self.made else None
        os.close(self.handle)
        return said
