"""The host's reads and writes in an instance's scratch, which never follow a link.

The scratch is mounted read-write into the instance's container, and the container runs the
instance image's own programs (its `bash`, its `git`, its tests) as this user. Anything below
the scratch's root may therefore be a symbolic link the image planted: a host read through
`patch.diff -> ../../../../.ssh/id_ed25519` would submit that key as the prediction, and a host
write through `restart-diff.patch -> ../../../../.bashrc` would put the container's text there.
A FIFO or a huge file would hang or exhaust the host.

So every path below the root is opened component by component with `O_NOFOLLOW` against the
directory opened before it, a read takes a regular file only and at most `READ_LIMIT` bytes,
and a write goes to a fresh file in the same directory and is renamed over the name (a rename
replaces a link, it never writes through one). The root itself is the host's (a merged run
links it on purpose), and is followed. On Windows there is no `dir_fd` (and the `O_DIRECTORY`,
`O_NOFOLLOW` and `O_CLOEXEC` flags degrade to zero), so each component below the root is
verified not to be a link in `Path` terms instead, directories are made in place, and the
rename keeps its guarantee there too.
"""

import contextlib
import errno
import fnmatch
import os
import secrets
import stat
from pathlib import Path, PurePosixPath
from typing import BinaryIO, Final

# Far beyond any patch, log or rollout an instance writes.
READ_LIMIT: Final[int] = 256 << 20

PARENT: Final[str] = ".."

# The platform's name, so the `os.name == "nt"` checks compare against one constant.
WINDOWS: Final[str] = "nt"

# `getattr` so the module imports on a platform that defines only some of them (Windows
# defines none): there the fallbacks below keep the guarantees in `Path` terms.
O_DIRECTORY: Final[int] = getattr(os, "O_DIRECTORY", 0)
O_NOFOLLOW: Final[int] = getattr(os, "O_NOFOLLOW", 0)
O_CLOEXEC: Final[int] = getattr(os, "O_CLOEXEC", 0)


Relative = str | PurePosixPath


