"""A folder that a clean-up can tell from another one that took its name."""

import contextlib
import errno
import os
import secrets
import shutil
import stat
from collections.abc import Callable, Iterator
from contextlib import contextmanager, suppress
from pathlib import Path
from typing import Final

from dreamference.advisor import windows_entry
from dreamference.advisor.named_error import naming
from dreamference.advisor.own_file import OwnFile
from dreamference.advisor.private_place import PrivatePlace
from dreamference.advisor.rename_new import rename_new
from dreamference.link_or_copy import JUNCTION_TAG

PINS: Final[bool] = hasattr(os, "O_DIRECTORY")  # every system but Windows
KEPT: Final[str] = (
    "{folder} is not the folder any more that this setup used, so the setup deleted nothing in it."
)
NO_FOLDER: Final[str] = (
    "{path} is not a folder of its own but a link or a file, so nothing of it was deleted."
)
NOT_DELETED: Final[str] = "{path} could not be deleted: {error}."
MOVED: Final[str] = (
    "{path} was exchanged while the setup cleaned up. What had that name is not the setup's; it is "
    "now at {aside}, as the name was taken again."
)

# What the system answers when a folder is asked for and a link or a file is there.
NOT_ENTERED: Final[tuple[int, ...]] = (errno.ENOTDIR, errno.ELOOP)

Mark = tuple[int, int, int, int]
Ours = Callable[[os.stat_result], bool]


def mark(status: os.stat_result) -> Mark:
    """The drive, the number, the size and the time: what changes when a file is replaced or rewritten."""
    return status.st_dev, status.st_ino, status.st_size, status.st_mtime_ns


def real_folder(status: os.stat_result) -> bool:
    """Whether an entry that is open is a folder itself: no file, no link, no junction.

    Windows gives every kind of link the attribute that is asked for here, also a kind that Python
    does not know as a link.
    """
    attributes = getattr(status, "st_file_attributes", 0)
    return stat.S_ISDIR(status.st_mode) and not attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT


