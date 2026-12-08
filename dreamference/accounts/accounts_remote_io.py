"""Shared helpers of the primary-side remote-session policy files (RS-4, RS-5, RS-10)."""

import json
import os
import secrets
from collections.abc import Mapping
from pathlib import Path
from typing import Any, Final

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


def write_json(path: Path, document: Any) -> None:  # noqa: ANN401
    """Writes through a private temp file and an atomic rename; the file stays 0600."""
    path.parent.mkdir(parents=True, exist_ok=True)
    temp = path.with_name(f".{path.name}.{secrets.token_hex(4)}")
    fd = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, FILE_MODE)
    with os.fdopen(fd, "w", encoding="utf-8") as handle:
        json.dump(document, handle)
    temp.replace(path)
