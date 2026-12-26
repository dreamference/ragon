"""A folder that a clean-up can tell from another one that took its name."""

import os
from pathlib import Path
from typing import Final

from dreamference.link_or_copy import is_link

PINS: Final[bool] = hasattr(os, "O_DIRECTORY")  # every system but Windows


class KnownFolder:
    """A folder as a setup made or opened it, with the rule for what a clean-up may delete there.

    The rule: a clean-up deletes only a file that this setup itself created, never one that it only
    read, and only inside a folder that it knows. The folder is known by whether its name is a link
    and by the numbers of its drive and of itself (on Windows the file id), and that is checked
    again right before each deletion. Where it is not shown to be the same folder, nothing in it is
    deleted, and the caller says so.

    A system may give the number of a deleted folder to the next one. So the folder is held open
    until `close`, and files are deleted through that handle, whatever its name leads to by then.
    Windows does not need it, as its ids count each use, and there an open folder could not go.
    """

    def __init__(self, path: Path) -> None:
        """Knows the folder that `path` leads to now.

        Raises:
            OSError: No folder is there, or it cannot be opened.
        """
        self.path = path
        self.linked = is_link(path)
        self._handle: int | None = None
        if PINS:
            # O_PATH (Linux) asks for no right to list the folder.
            self._handle = os.open(path, os.O_DIRECTORY | getattr(os, "O_PATH", os.O_RDONLY))
        status = path.stat() if self._handle is None else os.fstat(self._handle)
        self._numbers = status.st_dev, status.st_ino

    def close(self) -> None:
        """Lets go of the folder; `same` still answers, `delete` deletes nothing any more."""
        if self._handle is not None:
            os.close(self._handle)
            self._handle = None

    def same(self) -> bool:
        """Whether the name still leads to this folder, and in the same way."""
        try:
            status = self.path.stat()
            return (status.st_dev, status.st_ino) == self._numbers and (
                is_link(self.path) == self.linked
            )
        except OSError:
            return False

    def status(self, name: str) -> os.stat_result:
        """What the system says of the file `name` in this folder, not of what a link leads to.

        Raises:
            OSError: It is not there.
        """
        if self._handle is None:
            return os.lstat(self.path / name)
        return os.stat(name, dir_fd=self._handle, follow_symlinks=False)

    def delete(self, name: str, number: int) -> bool:
        """Deletes the file `name` that this setup created, which has the file number `number`.

        Returns:
            bool: False when that file is still there.

        Raises:
            OSError: The system refuses to delete it.
        """
        try:
            if self.status(name).st_ino != number:
                return True  # another file took the name
            if (PINS and self._handle is None) or not self.same():
                return False
            if self._handle is None:
                (self.path / name).unlink()
            else:
                os.unlink(name, dir_fd=self._handle)
        except (FileNotFoundError, NotADirectoryError):
            pass
        return True

    def delete_if_empty(self) -> None:
        """Deletes the folder itself when nothing is in it and it is still this one.

        Raises:
            OSError: It is not empty, or the system refuses.
        """
        if not self.linked and self.same():
            self.path.rmdir()