class KnownFolder:
    """A folder as a setup made or opened it, with the rule for what the setup may change there.

    The rule: a look at a name can only end in leaving the entry alone. What is renamed or deleted is
    checked where nobody else can exchange it.

    - Linux and macOS: one rename takes the entry into a private folder of this account inside this
      one (`PrivatePlace`), which is used through its handle. The check and the deletion both happen
      there. An entry that is not the setup's goes back in one step that replaces nothing; when its
      name is taken by then, it stays in the private folder and the setup says where. This folder
      itself is held open too, and used through that handle. The private folder stays.
    - Windows: the entry is opened once, checked on that handle, and renamed and deleted by it
      (`windows_entry`). A file of the setup stays open from its creation until all is done with it.

    What the setup downloads lies in the private folder (Windows: is open) until it is whole.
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
        self._place: PrivatePlace | None = None
        # One private folder serves a folder and those in it.
        self._top: KnownFolder = inside._top if inside else self
        if PINS:
            # O_PATH (Linux) asks for no right to list the folder.
            flags = os.O_DIRECTORY | getattr(os, "O_PATH", os.O_RDONLY)
            if inside is None:
                self._handle = os.open(path, flags)
            else:
                self._handle = os.open(path.name, flags | os.O_NOFOLLOW, dir_fd=inside._handle)
        try:
            status = path.stat() if self._handle is None else os.fstat(self._handle)
            if not stat.S_ISDIR(status.st_mode):  # Windows only: nothing is held open there
                raise NotADirectoryError(errno.ENOTDIR, os.strerror(errno.ENOTDIR), str(path))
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
        self._leave_place()
        if self._handle is not None:
            os.close(self._handle)
            self._handle = None

    def _leave_place(self) -> None:
        if self._place and (stays := self._place.close()):
            self.problems.append(stays)
        self._place = None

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
        with naming(path):
            return KnownFolder(path, self)

    def status(self, name: str) -> os.stat_result:
        """What the system says of the entry `name` in this folder, not of what a link leads to.

        Raises:
            OSError: It is not there.
        """
        entry = self.path / name if self._handle is None else name
        return os.stat(entry, dir_fd=self._handle, follow_symlinks=False)

    def create(self, name: str) -> OwnFile:
        """Creates the file that is to become `name`, open to its owner only, under a random name.

        Raises:
            OSError: The system refuses, or others could write in the private folder.
        """
        part = f".{name}.{secrets.token_hex(16)}.part"
        if self._handle is None:
            own = OwnFile(part, windows_entry.create(self.path / part))
            if not self.same():  # from here on the open file keeps the folder where it is
                self.discard(own)
                raise FileNotFoundError(errno.ENOENT, "the folder was exchanged", str(self.path))
            return own
        flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
        return OwnFile(part, os.open(part, flags, 0o600, dir_fd=self._private()))

    def named(
        self, own: OwnFile, name: str, damaged: Mark | None
    ) -> contextlib.AbstractContextManager[None]:
        """Gives `own` its name for the body, and for good when the body raises nothing.

        Otherwise `own` is deleted and the folder is as it was before, the damaged file included.

        Args:
            own: The whole file; its writer is closed.
            name: Its name.
            damaged: The file that it replaces, as it was when its hash was found to be wrong.

        Raises:
            FileExistsError: Another file has that name.
            FileNotFoundError: The file is not in its place any more.
        """
        way = self._named_by_handle if self._handle is None else self._named
        return way(own, name, damaged)

    @contextmanager
    def _named(self, own: OwnFile, name: str, damaged: Mark | None) -> Iterator[None]:
        old: Ours = lambda status: mark(status) == damaged  # noqa: E731
        aside = self._take(name, old, self) if damaged else None
        try:
            place = self._private()
            there = os.stat(own.name, dir_fd=place, follow_symlinks=False)
            if (there.st_dev, there.st_ino) != own.numbers:
                raise FileNotFoundError(errno.ENOENT, "it was exchanged", own.name)
            rename_new(own.name, name, place, self._handle)
            yield
        except BaseException:
            with self._reported(self.path / name):
                if mine := self._take(name, self._is(own.numbers), self):
                    self._delete_own(mine, self._is(own.numbers))
            if aside:
                self._put_back(aside, name, self)
            raise
        if aside:
            self._delete_own(aside, old)

    @contextmanager
    def _named_by_handle(self, own: OwnFile, name: str, damaged: Mark | None) -> Iterator[None]:
        assert own.held is not None
        path, part = self.path / name, self.path / own.name
        aside = self.path / f".{name}.{secrets.token_hex(16)}.old"
        old = None
        if damaged:
            with suppress(FileNotFoundError):
                old = windows_entry.take(path, lambda status: mark(status) == damaged)
        try:
            if old is not None:
                windows_entry.rename(old, path, aside)
            try:
                windows_entry.settle(part, own.held)
                windows_entry.rename(own.held, part, path)
                own.name = name
                yield
            except BaseException:
                self.discard(own)
                if old is not None:
                    self._back_by_handle(old, aside, path)
                raise
            own.close()
            if old is not None:
                with self._reported(aside):
                    windows_entry.dispose(aside, old)
        finally:
            if old is not None:
                os.close(old)

    def _back_by_handle(self, fd: int, aside: Path, path: Path) -> None:
        try:
            windows_entry.rename(fd, aside, path)
        except OSError:
            self.problems.append(MOVED.format(path=path, aside=aside))

    def discard_verified(self, name: str, expected: Mark) -> None:
        """Removes a checkpoint shard only if the entry taken for deletion is the one hashed."""
        path = self.path / name

        def verified(status: os.stat_result) -> bool:
            return stat.S_ISREG(status.st_mode) and mark(status) == expected and self.same()

        if self._handle is None:
            windows_entry.delete(path, verified)
        elif aside := self._take(name, verified, self):
            self._delete_own(aside, verified)
        if not self.same() or os.path.lexists(path):
            raise OSError(errno.EBUSY, "the checkpoint entry could not be retired", str(path))

    def discard(self, own: OwnFile) -> None:
        """Deletes `own` where it has no name yet, or as its name is taken back; lets go of it."""
        if own.held is None:
            return
        try:
            if self._handle is None:
                with self._reported(self.path / own.name):
                    windows_entry.dispose(self.path / own.name, own.held)
            else:
                self._delete_own(own.name, self._is(own.numbers))
        finally:
            own.close()

    def empty(self) -> None:
        """Deletes all that is in this very folder, as far as the system lets it."""
        if self._handle is None:
            # The caller holds the folder open (`windows_entry`), so the path leads to no other one.
            shutil.rmtree(self.path, ignore_errors=True)
            return
        with suppress(OSError), self._listed() as entries:
            for entry in entries:
                if entry.is_dir(follow_symlinks=False):
                    shutil.rmtree(entry.name, ignore_errors=True, dir_fd=self._handle)
                    continue
                with suppress(OSError):
                    os.unlink(entry.name, dir_fd=self._handle)

    @contextmanager
    def _listed(self) -> Iterator[list[os.DirEntry[str]]]:
        """The entries of the folder itself; the handle need not have the right to list it."""
        fd = os.open(".", os.O_RDONLY | os.O_DIRECTORY, dir_fd=self._handle)
        try:
            with os.scandir(fd) as entries:
                yield list(entries)
        finally:
            os.close(fd)

    def purge_folder(self, name: str) -> None:
        """Deletes the folder `name` in this one with all that is in it, as far as the system lets it.

        Anything else of that name is left alone and named to the user: a file, or a link and what it
        leads to. The entry that was opened itself has to be a folder, not its name. The folder that
        is there now is held, so one that takes its name meanwhile loses nothing.
        """
        path = self.path / name
        if self._handle is None:
            with self._reported(path):
                fd = windows_entry.take(path, real_folder)
                if fd is None:
                    self.problems.append(NO_FOLDER.format(path=path))
                    return
                try:
                    KnownFolder(path).empty()
                    windows_entry.dispose(path, fd)
                finally:
                    os.close(fd)
            return
        with self._reported(path):
            try:
                folder = KnownFolder(path, self)
            except OSError as error:
                if error.errno not in NOT_ENTERED:
                    raise
                self.problems.append(NO_FOLDER.format(path=path))
                return
            try:
                folder.empty()
                self.delete_folder(folder)
            finally:
                folder.close()

    def delete_folder(self, folder: "KnownFolder") -> None:
        """Deletes a folder in this one when nothing is in it and it is still that folder."""
        if folder.linked or not folder.same():
            return
        with self._reported(folder.path):
            if self._handle is None:
                same = self._is(folder.numbers)
                windows_entry.delete(folder.path, lambda now: real_folder(now) and same(now))
                return
            if place := folder._place:  # nobody can exchange it in the private folder of this one
                self._remove(folder, place.name, place.numbers)
            with folder._listed() as entries:
                if not entries:
                    self._remove(self, folder.path.name, folder.numbers)

    def _remove(self, source: "KnownFolder", name: str, numbers: tuple[int, int]) -> None:
        """Deletes the empty folder `name` of `source` in the private folder of this one."""
        if aside := source._take(name, self._is(numbers), self):
            try:
                os.rmdir(aside, dir_fd=self._private())
            except OSError:
                source._put_back(aside, name, self)
                raise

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

    # The private folder (Linux and macOS only).

    def _private(self) -> int:
        top = self._top
        if top._place is None:
            assert top._handle is not None
            top._place = PrivatePlace(top.path, top._handle)
        return top._place.handle

    def _take(self, name: str, ours: Ours, into: "KnownFolder") -> str | None:
        """Takes the entry `name` into the private folder of `into`.

        Returns:
            str | None: Its name there; None if it is not ours or not here.
        """
        aside = f".{name}.{secrets.token_hex(16)}.old"
        for again in (False, True):
            try:
                if not ours(self.status(name)):
                    return None
            except (FileNotFoundError, NotADirectoryError):
                return None
            place = into._private()
            try:
                os.rename(name, aside, src_dir_fd=self._handle, dst_dir_fd=place)
                break
            except FileNotFoundError:
                if again:
                    return None
                into._top._leave_place()  # a purge deleted the private folder: another one
        try:
            if ours(os.stat(aside, dir_fd=place, follow_symlinks=False)):
                return aside
        except OSError:
            pass  # what cannot be read is not shown to be ours
        self._put_back(aside, name, into)
        return None

    def _put_back(self, aside: str, name: str, into: "KnownFolder") -> None:
        try:
            rename_new(aside, name, into._private(), self._handle)
        except FileNotFoundError:
            pass  # a purge deleted it
        except OSError:
            assert into._top._place is not None
            place = into._top._place.path / aside
            self.problems.append(MOVED.format(path=self.path / name, aside=place))

    def _delete_own(self, name: str, ours: Ours) -> None:
        """Deletes the file `name` of the private folder."""
        place = self._private()
        assert self._top._place is not None
        with self._reported(self._top._place.path / name):
            if ours(os.stat(name, dir_fd=place, follow_symlinks=False)):
                os.unlink(name, dir_fd=place)
