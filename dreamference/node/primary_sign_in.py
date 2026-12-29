"""Read a bound account and serialize file updates with the launcher's OS lock."""

import base64
import binascii
import errno
import json
import os
import re
import sys
import time
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Final

_JWT_PARTS: Final = 3
_ACCOUNT: Final = "account"
_VERSION: Final = "version"
LOCK_WAIT_S: Final = 10.0
_LOCK_INTERVAL: Final = 0.05
_AUTHORITY: Final = re.compile(r"[0-9a-fA-F]{64}")


class PrimarySignIn:
    """The public binding and plain Codex credential in one user's sign-in directory."""

    @staticmethod
    def read(path: Path) -> dict[str, object]:
        """Read a JSON object, treating a missing or invalid document as signed out."""
        try:
            value = json.loads(path.read_bytes())
        except (OSError, ValueError):
            return {}
        return value if isinstance(value, dict) else {}

    @staticmethod
    def subject(tokens: dict[str, object], primary: str) -> str | None:
        """Read the identity of an account grant received from its verified primary."""
        token = tokens.get("id_token")
        if not isinstance(token, str):
            return None
        parts = token.split(".")
        if len(parts) != _JWT_PARTS:
            return None
        try:
            part = parts[1]
            claims = json.loads(base64.urlsafe_b64decode(part + "=" * (-len(part) % 4)))
        except (ValueError, binascii.Error):
            return None
        if not isinstance(claims, dict):
            return None
        org = claims.get("https://ragon.dev/auth")
        if not isinstance(org, dict) or org.get("org") != primary:
            return None
        subject = claims.get("sub")
        return subject if isinstance(subject, str) and subject else None

    @classmethod
    def tokens(
        cls, document: dict[str, object], binding: dict[str, object], primary: str
    ) -> dict[str, object]:
        """Return the account only when the two records describe the same primary."""
        authority = binding.get("authority_sha256")
        if (
            binding.get("primary_id") != primary
            or binding.get("kind") != _ACCOUNT
            or not isinstance(authority, str)
            or not _AUTHORITY.fullmatch(authority)
            or _VERSION in document
            or binding.get("key_mark") is not None
            or document.get("auth_mode") not in (None, "chatgpt")
            or any(
                document.get(k) is not None
                for k in (
                    "OPENAI_API_KEY",
                    "agent_identity",
                    "personal_access_token",
                    "bedrock_api_key",
                    "bedrock_access_keys",
                )
            )
        ):
            return {}
        tokens = document.get("tokens")
        if not isinstance(tokens, dict) or not cls.subject(tokens, primary):
            return {}
        return tokens

    @staticmethod
    def _try_lock(fd: int) -> None:
        if sys.platform.startswith("win"):
            import msvcrt

            msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)
        else:
            import fcntl

            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)

    @staticmethod
    @contextmanager
    def lock(auth_file: Path) -> Iterator[None]:
        """Hold the same persistent kernel lock as the Rust store until the descriptor closes."""
        path = auth_file.with_name("sign-in.lock")
        fd = os.open(path, os.O_CREAT | os.O_RDWR, 0o600)
        try:
            PrimarySignIn._wait(fd, path)
            yield
        finally:
            os.close(fd)

    @staticmethod
    def _wait(fd: int, path: Path) -> None:
        deadline = time.monotonic() + LOCK_WAIT_S
        while True:
            try:
                PrimarySignIn._try_lock(fd)
                break
            except OSError as error:
                if error.errno not in (errno.EAGAIN, errno.EACCES):
                    raise
                if time.monotonic() >= deadline:
                    raise BlockingIOError(
                        f"Another process holds {path}. Try again in a moment."
                    ) from error
                time.sleep(_LOCK_INTERVAL)
