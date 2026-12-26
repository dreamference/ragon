"""A folder that a clean-up can tell from another one that took its name."""

import errno
import os
import secrets
import stat
import tempfile
from collections.abc import Callable, Iterator
from contextlib import contextmanager, suppress
from pathlib import Path
from typing import Final

from dreamference.advisor import windows_entry
from dreamference.advisor.own_file import OwnFile
from dreamference.advisor.rename_new import rename_new
from dreamference.link_or_copy import JUNCTION_TAG

PINS: Final[bool] = hasattr(os, "O_DIRECTORY")  # every system but Windows
PRIVATE: Final[str] = ".setup-"  # a setup's private folder, inside the folder that it works in
OTHERS_WRITE: Final[int] = stat.S_IWGRP | stat.S_IWOTH
KEPT: Final[str] = (
    "{folder} is not the folder any more that this setup used, so the setup deleted nothing in it."
)
NOT_DELETED: Final[str] = "The setup could not delete {path}, which it had used: {error}."
MOVED: Final[str] = (
    "{path} was exchanged while the setup cleaned up. What had that name is not the setup's; it is "
    "now at {aside}, as the name was taken again."
)

Mark = tuple[int, int, int, int]
Ours = Callable[[os.stat_result], bool]


def mark(status: os.stat_result) -> Mark:
    """The drive, the number, the size and the time: what changes when a file is replaced or rewritten."""
    return status.st_dev, status.st_ino, status.st_size, status.st_mtime_ns


