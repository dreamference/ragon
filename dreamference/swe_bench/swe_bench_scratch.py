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
from pathlib import Path, PurePosixPath
from typing import BinaryIO, Final

# Far beyond any patch, log or rollout an instance writes.
READ_LIMIT: Final[int] = 256 << 20

PARENT: Final[str] = ".."

# `dir_fd`, `O_DIRECTORY` and friends are POSIX; Windows gets its own safe walk.
O_DIRECTORY: Final[int] = getattr(os, "O_DIRECTORY", 0)
O_NOFOLLOW: Final[int] = getattr(os, "O_NOFOLLOW", 0)
O_CLOEXEC: Final[int] = getattr(os, "O_CLOEXEC", 0)
# `os.name` on Windows is "nt" (the NT kernel).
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
        path = PurePosixPath(relative)
        if path.is_absolute() or not path.parts or PARENT in path.parts:
            raise ValueError(f"not a path below the scratch: {relative}")
        return list(path.parts)

    @classmethod
    def parts_to_path(cls, root: Path, parts: list[str], create: bool = False) -> Path:
        """Returns the full path of a directory below the root, validating and creating as needed.

        Args:
            root: The scratch's root (followed).
            parts: The directories below it, none of which may be a link.
            create: Make the missing ones.

        Returns:
            Path: The resolved path; the caller opens it.
        """
        path = root
        for part in parts:
            path = path / part
            if create and not path.exists():
                path.mkdir()
            if path.is_symlink():
                raise OSError(errno.ELOOP, f"link below the scratch: {path.name}")
        if not path.is_dir():
            raise OSError(errno.ENOTDIR, f"not a directory: {path.name}")
        return path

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
            target = cls.parts_to_path(root, parts, create)
            return os.open(str(target), os.O_RDONLY | O_CLOEXEC)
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
        if os.name == NT:
            target = cls.parts_to_path(root, parts[:-1])
            path = target / parts[-1]
            if path.is_symlink():
                raise OSError(errno.ELOOP, f"link below the scratch: {relative}")
            if not path.is_file():
                raise OSError(errno.EINVAL, f"not a regular file: {relative}")
            descriptor = os.open(str(path), os.O_RDONLY | O_CLOEXEC)
        else:
            directory = cls.open_directory(root, parts[:-1])
            try:
                # Non-blocking, so a FIFO opens at once and is refused below instead of waiting.
                descriptor = os.open(
                    parts[-1],
                    os.O_RDONLY | O_NOFOLLOW | os.O_NONBLOCK | O_CLOEXEC,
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
            target = cls.parts_to_path(root, parts[:-1], create=True)
            path = target / parts[-1]
            if path.is_symlink():
                raise OSError(errno.ELOOP, f"link below the scratch: {relative}")
            staging_path = target / f".{parts[-1]}.{secrets.token_hex(8)}.tmp"
            descriptor = os.open(
                str(staging_path), os.O_WRONLY | os.O_CREAT | os.O_EXCL | O_CLOEXEC, 0o644
            )
            with os.fdopen(descriptor, "wb") as handle:
                handle.write(text.encode("utf-8"))
            staging_path.replace(path)
            return
        staging = f".{parts[-1]}.{secrets.token_hex(8)}.tmp"
        directory = cls.open_directory(root, parts[:-1], create=True)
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
        if os.name == NT:
            return cls.files_windows(root, relative, pattern, recursive)
        try:
            directory = cls.open_directory(root, cls.parts(relative))
        except (OSError, ValueError):
            return []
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
        finally:
            os.close(directory)
        return sorted(found)

    @classmethod
    def files_windows(
        cls, root: Path, relative: Relative, pattern: str, recursive: bool
    ) -> list[str]:
        """Lists files below a directory on Windows, without entering a link.

        Args:
            root: The scratch's root.
            relative: The directory below it.
            pattern: A `fnmatch` pattern for the file's name.
            recursive: Also list the directories below it.

        Returns:
            List[str]: Their paths relative to `root`, sorted; empty when the directory cannot be
            read.
        """
        try:
            target = cls.parts_to_path(root, cls.parts(relative))
        except (OSError, ValueError):
            return []
        found: list[str] = []
        try:
            if recursive:
                found = cls._walk_recursive(target, relative, pattern)
            else:
                found = cls._walk_shallow(target, relative, pattern)
        except OSError:
            pass
        return sorted(found)

    @classmethod
    def _walk_shallow(cls, target: Path, relative: Relative, pattern: str) -> list[str]:
        """Lists the files directly below a directory whose names match a pattern.

        Args:
            target: The directory to list.
            relative: Its path below the root.
            pattern: A `fnmatch` pattern for the file's name.

        Returns:
            List[str]: Their paths relative to the root.
        """
        return [
            str(PurePosixPath(relative, name.name))
            for name in target.iterdir()
            if fnmatch.fnmatchcase(name.name, pattern)
        ]

    @classmethod
    def _walk_recursive(cls, target: Path, relative: Relative, pattern: str) -> list[str]:
        """Lists the files below a directory (recursively) whose names match a pattern.

        Args:
            target: The directory to walk.
            relative: Its path below the root.
            pattern: A `fnmatch` pattern for the file's name.

        Returns:
            List[str]: Their paths relative to the root.
        """
        found: list[str] = []
        for path in target.rglob("*"):
            if path.is_file() and fnmatch.fnmatchcase(path.name, pattern):
                found.append(str(PurePosixPath(relative, path.relative_to(target))))
        return found
