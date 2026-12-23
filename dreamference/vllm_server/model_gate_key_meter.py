"""What one request of an API key used, read along from its answer (RAGON_CLAUDE_API §8, CL-47).

Copied beside `model_gate_key_usage.py` into the gate's container (standard library only).
"""

import json
from collections.abc import Iterator
from typing import Any, Final

# The names a day's counts have (`COUNTS` of `model_gate_key_usage.py`).
INPUT: Final[str] = "input_tokens"
OUTPUT: Final[str] = "output_tokens"
# The routes whose stream has the usage only when it is asked for.
ASKED_FOR: Final[tuple[str, ...]] = ("/v1/chat/completions", "/v1/completions")
STREAM_OPTIONS: Final[str] = "stream_options"
INCLUDE_USAGE: Final[str] = "include_usage"
# Where a request has what the model reads.
READ_FIELDS: Final[tuple[str, ...]] = (
    "instructions",
    "messages",
    "input",
    "prompt",
    "suffix",
    "tools",
    "functions",
)
# English text and code have three to four bytes in a token (`group_endpoint/request_length.py`).
BYTES_PER_TOKEN: Final[int] = 3
EMBEDDED: Final[str] = "data:"  # an image, which is no text to the model
DATA: Final[bytes] = b"data:"
DELTA: Final[str] = ".delta"
HTTP_OK: Final[int] = 200


class ModelGateKeyMeter:
    """What one request of a key used, read along from its answer.

    The engine reports the tokens at the end of an answer, in a stream only when it was asked to:
    the gate asks, and keeps that report from a client that did not. An answer that ended before
    the report, because its client left or the engine stopped, is counted by the length of what was
    asked and of what was answered until then, so that leaving early is not free of charge.
    """

    def __init__(self, path: str, body: bytes) -> None:
        """Reads a request, and has a stream ask for its usage.

        Args:
            path: The engine's route.
            body: The request as it goes to the engine.
        """
        self.body = body
        self.stream = False
        self.hides = False  # the client did not ask for the report
        self.usage: dict[str, Any] | None = None
        self.held = bytearray()
        self.hidden = False  # the line before was the report, so its empty line goes too
        self.pieces = 0
        self.written = 0
        try:
            record = json.loads(body)
        except (ValueError, RecursionError):
            return
        self.stream = isinstance(record, dict) and record.get("stream") is True
        if not self.stream or path not in ASKED_FOR:
            return
        options = record.get(STREAM_OPTIONS)
        if options is not None and not isinstance(options, dict):
            return  # The engine says what is wrong with it.
        if not (options or {}).get(INCLUDE_USAGE):
            self.hides = True
            record[STREAM_OPTIONS] = {**(options or {}), INCLUDE_USAGE: True}
            self.body = json.dumps(record).encode("utf-8")

    # -- the answer ----------------------------------------------------------------------------

    def feed(self, piece: bytes) -> bytes:
        """Reads a piece of a streamed answer; what of it goes to the client, in whole lines."""
        if not self.stream:
            return piece
        *whole, rest = piece.split(b"\n")
        kept = bytearray()
        for line in whole:
            full = bytes(self.held) + line
            self.held.clear()
            if self.passes(full):
                kept += full + b"\n"
        self.held += rest
        return bytes(kept)

    def rest(self) -> bytes:
        """The end of an answer whose last line was not ended."""
        line = bytes(self.held)
        self.held.clear()
        return line if line and self.passes(line) else b""

    def passes(self, line: bytes) -> bool:
        """Reads one line of a stream; whether the client gets it."""
        after, self.hidden = self.hidden, False
        if not line.startswith(DATA):
            return not (after and not line.strip())
        try:
            record = json.loads(line[len(DATA) :])
        except (ValueError, RecursionError):
            return True
        if not isinstance(record, dict):
            return True
        written = sum(len(text.encode("utf-8", "replace")) for text in self.texts(record))
        self.pieces += written > 0
        self.written += written
        usage = record.get("usage")
        if isinstance(usage, dict):
            self.usage = usage
            self.hidden = self.hides and record.get("choices") == []
        return not self.hidden

    @classmethod
    def texts(cls, record: dict[str, Any]) -> Iterator[str]:
        """What the model wrote in one event of a stream, on any of the routes."""
        if str(record.get("type")).endswith(DELTA) and isinstance(record.get("delta"), str):
            yield record["delta"]
        choices = record.get("choices")
        for choice in choices if isinstance(choices, list) else ():
            if isinstance(choice, dict):
                yield from cls.strings([choice.get("delta"), choice.get("text")])

    @classmethod
    def strings(cls, value: object) -> Iterator[str]:
        """Every string in a value, but for embedded files."""
        left = [value]
        while left:
            one = left.pop()
            if isinstance(one, str):
                if not one.startswith(EMBEDDED):
                    yield one
            elif isinstance(one, dict):
                left += one.values()
            elif isinstance(one, list):
                left += one

    # -- the counts ----------------------------------------------------------------------------

    def used(self, status: int | None, *, left: bool) -> dict[str, Any] | None:
        """The engine's report, else an estimate; None when the engine did no work.

        Args:
            status: The answer's status; None when it had none yet.
            left: Whether the client left first.
        """
        if self.usage is not None:
            return self.usage
        if not (status == HTTP_OK or (status is None and left)):
            return None
        try:
            record = json.loads(self.body)
        except (ValueError, RecursionError):
            record = None
        if not isinstance(record, dict):
            return None
        asked = self.strings([record.get(name) for name in READ_FIELDS])
        size = sum(len(text.encode("utf-8", "replace")) for text in asked)
        return {
            INPUT: max(size // BYTES_PER_TOKEN, 1),
            OUTPUT: max(self.written // BYTES_PER_TOKEN, self.pieces),
        }