class KnownFolder:
    """A folder as a setup made or opened it, with the rule for what the setup may change there.

    The rule: a look at a name can only end in leaving the entry alone. What is deleted was first put
    where nobody else can exchange it, then checked there, and only then deleted.

    - Linux and macOS: one rename takes the entry into a folder of this setup inside this one, which
      has a random name and is open to its owner only, and is used through its handle. The check and
      the deletion both happen there. An entry that is not the setup's goes back in one step that
      replaces nothing; when its name is taken by then, it stays in the private folder and the setup
      says where. This folder itself is held open too, and used through that handle.
    - Windows: the entry is opened once, checked on that handle and deleted through it
      (`windows_entry`).

    What the setup downloads lies in the private folder until it is whole. The private folder goes
    last, by its name. That deletes only an empty folder, so no file can be lost by it.
    """

    def __init__(self, path: Path, inside: "KnownFolder | None" = None) -> None:
        """Knows the folder that `path` leads to now.

        Args:
            path: The folder.
            inside: The folder that it is in, when that is known. It is then opened through that
                one, and may not be a link.

        Raises:
            OSError: No folder is there, or it cannot be opened.
        """
        self.path = path
        self.problems: list[str] = []  # what the user has to know of a clean-up
        self._handle: int | None = None
        self._private: int | None = None
        self._private_name = ""
        if PINS:
            # O_PATH (Linux) asks for no right to list the folder.
            flags = os.O_DIRECTORY | getattr(os, "O_PATH", os.O_RDONLY)
            if inside is None:
                self._handle = os.open(path, flags)
            else:
                self._handle = os.open(path.name, flags | os.O_NOFOLLOW, dir_fd=inside._handle)
        try:
            status = path.stat() if self._handle is None else os.fstat(self._handle)
            self.numbers = status.st_dev, status.st_ino
            self.linked = self._is_link()
        except OSError:
            self.close()
            raise

    def _is_link(self) -> bool:
        """Like `is_link`, but an entry that cannot be read is an error, not an ordinary folder."""
        status = os.lstat(self.path)
        reparse = getattr(status, "st_reparse_tag", 0)
        return stat.S_ISLNK(status.st_mode) or reparse == JUNCTION_TAG

    def close(self) -> None:
        """Lets go of the folder; `same` still answers, nothing is changed in it any more."""
        self.tidy()
        if self._handle is not None:
            os.close(self._handle)
            self._handle = None

    def tidy(self) -> None:
        """Deletes the private folder, unless something had to stay in it."""
        if self._private is None:
            return
        with suppress(OSError):
            there = os.stat(self._private_name, dir_fd=self._handle, follow_symlinks=False)
            if os.path.samestat(there, os.fstat(self._private)):
                os.rmdir(self._private_name, dir_fd=self._handle)
        os.close(self._private)
        self._private = None

    def same(self) -> bool:
        """Whether the name still leads to this folder, and in the same way."""
        try:
            status = self.path.stat()
            return (status.st_dev, status.st_ino) == self.numbers and self._is_link() == self.linked
        except OSError:
            return False

    def subfolder(self, name: str) -> "KnownFolder":
        """The folder `name` in this one, made if it is missing.

        Raises:
            OSError: It cannot be made or opened, or it is a link.
        """
        path = self.path / name
        with suppress(FileExistsError):
            if self._handle is None:
                path.mkdir()
            else:
                os.mkdir(name, dir_fd=self._handle)
        return KnownFolder(path, self)

    def status(self, name: str) -> os.stat_result:
        """What the system says of the entry `name` in this folder, not of what a link leads to.

        Raises:
            OSError: It is not there.
        """
        return os.stat(self._at(name), dir_fd=self._handle, follow_symlinks=False)

    def create(self, name: str) -> OwnFile:
        """Creates the file that is to become `name`, open to its owner only, under a random name.

        Raises:
            OSError: The system refuses, or others could write in the private folder.
        """
        if self._handle is None:
            # mkstemp: an unpredictable name, created exclusively (never a planted link).
            fd, path = tempfile.mkstemp(prefix=f".{name}.", suffix=".part", dir=self.path)
            return OwnFile(Path(path).name, fd, hold=False)
        part = f".{name}.{secrets.token_hex(8)}.part"
        flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
        fd = os.open(part, flags, 0o600, dir_fd=self._own_place())
        return OwnFile(part, fd, hold=True)

    @contextmanager
    def named(self, own: OwnFile, name: str, damaged: Mark | None) -> Iterator[None]:
        """Gives `own` its name for the body, and for good when the body raises nothing.

        Otherwise `own` is deleted and the folder is as it was before, the damaged file included.

        Args:
            own: The whole file.
            name: Its name.
            damaged: The file that it replaces, as it was when its hash was found to be wrong.

        Raises:
            FileExistsError: Another file has that name.
        """
        aside = self._take(name, lambda status: mark(status) == damaged) if damaged else None
        try:
            rename_new(self._at(own.name), self._at(name), self._place(), self._handle)
            yield
        except BaseException:
            self.delete(name, own.numbers)
            if aside:
                self._put_back(aside, name)
            raise
        if aside:
            self._delete_own(aside, lambda status: mark(status) == damaged)

    def discard(self, own: OwnFile) -> None:
        """Deletes `own` unless it got its name, and lets go of it."""
        self._delete_own(own.name, self._is(own.numbers))
        own.close()

    def delete(self, name: str, numbers: tuple[int, int]) -> None:
        """Deletes the file `name` when it is the one with these numbers, which this setup created."""
        path = self.path / name
        with self._reported(path):
            if self._handle is None:
                windows_entry.delete(path, self._is(numbers))
            elif aside := self._take(name, self._is(numbers)):
                self._delete_own(aside, self._is(numbers))

    def delete_folder(self, folder: "KnownFolder") -> None:
        """Deletes a folder in this one when nothing is in it and it is still that folder."""
        if folder.linked or not folder.same():
            return
        name, ours = folder.path.name, self._is(folder.numbers)
        with self._reported(folder.path):
            if self._handle is None:
                windows_entry.delete(folder.path, ours)
            elif not any(folder.path.iterdir()) and (aside := self._take(name, ours)):
                try:
                    os.rmdir(aside, dir_fd=self._private)
                except OSError:
                    self._put_back(aside, name)
                    raise
        self.tidy()

    @contextmanager
    def _reported(self, path: Path) -> Iterator[None]:
        """Goes on after a refusal of the system; the user hears of what was left."""
        try:
            yield
        except (FileNotFoundError, NotADirectoryError):
            pass
        except OSError as error:
            if error.errno not in (errno.ENOTEMPTY, errno.EEXIST):
                self.problems.append(NOT_DELETED.format(path=path, error=error.strerror or error))

    def _is(self, numbers: tuple[int, int]) -> Ours:
        """The check of an entry that is out of reach of others: the numbers and, by name, the folder."""

        def ours(status: os.stat_result) -> bool:
            if (status.st_dev, status.st_ino) != numbers:
                return False
            if self._handle is None and not self.same():
                self.problems.append(KEPT.format(folder=self.path))
                return False
            return True

        return ours

    # The private place: a folder of its own where folders are held open, else random names in this one.

    def _own_place(self) -> int:
        if self._private is None:
            name = f"{PRIVATE}{secrets.token_hex(16)}"
            os.mkdir(name, 0o700, dir_fd=self._handle)
            flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
            place = os.open(name, flags, dir_fd=self._handle)
            status = os.fstat(place)
            mine = status.st_uid == os.geteuid() and not status.st_mode & OTHERS_WRITE
            with os.scandir(place) as entries:
                empty = next(entries, None) is None
            if not mine or not empty:
                os.close(place)
                raise PermissionError(
                    errno.EPERM, "no folder can be made here that others cannot change", self.path
                )
            self._private, self._private_name = place, name
        return self._private

    def _place(self) -> int | None:
        return None if self._handle is None else self._own_place()

    def _at(self, name: str) -> str:
        return str(self.path / name) if self._handle is None else name

    def _take(self, name: str, ours: Ours) -> str | None:
        """Takes the entry `name` into the private place; its name there, or None if it is not ours."""
        try:
            if not ours(self.status(name)):
                return None
            place, aside = self._place(), f".{name}.{secrets.token_hex(8)}.old"
            os.rename(self._at(name), self._at(aside), src_dir_fd=self._handle, dst_dir_fd=place)
        except (FileNotFoundError, NotADirectoryError):
            return None
        try:
            if ours(os.stat(self._at(aside), dir_fd=place, follow_symlinks=False)):
                return aside
        except OSError:
            pass  # what cannot be read is not shown to be ours
        self._put_back(aside, name)
        return None

    def _put_back(self, aside: str, name: str) -> None:
        try:
            rename_new(self._at(aside), self._at(name), self._place(), self._handle)
        except FileNotFoundError:
            pass  # a purge deleted it
        except OSError:
            place = self.path / self._private_name / aside
            self.problems.append(MOVED.format(path=self.path / name, aside=place))

    def _delete_own(self, name: str, ours: Ours) -> None:
        """Deletes the file `name` of the private place."""
        path = self.path / self._private_name / name
        with self._reported(path):
            if self._handle is None:
                windows_entry.delete(path, ours)
            elif self._private is not None and ours(
                os.stat(name, dir_fd=self._private, follow_symlinks=False)
            ):
                os.unlink(name, dir_fd=self._private)
