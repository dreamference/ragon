"""Small JSON files in an owner-only folder, reached without following a link (S24, S25)."""

import contextlib
import errno
import json
import os
import stat
import sys
from pathlib import Path
from typing import Any

from dreamference.remote.cloud_task_rules import WINDOWS


def open_private_dir(folder: Path, *, create: bool) -> int | None:
    """Open an owner-only real directory as a descriptor without following symlinks."""
    if create:
        with contextlib.suppress(OSError):
            folder.parent.mkdir(parents=True, exist_ok=True)
            folder.mkdir(mode=0o700, exist_ok=True)
    flags = os.O_RDONLY | getattr(os, "O_DIRECTORY", 0) | getattr(os, "O_NOFOLLOW", 0)
    try:
        dfd = os.open(folder, flags)
    except OSError:
        return None
    try:
        info = os.fstat(dfd)
        owned = not hasattr(os, "geteuid") or info.st_uid == os.geteuid()
        private = sys.platform == WINDOWS or not (info.st_mode & (stat.S_IRWXG | stat.S_IRWXO))
        if stat.S_ISDIR(info.st_mode) and owned and private:
            return dfd
    except OSError:
        os.close(dfd)
        return None
    os.close(dfd)
    return None


def read_json_at(dfd: int, name: str, limit: int) -> Any | None:  # noqa: ANN401
    """Read one bounded regular JSON file inside `dfd` without following symlinks."""
    try:
        return load_json_at(dfd, name, limit)
    except OSError:
        return None


def load_json_at(dfd: int, name: str, limit: int) -> Any | None:  # noqa: ANN401
    """Read a file as `read_json_at` does, and tell one that cannot be read now from a bad one.

    Returns:
        Any | None: What it holds; None when it was read to its end and is no JSON, or is not a file
            of this kind at all.

    Raises:
        OSError: When it could not be opened or read; what it holds is not known.
    """
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
    try:
        fd = os.open(name, flags, dir_fd=dfd)
    except OSError as error:
        if error.errno == errno.ELOOP:
            return None  # a link
        raise
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_size > limit:
            return None
        raw = stream.read(limit + 1)
    if len(raw) > limit:
        return None
    try:
        return json.loads(raw)
    except (ValueError, RecursionError):
        return None


def write_at(dfd: int, name: str, payload: bytes, *, new: bool = True) -> None:
    """Write a whole file inside `dfd` and wait until it is on the disk.

    Args:
        dfd: The open folder.
        name: The file. With `new` it must not exist; otherwise it must, and keeps its blocks for
            what it is given.
        payload: What it holds afterwards.
        new: Whether to make it.

    Raises:
        OSError: When it could not be written; a part of it may be there.
    """
    how = os.O_CREAT | os.O_EXCL if new else getattr(os, "O_NOFOLLOW", 0)
    fd = os.open(name, os.O_WRONLY | how, 0o600, dir_fd=dfd)
    with os.fdopen(fd, "wb") as handle:
        handle.write(payload)
        handle.truncate()
        handle.flush()
        os.fsync(handle.fileno())


def dir_names(dfd: int) -> list[str]:
    """List sorted entry names from an open directory descriptor (`os.scandir`)."""
    with os.scandir(dfd) as entries:
        return sorted(entry.name for entry in entries)


def unlink_at(dfd: int, name: str) -> None:
    """Remove `name` inside `dfd`, ignoring missing-file or permission errors."""
    with contextlib.suppress(OSError):
        os.unlink(name, dir_fd=dfd)
