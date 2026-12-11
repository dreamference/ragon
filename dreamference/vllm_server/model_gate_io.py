"""Bounded file and stream reads shared by placement and its account lookup in the gate."""

import asyncio
import contextlib
import os
import stat
import sys
import tempfile
from collections.abc import Iterator
from pathlib import Path
from typing import Final

STATE_LIMIT: Final[int] = 512 * 1024
CA_LIMIT: Final[int] = 64 * 1024


@contextlib.contextmanager
def directory_fd(path: Path, parent: int | None = None) -> Iterator[int | None]:
    """Pin a directory during relative I/O on platforms supporting directory descriptors."""
    if sys.platform == "win32":  # noqa: PLR2004
        with windows_directory(path):
            yield None
        return
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    fd = os.open(path, flags, dir_fd=parent)
    try:
        yield fd
    finally:
        os.close(fd)


@contextlib.contextmanager
def windows_directory(path: Path) -> Iterator[None]:
    """Hold the directory against renames while Windows uses its path for child operations."""
    if sys.platform != "win32":  # noqa: PLR2004
        raise OSError("directory sharing flags require Windows")
    import ctypes
    from ctypes import wintypes

    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    create = kernel.CreateFileW
    create.argtypes = (
        wintypes.LPCWSTR,
        wintypes.DWORD,
        wintypes.DWORD,
        wintypes.LPVOID,
        wintypes.DWORD,
        wintypes.DWORD,
        wintypes.HANDLE,
    )
    create.restype = wintypes.HANDLE
    close = kernel.CloseHandle
    close.argtypes = (wintypes.HANDLE,)
    close.restype = wintypes.BOOL
    # Open the entry itself for attributes, with read/write sharing but no delete sharing.
    flags = 0x02000000 | 0x00200000  # FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
    handle = create(str(path), 0x80, 3, None, 3, flags, None)
    if handle == wintypes.HANDLE(-1).value:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        info = path.lstat()
        if (
            not stat.S_ISDIR(info.st_mode)
            or info.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT
        ):
            raise OSError("unusable state directory")
        yield
    finally:
        close(handle)


def read_regular(
    path: Path, limit: int, info: os.stat_result | None = None, directory: int | None = None
) -> bytes:
    """Read one bounded regular file, rejecting links and replacements during open."""
    expected = os.stat(path, dir_fd=directory, follow_symlinks=False) if info is None else info
    if not stat.S_ISREG(expected.st_mode) or expected.st_size > limit:
        raise ValueError("unusable state file")
    flags = os.O_RDONLY | getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_NOFOLLOW", 0)
    with os.fdopen(os.open(path, flags, dir_fd=directory), "rb") as stream:
        if not os.path.samestat(expected, os.fstat(stream.fileno())):
            raise ValueError("state file changed during open")
        data = stream.read(limit + 1)
    if len(data) > limit:
        raise ValueError("state file exceeds the size limit")
    return data


async def read_response(reader: asyncio.StreamReader, limit: int) -> bytes:
    """Read through EOF, refusing a response that has even one byte beyond the limit."""
    body = bytearray()
    while len(body) <= limit:
        piece = await reader.read(limit + 1 - len(body))
        if not piece:
            return bytes(body)
        body.extend(piece)
    raise OSError("response exceeds the size limit")


def write_private(path: Path, data: bytes) -> None:
    """Atomically publish a private file and discard its staging file on any failure."""
    fd, name = tempfile.mkstemp(dir=path.parent)
    staging = Path(name)
    try:
        with os.fdopen(fd, "wb") as stream:
            stream.write(data)
        staging.replace(path)
    finally:
        staging.unlink(missing_ok=True)


def read_managed_ca(root: Path, relative: Path) -> bytes:
    """Read a legacy CA or a generation CA from the mounted trust directory."""
    if os.pardir in relative.parts or len(relative.parts) not in (1, 2):
        raise ValueError("unusable managed CA path")
    with directory_fd(root) as root_fd:
        if len(relative.parts) == 1:
            return read_regular(
                relative if root_fd is not None else root / relative, CA_LIMIT, directory=root_fd
            )
        folder = relative.parent if root_fd is not None else root / relative.parent
        with directory_fd(folder, root_fd) as folder_fd:
            leaf = Path(relative.name) if folder_fd is not None else root / relative
            return read_regular(leaf, CA_LIMIT, directory=folder_fd)
