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
links it on purpose), and is followed.
"""

import contextlib
import errno
import fnmatch
import os
import secrets
import stat
from pathlib import Path, PurePosixPath, PureWindowsPath
from typing import BinaryIO, Final

from dreamference.link_or_copy import is_junction, is_link

# Far beyond any patch, log or rollout an instance writes.
READ_LIMIT: Final[int] = 256 << 20

PARENT: Final[str] = ".."
DRIVE_SEPARATOR: Final[str] = ":"

# `dir_fd` and these open flags are POSIX-only; Windows (`os.name == NT`) validates each component.
O_DIRECTORY: Final[int] = getattr(os, "O_DIRECTORY", 0)
O_NOFOLLOW: Final[int] = getattr(os, "O_NOFOLLOW", 0)
O_CLOEXEC: Final[int] = getattr(os, "O_CLOEXEC", 0)
O_NONBLOCK: Final[int] = getattr(os, "O_NONBLOCK", 0)
O_BINARY: Final[int] = getattr(os, "O_BINARY", 0)
NT: Final[str] = "nt"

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
        if os.name == NT:
            win_path = PureWindowsPath(relative)
            if (
                win_path.is_absolute()
                or win_path.drive
                or win_path.root
                or not win_path.parts
                or PARENT in win_path.parts
                or any(DRIVE_SEPARATOR in part for part in win_path.parts)
            ):
                raise ValueError(f"not a path below the scratch: {relative}")
            return list(win_path.parts)
        path = PurePosixPath(relative)
        if path.is_absolute() or not path.parts or PARENT in path.parts:
            raise ValueError(f"not a path below the scratch: {relative}")
        return list(path.parts)

    @classmethod
    def _is_link(cls, path: Path) -> bool:
        """Returns whether `path` is a symbolic link or NTFS junction without following it."""
        return is_link(path)

    @classmethod
    def _resolve_directory(cls, root: Path, parts: list[str], create: bool = False) -> Path:
        """Resolves a directory below `root` on Windows, refusing any link component.

        Args:
            root: The scratch's root (followed).
            parts: The directories below it, none of which may be a link.
            create: Make the missing ones.

        Returns:
            Path: The validated directory path.
        """
        if not stat.S_ISDIR(root.stat().st_mode):
            raise NotADirectoryError(errno.ENOTDIR, "not a directory", str(root))
        current = root
        for part in parts:
            current = current / part
            if cls._is_link(current):
                raise OSError(errno.ELOOP, "link below the scratch", str(current))
            if create:
                with contextlib.suppress(FileExistsError):
                    current.mkdir(mode=0o755)
            mode = current.lstat().st_mode
            if stat.S_ISLNK(mode) or is_junction(current):
                raise OSError(errno.ELOOP, "link below the scratch", str(current))
            if not stat.S_ISDIR(mode):
                raise NotADirectoryError(errno.ENOTDIR, "not a directory", str(current))
        return current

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
        if os.name == NT:
            raise NotImplementedError("dir_fd is unavailable on Windows")
        descriptor = os.open(root, os.O_RDONLY | O_DIRECTORY | O_CLOEXEC)
        try:
            for part in parts:
                if create:
                    cls.make_directory(descriptor, part)
                child = os.open(
                    part,
                    os.O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC,
                    dir_fd=descriptor,
                )
                os.close(descriptor)
                descriptor = child
        except BaseException:
            os.close(descriptor)
            raise
        return descriptor

    @classmethod
    def make_directory(cls, directory: int, name: str) -> None:
        """Makes a directory unless the name exists (a link there is refused when it is opened).

        Args:
            directory: A descriptor of its parent.
            name: Its name.
        """
        if os.name == NT:
            raise NotImplementedError("dir_fd is unavailable on Windows")
        with contextlib.suppress(FileExistsError):
            os.mkdir(name, 0o755, dir_fd=directory)

    @classmethod
    def _open_windows(cls, root: Path, parts: list[str], relative: Relative) -> BinaryIO:
        """Opens a regular file for reading on Windows without following any link below `root`."""
        directory = cls._resolve_directory(root, parts[:-1])
        target = directory / parts[-1]
        if cls._is_link(target):
            raise OSError(errno.ELOOP, f"link below the scratch: {relative}")
        mode = target.lstat().st_mode
        if stat.S_ISLNK(mode) or is_junction(target):
            raise OSError(errno.ELOOP, f"link below the scratch: {relative}")
        if not stat.S_ISREG(mode):
            raise OSError(errno.EINVAL, f"not a regular file: {relative}")
        descriptor = os.open(target, os.O_RDONLY | O_BINARY | O_CLOEXEC)
        try:
            if cls._is_link(target) or not stat.S_ISREG(os.fstat(descriptor).st_mode):
                raise OSError(errno.EINVAL, f"not a regular file: {relative}")
        except BaseException:
            os.close(descriptor)
            raise
        return os.fdopen(descriptor, "rb")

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
        if os.name == NT:
            return cls._open_windows(root, parts, relative)
        directory = cls.open_directory(root, parts[:-1])
        try:
            # Non-blocking, so a FIFO opens at once and is refused below instead of waiting.
            descriptor = os.open(
                parts[-1],
                os.O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC,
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
    def _replace_windows(cls, staging_path: Path, target: Path) -> None:
        """Replaces `target` with `staging_path`, removing a directory link at `target` first."""
        try:
            staging_path.replace(target)
        except PermissionError:
            if not cls._is_link(target):
                raise
            target.unlink()
            staging_path.replace(target)

    @classmethod
    def _write_text_windows(cls, root: Path, parts: list[str], text: str) -> None:
        """Writes `text` via a fresh staging file on Windows, replacing any link at the leaf."""
        directory = cls._resolve_directory(root, parts[:-1], create=True)
        target = directory / parts[-1]
        staging_path = directory / f".{parts[-1]}.{secrets.token_hex(8)}.tmp"
        descriptor = os.open(
            staging_path,
            os.O_WRONLY | os.O_CREAT | os.O_EXCL | O_BINARY | O_CLOEXEC,
            0o644,
        )
        try:
            with os.fdopen(descriptor, "wb") as handle:
                handle.write(text.encode("utf-8"))
            cls._replace_windows(staging_path, target)
        except BaseException:
            with contextlib.suppress(OSError):
                staging_path.unlink()
            raise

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
        if os.name == NT:
            cls._write_text_windows(root, parts, text)
            return
        directory = cls.open_directory(root, parts[:-1], create=True)
        staging = f".{parts[-1]}.{secrets.token_hex(8)}.tmp"
        try:
            descriptor = os.open(
                staging,
                os.O_WRONLY | os.O_CREAT | os.O_EXCL | O_NOFOLLOW | O_CLOEXEC,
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
    def _is_entry_directory(cls, entry: os.DirEntry[str]) -> bool:
        """Returns whether a directory entry resolves to a directory (dangling links are files)."""
        try:
            return entry.is_dir()
        except OSError:
            return not (entry.is_symlink() or is_junction(entry.path))

    @classmethod
    def _scan_directory_windows(
        cls,
        current: Path,
        prefix: PurePosixPath,
        pattern: str,
        recursive: bool,
    ) -> tuple[list[str], list[tuple[Path, PurePosixPath]]]:
        """Scans one directory on Windows without following links into subdirectories."""
        matched: list[str] = []
        children: list[tuple[Path, PurePosixPath]] = []
        with contextlib.suppress(OSError), os.scandir(current) as entries:
            for entry in entries:
                if is_junction(entry.path):
                    continue
                is_dir = cls._is_entry_directory(entry)
                if is_dir and recursive and not entry.is_symlink():
                    children.append((current / entry.name, prefix / entry.name))
                elif not is_dir and fnmatch.fnmatchcase(entry.name, pattern):
                    matched.append(str(prefix / entry.name))
        return matched, children

    @classmethod
    def _files_windows(
        cls, root: Path, relative: Relative, pattern: str, recursive: bool
    ) -> list[str]:
        """Lists the matching files below a directory on Windows, without entering a link."""
        try:
            parts = cls.parts(relative)
            target = cls._resolve_directory(root, parts)
        except (OSError, ValueError):
            return []
        found: list[str] = []
        pending: list[tuple[Path, PurePosixPath]] = [(target, PurePosixPath(*parts))]
        while pending:
            current, prefix = pending.pop()
            if current != target and cls._is_link(current):
                continue
            matched, children = cls._scan_directory_windows(current, prefix, pattern, recursive)
            found.extend(matched)
            pending.extend(children)
        return sorted(found)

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
        if os.name == NT or (fwalk := getattr(os, "fwalk", None)) is None:
            return cls._files_windows(root, relative, pattern, recursive)
        try:
            directory = cls.open_directory(root, cls.parts(relative))
        except (OSError, ValueError):
            return []
        found = []
        try:
            for top, directories, names, _ in fwalk(".", dir_fd=directory, follow_symlinks=False):
                found += [
                    str(PurePosixPath(relative, top, name))
                    for name in names
                    if fnmatch.fnmatchcase(name, pattern)
                ]
                if not recursive:
                    directories.clear()
        except OSError:
            pass
        finally:
            os.close(directory)
        return sorted(found)
