"""Creates, renames, holds and deletes an entry of a folder on Windows through one open handle.

While an entry is open here no other program can rename, replace or delete it, nor rename a folder
that it is in: Windows refuses that for an entry that somebody opened without sharing its deletion.
"""

import ctypes
import os
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Final

DELETE: Final[int] = 0x00010000
GENERIC_WRITE: Final[int] = 0x40000000
FILE_LIST_DIRECTORY: Final[int] = 0x1  # a right that counts for sharing; the next one does not
FILE_READ_ATTRIBUTES: Final[int] = 0x80
SHARE_READ_WRITE: Final[int] = 0x1 | 0x2  # without FILE_SHARE_DELETE
SHARE_READ: Final[int] = 0x1
CREATE_NEW: Final[int] = 1
OPEN_EXISTING: Final[int] = 3
# BACKUP_SEMANTICS opens folders too; OPEN_REPARSE_POINT opens a link, not what it leads to.
OPEN_FLAGS: Final[int] = 0x02000000 | 0x00200000
RENAME: Final[int] = 3  # FileRenameInfo
DISPOSITION: Final[int] = 4  # FileDispositionInfo
DISPOSITION_EX: Final[int] = 21  # FileDispositionInfoEx
DELETE_NOW: Final[int] = 0x1 | 0x2  # FILE_DISPOSITION_FLAG_DELETE, _POSIX_SEMANTICS


def _kernel() -> ctypes.CDLL:
    kernel: ctypes.CDLL = ctypes.WinDLL("kernel32", use_last_error=True)  # type: ignore[attr-defined]
    word, handle = ctypes.c_uint32, ctypes.c_void_p
    kernel.CreateFileW.argtypes = (ctypes.c_wchar_p, word, word, handle, word, word, handle)
    kernel.CreateFileW.restype = handle
    kernel.SetFileInformationByHandle.argtypes = (handle, ctypes.c_int, handle, word)
    kernel.SetFileTime.argtypes = (handle, handle, handle, handle)
    kernel.CloseHandle.argtypes = (handle,)
    return kernel


def _refusal(path: Path) -> OSError:
    code = ctypes.get_last_error()  # type: ignore[attr-defined]
    text = ctypes.FormatError(code)  # type: ignore[attr-defined]
    return OSError(None, text, str(path), code)  # the class and `errno` follow from the code


def _open(
    path: Path, access: int = DELETE, share: int = SHARE_READ_WRITE, *, new: bool = False
) -> int:
    """Opens the entry itself, not what a link leads to, as a file descriptor."""
    import msvcrt

    kernel = _kernel()
    how = CREATE_NEW if new else OPEN_EXISTING
    access |= FILE_READ_ATTRIBUTES
    handle = kernel.CreateFileW(str(path), access, share, None, how, OPEN_FLAGS, None)
    if handle == ctypes.c_void_p(-1).value:
        raise _refusal(path)
    flags = os.O_WRONLY if new else os.O_RDONLY
    try:
        return msvcrt.open_osfhandle(handle, flags)  # type: ignore[attr-defined,no-any-return]
    except OSError:
        kernel.CloseHandle(handle)
        raise


def create(path: Path) -> int:
    """Creates the file `path`, which others may only read until the descriptor is closed.

    Raises:
        OSError: Something has that name, or the system refuses.
    """
    return _open(path, DELETE | GENERIC_WRITE, SHARE_READ, new=True)


def take(path: Path, ours: Callable[[os.stat_result], bool]) -> int | None:
    """Opens the entry `path` for its renaming or deletion; None when `ours` does not say so of it.

    Raises:
        OSError: It is not there, or a program has it open.
    """
    fd = _open(path)
    try:
        if ours(os.fstat(fd)):
            return fd
    except BaseException:
        os.close(fd)
        raise
    os.close(fd)
    return None


@contextmanager
def held(path: Path) -> Iterator[os.stat_result]:
    """Keeps the folder `path` where it is for the body, which gets what its handle says of it.

    Raises:
        OSError: It is not there, or the system refuses.
    """
    fd = _open(path, FILE_LIST_DIRECTORY)
    try:
        yield os.fstat(fd)
    finally:
        os.close(fd)


def settle(path: Path, fd: int) -> None:
    """Sets the time of the last write now; otherwise Windows may still change it at the close."""
    import msvcrt

    kernel, now = _kernel(), ctypes.c_uint64()
    kernel.GetSystemTimeAsFileTime(ctypes.byref(now))
    handle = msvcrt.get_osfhandle(fd)  # type: ignore[attr-defined]
    if not kernel.SetFileTime(handle, None, None, ctypes.byref(now)):
        raise _refusal(path)


def rename(fd: int, path: Path, target: Path) -> None:
    """Renames what `fd` has open to `target`, and replaces nothing; `path` is for the message.

    Raises:
        FileExistsError: Something has that name. Nothing was changed.
        OSError: The system refuses. Nothing was changed.
    """
    import msvcrt

    data = str(target).encode("utf-16-le")
    units = memoryview(data).cast("H").tolist()

    class RenameInfo(ctypes.Structure):  # FILE_RENAME_INFO, with room for the name and its end
        _fields_ = (
            ("replace", ctypes.c_uint32),
            ("root", ctypes.c_void_p),
            ("length", ctypes.c_uint32),
            ("name", ctypes.c_uint16 * (len(units) + 1)),
        )

    info, kernel = RenameInfo(0, None, len(data), (*units,)), _kernel()
    handle = msvcrt.get_osfhandle(fd)  # type: ignore[attr-defined]
    if not kernel.SetFileInformationByHandle(
        handle, RENAME, ctypes.byref(info), ctypes.sizeof(info)
    ):
        raise _refusal(path)


def dispose(path: Path, fd: int) -> None:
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
    fd = take(path, ours)
    if fd is not None:
        try:
            dispose(path, fd)
        finally:
            os.close(fd)