class SweBenchScratch:
    """Link-free file access below a directory a container can write."""

    @classmethod
    def parts(cls, relative: Relative) -> list[str]:
        """Splits a path below the root.

        Args:
            relative: A path below the root.

        Returns:
            list[str]: Its components.

        Raises:
            ValueError: For an empty or absolute path, or one with `..`.
        """
        path = PurePosixPath(relative)
        if path.is_absolute() or not path.parts or PARENT in path.parts:
            raise ValueError(f"not a path below the scratch: {relative}")
        return list(path.parts)

    @classmethod
    def open_directory(cls, root: Path, parts: list[str], create: bool = False) -> int:
        """Opens a directory below the root, one component at a time.

        Args:
            root: The scratch's root (followed).
            parts: The directories below it, none of which may be a link.
            create: Make the missing ones.

        Returns:
            int: A descriptor of the last directory; the caller closes it.
        """
        if os.name == WINDOWS:
            return cls._open_directory_windows(root, parts, create)
        descriptor = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
        try:
            for part in parts:
                if create:
                    cls.make_directory(descriptor, part)
                child = os.open(
                    part,
                    os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC,
                    dir_fd=descriptor,
                )
                os.close(descriptor)
                descriptor = child
        except BaseException:
            os.close(descriptor)
            raise
        return descriptor

    @classmethod
    def _open_directory_windows(cls, root: Path, parts: list[str], create: bool) -> int:
        """Walks the components in `Path` terms, on a platform without `dir_fd` support.

        Each component below the root is verified not to be a symlink before it is followed
        (a broken link where a directory is needed is refused), created when `create` is set,
        so a host read or write never runs through a link the image planted. The root itself is
        the host's, and is followed, exactly as on POSIX.

        Args:
            root: The scratch's root (followed).
            parts: The directories below it.
            create: Make the missing ones.

        Returns:
            int: A descriptor of the last directory; the caller closes it.

        Raises:
            ValueError: When a component below the root is missing and `create` is not set.
            OSError: When a component is a link where a directory is needed.
        """
        current = root
        for part in parts:
            current = cls._directory_component(current, part, create)
        return os.open(current, os.O_RDONLY | O_DIRECTORY | O_CLOEXEC)

    @classmethod
    def _directory_component(cls, current: Path, part: str, create: bool) -> Path:
        """Walks into one component below the root without following a link.

        Args:
            current: The directory the component is in (the root for the first).
            part: Its name.
            create: Make it when missing.

        Returns:
            Path: The component, known not to be a link and to be a directory.

        Raises:
            ValueError: When it is missing and `create` is not set.
            OSError: When it is a link where a directory is needed.
        """
        child = current / part
        if child.is_symlink():
            if create and not child.exists():
                child.unlink()
                child.mkdir()
            else:
                raise OSError(errno.ELOOP, f"a link where a directory is needed: {child}")
        elif not child.exists():
            if not create:
                raise ValueError(f"not a directory below the scratch: {child}")
            child.mkdir()
        return child

    @classmethod
    def make_directory(cls, directory: int, name: str) -> None:
        """Makes a directory unless the name exists (a link there is refused when it is opened).

        Args:
            directory: A descriptor of its parent.
            name: Its name.
        """
        with contextlib.suppress(FileExistsError):
            os.mkdir(name, 0o755, dir_fd=directory)

    @classmethod
    def open(cls, root: Path, relative: Relative) -> BinaryIO:
        """Opens a regular file for reading.

        Args:
            root: The scratch's root.
            relative: The file below it.

        Returns:
            BinaryIO: The open file.

        Raises:
            OSError: When it is missing, a link, or not a regular file.
        """
        parts = cls.parts(relative)
        if os.name == WINDOWS:
            return cls._open_windows(root, relative, parts)
        directory = cls.open_directory(root, parts[:-1])
        try:
            # Non-blocking, so a FIFO opens at once and is refused below instead of waiting.
            descriptor = os.open(
                parts[-1],
                os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC,
                dir_fd=directory,
            )
        finally:
            os.close(directory)
        try:
            if not stat.S_ISREG(os.fstat(descriptor).st_mode):
                raise OSError(errno.EINVAL, f"not a regular file: {relative}")
            os.set_blocking(descriptor, True)
        except BaseException:
            os.close(descriptor)
            raise
        return os.fdopen(descriptor, "rb")

    @classmethod
    def _open_windows(cls, root: Path, relative: Relative, parts: list[str]) -> BinaryIO:
        """Opens a regular file for reading, on a platform without `dir_fd` support.

        The components are walked as in `_open_directory_windows` (a link below the root is
        refused, and the last name only when it is a link, so a planted link is never
        followed), and the file is taken as a regular file only, so a FIFO or a directory is
        refused instead of hanging the host.

        Args:
            root: The scratch's root.
            relative: The file below it (named in the error).
            parts: Its components below the root.

        Returns:
            BinaryIO: The open file.

        Raises:
            OSError: When it is missing, a link, or not a regular file.
        """
        current = root
        for part in parts[:-1]:
            current = cls._directory_component(current, part, False)
        target = current / parts[-1]
        if target.is_symlink() or not target.is_file():
            raise OSError(errno.EINVAL, f"not a regular file: {relative}")
        return target.open("rb")

    @classmethod
    def read_text(cls, root: Path, relative: Relative) -> str:
        """Reads a file's text.

        Args:
            root: The scratch's root.
            relative: The file below it.

        Returns:
            str: Its text (at most `READ_LIMIT` bytes, undecodable bytes replaced); empty when it
            cannot be read.
        """
        try:
            with cls.open(root, relative) as handle:
                return handle.read(READ_LIMIT).decode("utf-8", errors="replace")
        except (OSError, ValueError):
            return ""

    @classmethod
    def write_text(cls, root: Path, relative: Relative, text: str) -> None:
        """Replaces a file (its directories are made), never writing through a link.

        Args:
            root: The scratch's root.
            relative: The file below it.
            text: Its new text.

        Raises:
            OSError: When it cannot be written.
        """
        parts = cls.parts(relative)
        if os.name == WINDOWS:
            cls._write_text_windows(root, parts, text)
            return
        directory = cls.open_directory(root, parts[:-1], create=True)
        staging = f".{parts[-1]}.{secrets.token_hex(8)}.tmp"
        try:
            descriptor = os.open(
                staging,
                os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC,
                0o644,
                dir_fd=directory,
            )
            try:
                with os.fdopen(descriptor, "wb") as handle:
                    handle.write(text.encode("utf-8"))
                os.replace(staging, parts[-1], src_dir_fd=directory, dst_dir_fd=directory)
            except BaseException:
                with contextlib.suppress(OSError):
                    os.unlink(staging, dir_fd=directory)
                raise
        finally:
            os.close(directory)

    @classmethod
    def _write_text_windows(cls, root: Path, parts: list[str], text: str) -> None:
        """Replaces a file in place, on a platform without `dir_fd` support.

        The directories below the root are made in place (a link where one is needed is
        replaced, never written through), the text goes to a fresh name, and `os.replace`
        renames it over the target: a rename replaces a link, it never writes through one.

        Args:
            root: The scratch's root.
            parts: The file's components below the root.
            text: Its new text.

        Raises:
            OSError: When it cannot be written.
        """
        current = root
        for part in parts[:-1]:
            current = cls._directory_component(current, part, True)
        target = current / parts[-1]
        staging = f".{parts[-1]}.{secrets.token_hex(8)}.tmp"
        try:
            with (current / staging).open("wb") as handle:
                handle.write(text.encode("utf-8"))
            (current / staging).replace(target)
        except BaseException:
            with contextlib.suppress(OSError):
                (current / staging).unlink()
            raise

    @classmethod
    def files(
        cls, root: Path, relative: Relative, pattern: str, recursive: bool = False
    ) -> list[str]:
        """Lists the files below a directory whose names match a pattern, without entering a link.

        Args:
            root: The scratch's root.
            relative: The directory below it.
            pattern: A `fnmatch` pattern for the file's name.
            recursive: Also list the directories below it.

        Returns:
            List[str]: Their paths relative to `root`, sorted (to pass to `open`); empty when the
            directory cannot be read.
        """
        try:
            directory = cls.open_directory(root, cls.parts(relative))
        except (OSError, ValueError):
            return []
        found = []
        try:
            if os.name == WINDOWS:
                found = cls._files_windows(directory, relative, pattern, recursive)
            else:
                found = cls._files_posix(directory, relative, pattern, recursive)
        finally:
            os.close(directory)
        return sorted(found)

    @classmethod
    def _files_posix(
        cls, directory: int, relative: Relative, pattern: str, recursive: bool
    ) -> list[str]:
        """Lists a directory's files by name against its open descriptor, without entering a link.

        Args:
            directory: The directory's descriptor (from `open_directory`).
            relative: Its path below the root (the prefix of every result).
            pattern: A `fnmatch` pattern for the file's name.
            recursive: Also list the directories below it.

        Returns:
            list[str]: Their paths below the root; empty when it cannot be read.
        """
        found = []
        try:
            for top, directories, names, _ in os.fwalk(
                ".", dir_fd=directory, follow_symlinks=False
            ):
                found += [
                    str(PurePosixPath(relative, top, name))
                    for name in names
                    if fnmatch.fnmatchcase(name, pattern)
                ]
                if not recursive:
                    directories.clear()
        except OSError:
            pass
        return found

    @classmethod
    def _files_windows(
        cls, directory: Path, relative: Relative, pattern: str, recursive: bool
    ) -> list[str]:
        """Lists a directory's files by name, on a platform without `dir_fd` support.

        A linked directory is listed (a link is a name in the directory) but never entered, as
        on POSIX; its files are not the files below the scratch, and a read of them is refused.

        Args:
            directory: The directory to list (a real directory, from `open_directory`).
            relative: Its path below the root (the prefix of every result).
            pattern: A `fnmatch` pattern for the file's name.
            recursive: Also list the directories below it.

        Returns:
            list[str]: Their paths below the root; empty when it cannot be read.
        """
        found = []
        directories = [directory]
        while directories:
            current = directories.pop()
            sub = current.relative_to(directory)
            try:
                names = sorted(current.iterdir(), key=lambda p: p.name)
            except OSError:
                continue
        for entry in names:
            if entry.is_symlink():
                # A link is a name in the directory, but it is never entered: its target is
                # not below the scratch, and a read of it is refused.
                continue
            if entry.is_dir():
                if recursive:
                    directories.append(entry)
            elif fnmatch.fnmatchcase(entry.name, pattern):
                found.append(str(PurePosixPath(relative, *sub.parts, entry.name)))
        return found
