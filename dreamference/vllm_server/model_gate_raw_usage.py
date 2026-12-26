"""Raw counts from completed JSON model responses, kept in the primary's private runtime directory."""

import asyncio
import contextlib
import sqlite3
import uuid
from collections.abc import Callable
from datetime import UTC, datetime
from pathlib import Path
from typing import Final

try:
    from dreamference.vllm_server.model_gate_usage_json import ModelGateUsageJson
except ImportError:
    from model_gate_usage_json import ModelGateUsageJson  # type: ignore[no-redef,import-not-found]

DB_NAME: Final[str] = "raw-usage.sqlite3"
MAX_COUNT: Final[int] = (1 << 63) - 1
SUCCESS: Final[int] = 200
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

    def __init__(self, state_dir: str, subject: str | None) -> None:
        """Prepare to observe one admitted model request."""
        self.db = Path(state_dir) / "runtime" / DB_NAME
        self.subject = subject
        self.identity = uuid.uuid4().hex
        self.body: ModelGateUsageJson | None = None
        self.observed = 0
        self.size_limited = False
        self.length: int | None = None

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
            if len(lengths) != 1 or not lengths[0].isdigit():
                return
            length = lengths[0].lstrip(b"0") or b"0"
            if len(length) > len(str(MAX_COUNT)):
                self.size_limited = True
                return
            self.length = int(length)
        self.body = ModelGateUsageJson()

    def feed(self, data: bytes) -> None:
        """Observe bytes accepted by the client writer."""
        if self.body is None:
            return
        self.observed += len(data)
        if self.length is not None and self.observed > self.length:
            self.body = None
            return
        try:
            self.body.feed(data)
        except OverflowError:
            self.size_limited = True
            self.body = None
        except ValueError:
            self.body = None

    @staticmethod
    def counts(answer: dict[str, object] | None) -> tuple[int, int, int] | None:
        """Read a successful engine response's new input, cached input and output counts."""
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
        if self.size_limited:
            log("primary raw usage skipped: JSON reply exceeded a parser limit")
        if body is None or (self.length is not None and self.observed != self.length):
            return
        try:
            counts = self.counts(body.finish())
        except OverflowError:
            log("primary raw usage skipped: JSON reply exceeded a parser limit")
            return
        except ValueError:
            return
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
                "INSERT INTO completions VALUES (?, ?, ?, ?, ?, ?)",
                (self.identity, self.subject, day, *counts),
            )
