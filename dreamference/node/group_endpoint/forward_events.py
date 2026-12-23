"""A streamed answer, event by event: where the first token is, where it ends, and how to end it early."""

import json
import re
from typing import Any, Final

BLANK_LINE: Final[re.Pattern[bytes]] = re.compile(rb"\r\n\r\n|\n\n|\r\r")
OVERLAP: Final[int] = 3
ERROR: Final[str] = "error"
ROLE: Final[str] = "role"
TEXT: Final[str] = "text"
DONE: Final[bytes] = b"[DONE]"
RESPONSES_PATH: Final[str] = "/v1/responses"
CREATED: Final[str] = "response.created"
# What a node sends before the first token: the head of the answer and its progress marks.
BEFORE_ANSWER: Final[tuple[str, ...]] = (CREATED, "response.queued", "response.in_progress")
LAST: Final[tuple[str, ...]] = ("response.completed", "response.failed", "response.incomplete")
# Ragon's clients send a request again after an error with this code, as after any they do not know.
CUT_CODE: Final[str] = "answer_interrupted"
CUT_MESSAGE: Final[str] = "The answer was interrupted. Send the request again."


class ForwardEvents:
    """The server-sent events of one answer. Whole events only go on, so an error can follow any."""

    def __init__(self, path: str) -> None:
        """Start with nothing read.

        Args:
            path: The request's API path, which decides the form of an error.
        """
        self._responses = path == RESPONSES_PATH
        self._rest = bytearray()
        self._seen = 0
        self._numbered = 0
        self._response: dict[str, Any] = {"object": "response", "output": []}
        self.ended = False

    def feed(self, data: bytes) -> list[bytes]:
        """Take the next piece of the answer and return the events it completes, byte for byte."""
        self._rest += data
        events = []
        start = 0
        for found in BLANK_LINE.finditer(self._rest, max(0, self._seen - OVERLAP)):
            events.append(bytes(self._rest[start : found.end()]))
            start = found.end()
        del self._rest[:start]
        self._seen = len(self._rest)
        return events

    def rest(self) -> bytes:
        """Return what followed the last blank line."""
        return bytes(self._rest)

    @classmethod
    def begins_answer(cls, event: bytes) -> bool:
        """Whether an event is more than the head of an answer or a progress mark.

        Anything unknown counts as the answer, an error too: it is the node's to give.
        """
        data = cls._data(event)
        if not data:
            return False  # a comment
        try:
            record = json.loads(data)
        except ValueError:
            return True
        if not isinstance(record, dict):
            return True
        if record.get("type") in BEFORE_ANSWER:
            return False
        choices = record.get("choices")
        if not isinstance(choices, list) or not choices or ERROR in record:
            return True
        return any(cls._says_something(choice) for choice in choices)

    @staticmethod
    def _says_something(choice: object) -> bool:
        if not isinstance(choice, dict) or choice.get("finish_reason") or choice.get(TEXT):
            return True
        delta = choice.get("delta")
        if not isinstance(delta, dict):
            return TEXT not in choice
        return any(value for name, value in delta.items() if name != ROLE)

    def sent(self, event: bytes) -> None:
        """Note an event that went to the client."""
        data = self._data(event)
        if not data:
            return
        self._numbered += 1
        if data == DONE:
            self.ended = True
        elif self._responses and any(kind.encode() in event for kind in (CREATED, *LAST)):
            try:
                record = json.loads(data)
            except ValueError:
                return
            if not isinstance(record, dict):
                return
            self.ended = self.ended or record.get("type") in LAST
            if record.get("type") == CREATED and isinstance(record.get("response"), dict):
                self._response = record["response"]

    def interruption(self) -> bytes:
        """Return the event that ends this answer with an error the client can retry (OP12)."""
        error = {"code": CUT_CODE, "message": CUT_MESSAGE}
        if not self._responses:
            body = {"error": {**error, "type": "server_error", "param": None}}
            return b"data: " + json.dumps(body).encode() + b"\n\n"
        failed = {
            "type": "response.failed",
            "sequence_number": self._numbered,
            "response": {**self._response, "status": "failed", "error": error},
        }
        return b"event: response.failed\ndata: " + json.dumps(failed).encode() + b"\n\n"

    @staticmethod
    def _data(event: bytes) -> bytes:
        lines = [line[5:].strip() for line in event.splitlines() if line.startswith(b"data:")]
        return b"\n".join(lines)
