"""Puts a file or a folder under a second name, also where symbolic links are refused.

Windows lets an ordinary account make a symbolic link only in Developer Mode. Without it a folder
gets a directory junction and a file a hard link, neither of which needs a privilege. A file that
cannot be hard linked (another drive, or a file the account may not change) is copied beside the
new name and renamed, so the name never holds part of a file.
"""

import os
import secrets
import shutil
from pathlib import Path
from typing import Final

ERROR_INVALID_FUNCTION: Final[int] = 1  # the drive's file system has no symbolic links
ERROR_PRIVILEGE_NOT_HELD: Final[int] = 1314
JUNCTION_TAG: Final[int] = (
    0xA0000003  # IO_REPARSE_TAG_MOUNT_POINT, which `stat` names on Windows only
)
NO_SYMLINKS: Final[tuple[int, ...]] = (ERROR_INVALID_FUNCTION, ERROR_PRIVILEGE_NOT_HELD)


def link_or_copy(link: Path, target: Path) -> None:
    """Makes `link` lead to `target`: a symbolic link wherever the system allows one.

    Args:
        link: The new name. Nothing may be there yet.
        target: What it leads to; a relative path is relative to the link's folder.

    Raises:
        OSError: Neither a link nor a copy could be made.
    """
    source = Path(os.path.abspath(link.parent / target))  # noqa: PTH100 (resolve follows links)
    try:
        link.symlink_to(target, target_is_directory=source.is_dir())
        return
    except OSError as error:
        if getattr(error, "winerror", None) not in NO_SYMLINKS:
            raise
    if source.is_dir():
        _junction(source, link)
        return
    hard_link_or_copy(link, source)


def hard_link_or_copy(name: Path, source: Path) -> None:
    """Puts a file under a second name without a symbolic link: a hard link, else a whole copy.

    Args:
        name: The new name.
        source: The file.

    Raises:
        OSError: Neither could be made; nothing is left under the name or beside it.
    """
    try:
        if not os.access(source, os.W_OK):
            raise PermissionError("Windows would not delete a read-only link again")
        name.hardlink_to(source)
        return
    except OSError:
        pass
    # A name of this call's own: another copy to the same name, in this process or not, has another.
    unfinished = name.with_name(f".{secrets.token_hex(8)}.part")
    made = False  # What was there already, or may be, is another copy's and stays.
    try:
        unfinished.touch(exist_ok=False)
        made = True
        shutil.copyfile(source, unfinished)
        if unfinished.stat().st_size != source.stat().st_size:
            raise OSError(0, "the copy is shorter than the file")
        unfinished.replace(name)
        made = False
    except OSError as error:
        why = error.strerror or str(error)
        message = f"{source} can be neither linked nor copied to {name}: {why}"
        raise OSError(error.errno, message) from error
    finally:
        if made:
            unfinished.unlink(missing_ok=True)


def is_link(path: Path) -> bool:
    """Whether `path` is a symbolic link or a directory junction, whatever it leads to."""
    return path.is_symlink() or is_junction(path)


def is_junction(path: Path | str) -> bool:
    """Whether `path` is a directory junction (`Path.is_junction`, which Python 3.11 lacks)."""
    try:
        status = os.lstat(path)
    except (OSError, ValueError):
        return False
    return getattr(status, "st_reparse_tag", 0) == JUNCTION_TAG


def _junction(source: Path, link: Path) -> None:
    """Makes a directory junction (Windows only)."""
    import _winapi

    _winapi.CreateJunction(str(source), str(link))  # type: ignore[attr-defined]
