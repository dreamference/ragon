"""Shared helpers of the primary-side remote-session policy files (RS-4, RS-5, RS-10)."""

import fcntl
import json
import os
import secrets
from collections.abc import Iterator, Mapping
from contextlib import contextmanager
from pathlib import Path
from typing import Any, Final

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_store import ROLE_ADMIN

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
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None


def read_json_strict(path: Path) -> Any:  # noqa: ANN401
    """The file's JSON; None only when the file does not exist (first use).

    An unreadable or damaged file raises, so a caller never mistakes damage for an empty file.
    """
    try:
        raw = path.read_text(encoding="utf-8")
    except FileNotFoundError:
        return None
    except (OSError, ValueError) as error:
        raise AccountsError("The stored state cannot be read; nothing was changed.") from error
    try:
        document = json.loads(raw)
    except ValueError as error:
        raise AccountsError("The stored state is damaged; nothing was changed.") from error
    if document is None:
        raise AccountsError("The stored state is damaged; nothing was changed.")
    return document


@contextmanager
def exclusive(path: Path) -> Iterator[None]:
    """Holds an exclusive lock for the whole read-check-write of `path` (workers and threads alike)."""
    path.parent.mkdir(parents=True, exist_ok=True)
    lock = path.with_name(f".{path.name}.lock")
    fd = os.open(lock, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, FILE_MODE)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        yield
    finally:
        os.close(fd)


def write_json(path: Path, document: Any) -> None:  # noqa: ANN401
    """Writes through a private temp file and an atomic rename; the file stays 0600."""
    path.parent.mkdir(parents=True, exist_ok=True)
    temp = path.with_name(f".{path.name}.{secrets.token_hex(4)}")
    fd = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, FILE_MODE)
    with os.fdopen(fd, "w", encoding="utf-8") as handle:
        json.dump(document, handle)
    temp.replace(path)
