"""Deletes an entry of a folder on Windows through the very handle on which it was checked."""

import ctypes
import os
from collections.abc import Callable
from pathlib import Path
from typing import Final

DELETE: Final[int] = 0x00010000
FILE_READ_ATTRIBUTES: Final[int] = 0x80
SHARE_READ_WRITE: Final[int] = 0x1 | 0x2  # without FILE_SHARE_DELETE
OPEN_EXISTING: Final[int] = 3
# BACKUP_SEMANTICS opens folders too; OPEN_REPARSE_POINT opens a link, not what it leads to.
OPEN_FLAGS: Final[int] = 0x02000000 | 0x00200000
DISPOSITION: Final[int] = 4  # FileDispositionInfo
DISPOSITION_EX: Final[int] = 21  # FileDispositionInfoEx
DELETE_NOW: Final[int] = 0x1 | 0x2  # FILE_DISPOSITION_FLAG_DELETE, _POSIX_SEMANTICS


def _kernel() -> ctypes.CDLL:
    kernel: ctypes.CDLL = ctypes.WinDLL("kernel32", use_last_error=True)  # type: ignore[attr-defined]
    word, handle = ctypes.c_uint32, ctypes.c_void_p
    kernel.CreateFileW.argtypes = (ctypes.c_wchar_p, word, word, handle, word, word, handle)
    kernel.CreateFileW.restype = handle
    kernel.SetFileInformationByHandle.argtypes = (handle, ctypes.c_int, handle, word)
    kernel.CloseHandle.argtypes = (handle,)
    return kernel


def _refusal(path: Path) -> OSError:
    code = ctypes.get_last_error()  # type: ignore[attr-defined]
    text = ctypes.FormatError(code)  # type: ignore[attr-defined]
    return OSError(None, text, str(path), code)  # the class and `errno` follow from the code


def _open(path: Path) -> int:
    """Opens the entry itself, for its deletion, as a file descriptor.

    While it is open no other program can rename, replace or delete it, nor rename a folder that it
    is in: Windows refuses that for an entry that somebody opened without sharing its deletion.
    """
    import msvcrt

    kernel = _kernel()
    access = DELETE | FILE_READ_ATTRIBUTES
    handle = kernel.CreateFileW(
        str(path), access, SHARE_READ_WRITE, None, OPEN_EXISTING, OPEN_FLAGS, None
    )
    if handle == ctypes.c_void_p(-1).value:
        raise _refusal(path)
    try:
        return msvcrt.open_osfhandle(handle, os.O_RDONLY)  # type: ignore[attr-defined,no-any-return]
    except OSError:
        kernel.CloseHandle(handle)
        raise


def _dispose(path: Path, fd: int) -> None:
    """Deletes what `fd` has open; `path` is only for the message."""
    import msvcrt

    kernel = _kernel()
    handle = msvcrt.get_osfhandle(fd)  # type: ignore[attr-defined]
    now, old = ctypes.c_uint32(DELETE_NOW), ctypes.c_ubyte(1)
    # An older system or another file system knows only the second way: the name goes at the close.
    for kind, value in ((DISPOSITION_EX, now), (DISPOSITION, old)):
        size = ctypes.sizeof(value)
        if kernel.SetFileInformationByHandle(handle, kind, ctypes.byref(value), size):
            return
    raise _refusal(path)


def delete(path: Path, ours: Callable[[os.stat_result], bool]) -> None:
    """Deletes the file or the empty folder at `path` when `ours` says so of the open entry.

    Raises:
        OSError: It is not there, a program has it open, or it is a folder with something in it.
    """
    fd = _open(path)
    try:
        if ours(os.fstat(fd)):
            _dispose(path, fd)
    finally:
        os.close(fd)
