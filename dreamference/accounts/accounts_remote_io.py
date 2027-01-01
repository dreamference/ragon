"""Shared helpers of the primary-side remote-session policy files (RS-4, RS-5, RS-10)."""

import json
import os
import stat
import tempfile
from collections.abc import Iterator, Mapping
from contextlib import contextmanager
from pathlib import Path
from typing import Any, Final

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_store import ROLE_ADMIN
from dreamference.config.file_lock import FileLock

STATE_LIMIT: Final[int] = 8 * 1024 * 1024
FILE_MODE: Final[int] = 0o600
NOT_ADMIN: Final[str] = "Only an admin account can do that."


def is_admin(actor: Mapping[str, Any] | None) -> bool:
    """True for a person's admin account; a node's service account never counts."""
    if not actor:
        return False
    return actor.get("role") == ROLE_ADMIN and not actor.get("service")


def read_json(path: Path) -> Any:  # noqa: ANN401
    """The file's JSON, or None when it is missing or damaged."""
    try:
        return read_json_strict(path)
    except AccountsError:
        return None


def read_json_strict(path: Path, *, any_size: bool = False) -> Any:  # noqa: ANN401
    """The file's JSON; None only when the file does not exist (first use).

    An unreadable or damaged file raises, so a caller never mistakes damage for an empty file.
    So does one over `STATE_LIMIT` bytes, unless `any_size` is set.
    """
    try:
        expected = path.lstat()
    except FileNotFoundError:
        return None
    except (OSError, ValueError) as error:
        raise AccountsError("The stored state cannot be read; nothing was changed.") from error
    try:
        oversize = expected.st_size > STATE_LIMIT and not any_size
        if not stat.S_ISREG(expected.st_mode) or oversize:
            raise ValueError("unusable state")
        flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
        with os.fdopen(os.open(path, flags), "rb") as stream:
            if not os.path.samestat(expected, os.fstat(stream.fileno())):
                raise ValueError("state replaced")
            raw = stream.read(-1 if any_size else STATE_LIMIT + 1)
        if len(raw) > STATE_LIMIT and not any_size:
            raise ValueError("oversize state")
        document = json.loads(raw)
    except (OSError, ValueError, RecursionError) as error:
        raise AccountsError("The stored state is damaged; nothing was changed.") from error
    if document is None:
        raise AccountsError("The stored state is damaged; nothing was changed.")
    return document


@contextmanager
def exclusive(path: Path) -> Iterator[None]:
    """Holds an exclusive lock for the whole read-check-write of `path` (workers and threads alike)."""
    path.parent.mkdir(parents=True, exist_ok=True)
    lock = path.with_name(f".{path.name}.lock")
    flags = os.O_RDWR | os.O_CREAT | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
    with os.fdopen(os.open(lock, flags, FILE_MODE), "r+b") as stream:
        opened = os.fstat(stream.fileno())
        if not stat.S_ISREG(opened.st_mode) or not os.path.samestat(opened, lock.lstat()):
            raise AccountsError("Invalid policy lock.")
        FileLock.lock(stream)
        try:
            yield
        finally:
            FileLock.unlock(stream)


def write_json(path: Path, document: Any, *, any_size: bool = False) -> None:  # noqa: ANN401
    """Writes through a private temp file and an atomic rename; the file stays 0600.

    More than `STATE_LIMIT` bytes are refused, unless `any_size` is set.
    """
    path.parent.mkdir(parents=True, exist_ok=True)
    raw = json.dumps(document).encode()
    if len(raw) > STATE_LIMIT and not any_size:
        raise AccountsError("The policy store is full.")
    fd, name = tempfile.mkstemp(dir=path.parent)
    temp = Path(name)
    try:
        with os.fdopen(fd, "wb") as stream:
            stream.write(raw)
            stream.flush()
            os.fsync(stream.fileno())
        temp.replace(path)
    finally:
        temp.unlink(missing_ok=True)
