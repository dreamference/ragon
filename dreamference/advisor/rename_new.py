"""Renames an entry in one step that never replaces what has the new name already."""

import ctypes
import errno
import os
import sys
from collections.abc import Callable
from functools import cache
from typing import Any, Final

# The call of the system, its flag for "do not replace", and its number for "the working folder".
NATIVE: Final[dict[str, tuple[str, int, int]]] = {
    "linux": ("renameat2", 1, -100),
    "darwin": ("renameatx_np", 4, -2),
}
WINDOWS: Final[str] = "nt"
# What the call answers where the system or the disk's file system does not know the flag.
NOT_KNOWN: Final[tuple[int, ...]] = (errno.EINVAL, errno.ENOSYS, errno.ENOTSUP, errno.EOPNOTSUPP)


@cache
def _native() -> Callable[..., int] | None:
    if sys.platform not in NATIVE:
        return None
    call: Any = getattr(ctypes.CDLL(None, use_errno=True), NATIVE[sys.platform][0], None)
    if call is not None:
        call.argtypes = (
            ctypes.c_int,
            ctypes.c_char_p,
            ctypes.c_int,
            ctypes.c_char_p,
            ctypes.c_uint,
        )
    return call  # type: ignore[no-any-return]


def rename_new(
    source: str, target: str, source_dir: int | None = None, target_dir: int | None = None
) -> None:
    """Renames `source` to `target`; the names count from the open folders, where these are given.

    Raises:
        FileExistsError: Something has the new name. Nothing was changed.
        OSError: The system refuses, or it cannot do this without replacing (a folder on a disk
            whose file system has no such call). Nothing was changed.
    """
    if os.name == WINDOWS:  # never replaces there
        os.rename(source, target)  # noqa: PTH104 (takes the same names as the other systems)
        return
    if call := _native():
        _, flag, here = NATIVE[sys.platform]
        folders = [here if each is None else each for each in (source_dir, target_dir)]
        old, new = os.fsencode(source), os.fsencode(target)
        if call(folders[0], old, folders[1], new, flag) == 0:
            return
        number = ctypes.get_errno()
        if number not in NOT_KNOWN:
            raise OSError(number, os.strerror(number), target)
    # A second name never replaces either. The first one goes after it; both are the same file.
    os.link(source, target, src_dir_fd=source_dir, dst_dir_fd=target_dir, follow_symlinks=False)
    os.unlink(source, dir_fd=source_dir)
