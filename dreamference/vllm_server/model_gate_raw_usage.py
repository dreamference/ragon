"""Raw counts from completed JSON model responses, kept in the primary's private runtime directory."""

import asyncio
import contextlib
import hashlib
import json
import sqlite3
import uuid
from collections.abc import Callable
from datetime import UTC, datetime
from pathlib import Path
from typing import Final

DB_NAME: Final[str] = "raw-usage.sqlite3"
REPLY_LIMIT: Final[int] = 256 * 1024
MAX_COUNT: Final[int] = (1 << 63) - 1
SUCCESS: Final[int] = 200
REPLAY_HEADER: Final[bytes] = b"idempotency-key"
UUID_LENGTH: Final[int] = 36
JSON_TYPE: Final[bytes] = b"application/json"
CONTENT_LENGTH: Final[bytes] = b"content-length"
TRANSFER_ENCODING: Final[bytes] = b"transfer-encoding"
IDENTITY_ENCODING: Final[bytes] = b"identity"
SCHEMA: Final[str] = """
CREATE TABLE IF NOT EXISTS completions (
    request_id TEXT PRIMARY KEY NOT NULL,
    subject TEXT,
    day TEXT NOT NULL,
    new_input INTEGER NOT NULL,
    cached_input INTEGER NOT NULL,
    output INTEGER NOT NULL
)
"""


class ModelGateRawUsage:
    """Observes one response and writes its counts when the client received the whole answer."""

    def __init__(
        self, state_dir: str, subject: str | None, path: str, headers: list[tuple[bytes, bytes]]
    ) -> None:
        """Prepare to observe one admitted model request."""
        self.db = Path(state_dir) / "runtime" / DB_NAME
        self.subject = subject
        self.identity = self.request_identity(subject, path, headers)
        self.body: bytearray | None = None
        self.length: int | None = None

    @staticmethod
    def request_identity(subject: str | None, path: str, headers: list[tuple[bytes, bytes]]) -> str:
        """Scope an authenticated replay UUID to its account and route."""
        keys = [value for name, value in headers if name == REPLAY_HEADER]
        if subject is not None and len(keys) == 1 and len(keys[0]) == UUID_LENGTH:
            with contextlib.suppress(ValueError):
                key = uuid.UUID(keys[0].decode("ascii"))
                if str(key).encode() == keys[0].lower():
                    identity = json.dumps((subject, path, str(key))).encode()
                    return hashlib.sha256(identity).hexdigest()
        return uuid.uuid4().hex

    def begin(self, status: int, headers: list[tuple[bytes, bytes]]) -> None:
        """Observe bounded JSON bodies with fixed length or close-delimited framing."""
        values = dict(headers)
        content = values.get(b"content-type", b"").split(b";", 1)[0].strip().lower()
        if (
            status != SUCCESS
            or content != JSON_TYPE
            or TRANSFER_ENCODING in values
            or values.get(b"content-encoding", IDENTITY_ENCODING).lower() != IDENTITY_ENCODING
        ):
            return
        lengths = [value for name, value in headers if name == CONTENT_LENGTH]
        if lengths:
            if (
                len(lengths) != 1
                or not lengths[0].isdigit()
                or len(lengths[0]) > len(str(REPLY_LIMIT))
            ):
                return
            self.length = int(lengths[0])
            if self.length > REPLY_LIMIT:
                return
        self.body = bytearray()

    def feed(self, data: bytes) -> None:
        """Read a piece after the proxy sent it, within the observation limit."""
        if self.body is not None:
            limit = REPLY_LIMIT if self.length is None else self.length
            if len(self.body) + len(data) <= limit:
                self.body.extend(data)
            else:
                self.body = None

    @staticmethod
    def counts(body: bytearray) -> tuple[int, int, int] | None:
        """Read a successful engine response's new input, cached input and output counts."""
        try:
            answer = json.loads(body)
        except (ValueError, RecursionError):
            return None
        if not isinstance(answer, dict) or answer.get("error") is not None:
            return None
        if answer.get("status") in ("failed", "cancelled", "in_progress", "queued"):
            return None
        usage = answer.get("usage")
        return ModelGateRawUsage._counts(usage) if isinstance(usage, dict) else None

    @staticmethod
    def _counts(usage: dict[str, object]) -> tuple[int, int, int] | None:
        prompt = usage.get("input_tokens", usage.get("prompt_tokens"))
        output = usage.get("output_tokens", usage.get("completion_tokens"))
        details = usage.get("input_tokens_details", usage.get("prompt_tokens_details"))
        if details is not None and not isinstance(details, dict):
            return None
        cached = 0 if details is None else details.get("cached_tokens", 0)
        if (
            type(prompt) is not int
            or type(output) is not int
            or type(cached) is not int
            or not 0 <= cached <= prompt <= MAX_COUNT
            or not 0 <= output <= MAX_COUNT
        ):
            return None
        return prompt - cached, cached, output

    async def finish(self, log: Callable[[str], None]) -> None:
        """Write a complete observation off the proxy loop and report a write failure."""
        body, self.body = self.body, None
        if body is None or (self.length is not None and len(body) != self.length):
            return
        counts = self.counts(body)
        if counts is None:
            return
        day = datetime.now(UTC).date().isoformat()
        try:
            await asyncio.to_thread(self._write, day, counts)
        except (OSError, sqlite3.Error):
            log("could not write primary raw usage")

    def _write(self, day: str, counts: tuple[int, int, int]) -> None:
        with contextlib.closing(sqlite3.connect(self.db)) as db, db:
            db.execute(SCHEMA)
            db.execute(
                "INSERT INTO completions VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT(request_id) DO NOTHING",
                (self.identity, self.subject, day, *counts),
            )
